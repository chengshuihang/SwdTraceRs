use anyhow::{ensure, Result};
use capstone::prelude::*;
use gimli::{DwarfSections, EndianSlice, LittleEndian, SectionId};
use object::{Object, ObjectSection, ObjectSymbol, SectionKind};
use std::{borrow::Cow, collections::BTreeMap, fs};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub type Rows = BTreeMap<String, Vec<[u64; 3]>>;

fn full(base: &str, name: &str) -> String {
    let n = name.replace('\\', "/");
    if n.starts_with('/') || n.as_bytes().get(1) == Some(&b':') || base.is_empty() {
        n
    } else {
        format!("{}/{}", base.replace('\\', "/").trim_end_matches('/'), n)
    }
}

fn mappings(o: &object::File<'_>) -> BTreeMap<u64, bool> {
    o.symbols()
        .filter_map(|s| {
            let name = s.name().ok()?;
            let code = match name.split('.').next()? {
                "$t" => true,
                "$d" | "$a" => false,
                _ => return None,
            };
            Some((s.address() & !1, code))
        })
        .collect()
}

fn code_at(map: &BTreeMap<u64, bool>, section: u64, address: u64) -> bool {
    map.range(section..=address)
        .next_back()
        .map(|(_, is_code)| *is_code)
        .unwrap_or(true)
}

fn lines(o: &object::File<'_>) -> Result<Rows> {
    let sections = DwarfSections::load(|id: SectionId| -> Result<Cow<'_, [u8]>> {
        Ok(o.section_by_name(id.name())
            .map(|s| s.uncompressed_data())
            .transpose()?
            .unwrap_or(Cow::Borrowed(&[])))
    })?;
    let dwarf = sections.borrow(|s| EndianSlice::new(s, LittleEndian));
    let map = mappings(o);
    let data_markers: Vec<_> = map
        .iter()
        .filter_map(|(&at, &code)| (!code).then_some(at))
        .collect();
    let text: Vec<_> = o
        .sections()
        .filter(|s| s.kind() == SectionKind::Text)
        .map(|s| (s.address(), s.address().saturating_add(s.size())))
        .collect();
    let mut out = Rows::new();
    let mut units = dwarf.units();
    let mut count = 0;
    while let Some(header) = units.next()? {
        let unit = dwarf.unit(header)?;
        let dir = unit
            .comp_dir
            .as_ref()
            .map(|v| v.to_string_lossy())
            .unwrap_or_default();
        let Some(program) = unit.line_program.clone() else {
            continue;
        };
        let mut rows = program.rows();
        let mut prev: Option<(String, u64, u64)> = None;
        while let Some((h, r)) = rows.next_row()? {
            let addr = r.address();
            if let Some((path, start, line)) = prev.take() {
                if start < addr && start != 0 {
                    if let Some(&(section, end)) =
                        text.iter().find(|(a, b)| (*a..*b).contains(&start))
                    {
                        if code_at(&map, section, start) {
                            let index = data_markers.partition_point(|&at| at <= start);
                            let limit = data_markers.get(index).copied().unwrap_or(end);
                            out.entry(path).or_default().push([
                                start,
                                addr.min(end).min(limit),
                                line,
                            ]);
                            count += 1;
                        }
                    }
                }
            }
            ensure!(count <= 1_000_000, "ELF line table too large");
            if r.end_sequence() {
                continue;
            }
            let Some(line) = r.line() else {
                continue;
            };
            let Some(f) = r.file(h) else {
                continue;
            };
            let name = dwarf
                .attr_string(&unit, f.path_name())?
                .to_string_lossy()
                .into_owned();
            let parent = match f.directory(h) {
                Some(attr) => full(&dir, &dwarf.attr_string(&unit, attr)?.to_string_lossy()),
                None => dir.to_string(),
            };
            prev = Some((full(&parent, &name), addr, line.get()));
        }
    }
    for entries in out.values_mut() {
        entries.sort_unstable();
        entries.dedup();
    }
    Ok(out)
}

pub struct Instruction {
    pub address: u64,
    pub line: u64,
    pub text: String,
    pub bytes: String,
}

#[derive(Default)]
pub struct Image {
    pub functions: BTreeMap<String, u64>,
    pub path: PathBuf,
    pub has_debug: bool,
    pub rtt: Option<u64>,
    data: Vec<u8>,
    markers: BTreeMap<u64, bool>,
    pub rows: Rows,
    pub files: Vec<String>,
    pub globals: Vec<crate::debug::Global>,
    // Sorted by start address. Retain original DWARF paths for duplicate file names.
    ranges: Vec<(u64, u64, usize, u64)>,
}

pub(crate) fn arm_elf(data: &[u8]) -> Result<object::File<'_>> {
    let elf = object::File::parse(data)?;
    ensure!(
        elf.format() == object::BinaryFormat::Elf
            && elf.architecture() == object::Architecture::Arm
            && !elf.is_64()
            && elf.is_little_endian()
            && elf.kind() == object::ObjectKind::Executable,
        "请选择已链接的 32 位 ARM 小端 ELF / AXF 文件"
    );
    Ok(elf)
}

pub(crate) fn elf_functions(elf: &object::File<'_>) -> BTreeMap<String, u64> {
    let mut functions = BTreeMap::new();
    for sym in elf
        .symbols()
        .filter(|s| s.is_definition() && s.kind() == object::SymbolKind::Text)
    {
        if let Ok(name) = sym.name() {
            if !name.is_empty() && !name.starts_with('$') {
                let at = sym.address() & !1;
                functions
                    .entry(name.to_owned())
                    .and_modify(|old| {
                        if *old != at {
                            *old = u64::MAX
                        }
                    })
                    .or_insert(at);
            }
        }
    }
    functions.retain(|_, v| *v != u64::MAX);
    functions
}

// SEGGER RTT keeps its control block in a global RAM object; locate it for fast attach.
fn elf_rtt_symbol(elf: &object::File<'_>) -> Option<u64> {
    elf.symbols()
        .filter(|s| s.is_definition() && s.address() != 0)
        .find_map(|s| {
            let name = s.name().ok()?;
            matches!(name, "_SEGGER_RTT" | "SEGGER_RTT" | "_SEGGER_RTT_CB")
                .then(|| s.address())
        })
}

impl Image {
    pub fn is_machine(&self) -> bool {
        self.data.is_empty()
    }
    pub fn machine(path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            path,
            ..Default::default()
        })
    }
    pub fn load(path: PathBuf) -> Result<(Arc<Self>, crate::debug::Symbols)> {
        ensure!(
            fs::metadata(&path)?.len() <= 512 * 1024 * 1024,
            "ELF too large"
        );
        let data = fs::read(&path)?;
        Self::from_elf(path, data)
    }

    pub fn from_elf(path: PathBuf, data: Vec<u8>) -> Result<(Arc<Self>, crate::debug::Symbols)> {
        let elf = arm_elf(&data)?;
        let functions = elf_functions(&elf);
        let rtt = elf_rtt_symbol(&elf);
        let rows = lines(&elf)?;
        let files: Vec<_> = rows.keys().cloned().collect();
        let mut ranges = Vec::new();
        for (id, path) in files.iter().enumerate() {
            for &[a, b, line] in &rows[path] {
                if a < b {
                    ranges.push((a, b, id, line));
                }
            }
        }
        ranges.sort_unstable();
        let markers = mappings(&elf);
        let symbols = crate::debug::Symbols::new(&data);
        let globals = symbols.globals();
        Ok((
            Arc::new(Self {
                path,
                data,
                markers,
                functions,
                rtt,
                rows,
                files,
                globals,
                has_debug: symbols.has_debug(),
                ranges,
            }),
            symbols,
        ))
    }

    pub fn source_path(&self, id: usize) -> PathBuf {
        resolve_source(&self.path, Path::new(&self.files[id]))
    }

    pub fn location(&self, pc: u64) -> Option<(usize, u64)> {
        let at = pc & !1;
        let last = self.ranges.partition_point(|r| r.0 <= at);
        let &(_, end, file, line) = self.ranges.get(last.checked_sub(1)?)?;
        (at < end).then_some((file, line))
    }

    pub fn instructions(
        &self,
        spans: impl IntoIterator<Item = [u64; 3]>,
    ) -> Result<Vec<Instruction>> {
        if self.data.is_empty() {
            return Ok(vec![]);
        }
        let elf = object::File::parse(self.data.as_slice())?;
        let cs = Capstone::new()
            .arm()
            .mode(arch::arm::ArchMode::Thumb)
            .build()
            .map_err(|e| anyhow::anyhow!("Thumb decoder: {e}"))?;
        let text: Vec<_> = elf
            .sections()
            .filter(|s| s.kind() == SectionKind::Text)
            .collect();
        let map = &self.markers;
        let mut ins = BTreeMap::new();
        for [start, end, line] in spans {
            if let Some(sec) = text
                .iter()
                .find(|s| start >= s.address() && start - s.address() < s.size())
            {
                let data = sec.data()?;
                let end = end
                    .min(sec.address().saturating_add(data.len() as u64))
                    .min(start.saturating_add(4096));
                let mut at = start;
                while at < end {
                    let next = map
                        .range((at + 1)..end)
                        .next()
                        .map(|(pos, _)| *pos)
                        .unwrap_or(end);
                    if code_at(map, sec.address(), at) {
                        let off = (at - sec.address()) as usize;
                        let upper = (next - sec.address()) as usize;
                        if let Some(bytes) = data.get(off..upper) {
                            for i in cs
                                .disasm_all(bytes, at)
                                .map_err(|e| anyhow::anyhow!("disassembly: {e}"))?
                                .iter()
                            {
                                ins.entry(i.address()).or_insert_with(|| Instruction {
                                    address: i.address(),
                                    line,
                                    text: format!(
                                        "{} {}",
                                        i.mnemonic().unwrap_or(""),
                                        i.op_str().unwrap_or("")
                                    ),
                                    bytes: i
                                        .bytes()
                                        .iter()
                                        .map(|b| format!("{b:02x}"))
                                        .collect::<Vec<_>>()
                                        .join(" "),
                                });
                                if ins.len() >= 20000 {
                                    break;
                                }
                            }
                        }
                    }
                    at = next;
                }
            }
            ensure!(ins.len() < 20000, "disassembly page too large");
        }
        Ok(ins.into_values().collect())
    }
}

// Resolve moved build trees by preferring the longest matching DWARF suffix.
fn resolve_source(elf: &Path, original: &Path) -> PathBuf {
    if original.is_absolute() && original.is_file() {
        return original.to_owned();
    }
    let roots: Vec<_> = elf
        .ancestors()
        .skip(1)
        .take(5)
        .filter(|dir| dir.parent().is_some())
        .collect();
    if original.is_relative() {
        for root in &roots {
            let path = root.join(original);
            if path.is_file() {
                return path;
            }
        }
    }
    let parts: Vec<_> = original
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(p) => Some(p),
            _ => None,
        })
        .collect();
    for i in parts.len().saturating_sub(10)..parts.len() {
        let tail: PathBuf = parts[i..].iter().collect();
        for root in &roots {
            let path = root.join(&tail);
            if path.is_file() {
                return path;
            }
        }
    }
    original.to_owned()
}

pub fn disassemble(pc: u64, data: &[u8]) -> Result<Vec<Instruction>> {
    let cs = Capstone::new()
        .arm()
        .mode(arch::arm::ArchMode::Thumb)
        .build()
        .map_err(|e| anyhow::anyhow!("Thumb decoder: {e}"))?;
    let ins = cs
        .disasm_all(data, pc)
        .map_err(|e| anyhow::anyhow!("反汇编失败 {e}"))?;
    Ok(ins
        .iter()
        .map(|i| Instruction {
            address: i.address(),
            line: 0,
            text: format!(
                "{} {}",
                i.mnemonic().unwrap_or_default(),
                i.op_str().unwrap_or_default()
            ),
            bytes: i
                .bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(" "),
        })
        .collect())
}

pub fn source(path: &Path) -> Result<Vec<String>> {
    ensure!(
        fs::metadata(path)?.len() <= 4 * 1024 * 1024,
        "源文件超过 4 MiB"
    );
    let data = fs::read(path)?;
    Ok(String::from_utf8_lossy(&data)
        .trim_start_matches('\u{feff}')
        .lines()
        .map(|s| s.replace('\t', "    "))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moved_sources_and_live_thumb() -> Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let file = resolve_source(
            &root.join("target/debug/app.elf"),
            Path::new("old/build/src/main.rs"),
        );
        assert_eq!(file, root.join("src/main.rs"));
        let ins = disassemble(0x8004000, &[0, 0xbf, 0x70, 0x47])?;
        assert_eq!(ins.len(), 2);
        assert_eq!(ins[1].address, 0x8004002);
        assert!(ins[1].text.contains("bx"));
        Ok(())
    }
    #[test]
    fn paths_and_mapping_symbols() {
        assert_eq!(full("E:\\fw", "src\\a.c"), "E:/fw/src/a.c");
        assert_eq!(full("D:/old", "E:/src/a.c"), "E:/src/a.c");
        let map = BTreeMap::from([(10, true), (14, false), (24, true)]);
        assert!(!code_at(&map, 10, 14));
        assert!(code_at(&map, 10, 24));
    }
}
