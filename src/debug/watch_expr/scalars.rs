//! Read-only index. Do not build probe-rs's entire static variable cache to
//! read one scalar: evaluating unrelated data can exhaust the Watch budget.
use super::Scalar;
use anyhow::{ensure, Result};
use gimli::{self as g, AttributeValue as A, DwarfSections, EndianSlice, LittleEndian, SectionId};
use object::{Object, ObjectSection, ObjectSymbol, SectionKind, SymbolKind};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

type Reader<'a> = EndianSlice<'a, LittleEndian>;
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub(super) declaration_only: bool,
    pub(super) addr: u64,
    pub(super) kind: Scalar,
    pub(super) size: usize,
    pub(super) ty: String,
}

#[derive(Default)]
pub(crate) struct Index {
    scalar: HashMap<String, Entry>,
    pub(super) sections: Option<DwarfSections<Vec<u8>>>,
    // Single linked objects with matching absolute DWARF locations.
    pub(super) objects: HashMap<String, Option<(g::DebugInfoOffset, g::UnitOffset, u64, usize)>>,
    // Names reachable from probe-rs-debug's static scope (unit root + namespaces).
    static_names: HashSet<String>,
}

impl Index {
    pub(super) fn get(&self, root: &str) -> Option<&Entry> {
        self.scalar.get(root)
    }
    pub(super) fn has_static(&self, root: &str) -> bool {
        self.static_names.contains(root)
    }
    pub(crate) fn globals(&self) -> Vec<crate::debug::Global> {
        let mut entries: Vec<_> = self
            .scalar
            .iter()
            .map(|(name, s)| crate::debug::Global {
                name: name.clone(),
                ty: s.ty.clone(),
                address: s.addr,
                width: s.size,
                kind: s.kind,
            })
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }
}

// A declaration is sufficient only if the linker provides exactly one
// matching object. Definitions must also agree on the absolute location.
fn entry<'a>(
    dw: &g::Dwarf<Reader<'a>>,
    unit: &g::Unit<Reader<'a>>,
    die: &g::DebuggingInformationEntry<'_, '_, Reader<'a>>,
    addr: u64,
    size: usize,
) -> Option<Entry> {
    if !matches!(die.attr_value(g::DW_AT_external).ok()?, Some(A::Flag(true)))
        || die.attr_value(g::DW_AT_linkage_name).ok()?.is_some()
    {
        return None;
    }
    let declaration_only = match die.attr_value(g::DW_AT_location).ok()? {
        Some(A::Exprloc(expr)) => {
            let mut ops = expr.operations(unit.encoding());
            if !matches!(ops.next().ok()?, Some(g::Operation::Address { address }) if address == addr)
                || ops.next().ok()?.is_some()
            {
                return None;
            }
            false
        }
        None if matches!(
            die.attr_value(g::DW_AT_declaration).ok()?,
            Some(A::Flag(true))
        ) =>
        {
            true
        }
        _ => return None,
    };
    let mut ty = die.attr_value(g::DW_AT_type).ok()??;
    for _ in 0..16 {
        let A::UnitRef(offset) = ty else { return None };
        let t = unit.entry(offset).ok()?;
        match t.tag() {
            g::DW_TAG_typedef | g::DW_TAG_const_type | g::DW_TAG_volatile_type => {
                ty = t.attr_value(g::DW_AT_type).ok()??;
            }
            g::DW_TAG_base_type => {
                if t.attr_value(g::DW_AT_byte_size).ok()??.udata_value()? != size as u64 {
                    return None;
                }
                let A::Encoding(enc) = t.attr_value(g::DW_AT_encoding).ok()?? else {
                    return None;
                };
                let kind = match enc {
                    g::DW_ATE_unsigned | g::DW_ATE_unsigned_char => Scalar::Unsigned,
                    g::DW_ATE_signed | g::DW_ATE_signed_char => Scalar::Signed,
                    g::DW_ATE_boolean if size == 1 => Scalar::Bool,
                    g::DW_ATE_float if size == 4 => Scalar::F32,
                    g::DW_ATE_float if size == 8 => Scalar::F64,
                    _ => return None,
                };
                let ty = dw
                    .attr_string(unit, t.attr_value(g::DW_AT_name).ok()??)
                    .ok()?
                    .to_string()
                    .ok()?
                    .to_owned();
                return Some(Entry {
                    addr,
                    size,
                    kind,
                    ty,
                    declaration_only,
                });
            }
            _ => return None,
        }
    }
    None
}

// Names can live on a specification/origin DIE instead of the definition.
fn static_name<'a>(
    dw: &g::Dwarf<Reader<'a>>,
    unit: &g::Unit<Reader<'a>>,
    die: &g::DebuggingInformationEntry<'_, '_, Reader<'a>>,
) -> Option<String> {
    let name = |entry: &g::DebuggingInformationEntry<'_, '_, Reader<'a>>| -> Option<String> {
        let attr = entry.attr_value(g::DW_AT_name).ok()??;
        let text = dw.attr_string(unit, attr).ok()?.to_string().ok()?;
        Some(text.to_owned())
    };
    if let Some(name) = name(die) {
        return Some(name);
    }
    for at in [g::DW_AT_specification, g::DW_AT_abstract_origin] {
        if let Ok(Some(A::UnitRef(offset))) = die.attr_value(at) {
            if let Ok(other) = unit.entry(offset) {
                if let Some(name) = name(&other) {
                    return Some(name);
                }
            }
        }
    }
    None
}

pub(crate) fn build(bytes: &[u8]) -> Result<Index> {
    let elf = object::File::parse(bytes)?;
    ensure!(
        elf.architecture() == object::Architecture::Arm
            && elf.is_little_endian()
            && elf.kind() == object::ObjectKind::Executable,
        "expected linked little-endian ARM ELF"
    );
    let mut symbols = HashMap::new();
    for sym in elf
        .symbols()
        .filter(|s| s.is_definition() && s.kind() == SymbolKind::Data)
    {
        let Ok(name) = sym.name() else { continue };
        let candidate = (|| {
            if sym.size() == 0 || sym.size() > u32::MAX as u64 {
                return None;
            }
            let sec = elf.section_by_index(sym.section_index()?).ok()?;
            let addr = sym.address();
            if !matches!(
                sec.kind(),
                SectionKind::Data | SectionKind::UninitializedData | SectionKind::ReadOnlyData
            ) || addr.checked_sub(sec.address())?.checked_add(sym.size())? > sec.size()
                // Index independently of the attached target. Access is checked on each read.
                || addr.checked_add(sym.size())? > 1u64<<32
            {
                return None;
            }
            Some((addr, sym.size() as usize, sym.is_global()))
        })();
        symbols
            .entry(name)
            .and_modify(|e| *e = None)
            .or_insert(candidate);
    }
    let sections = DwarfSections::load(|id: SectionId| -> Result<Vec<u8>> {
        Ok(elf
            .section_by_name(id.name())
            .map(|s| s.uncompressed_data())
            .transpose()?
            .unwrap_or(Cow::Borrowed(&[]))
            .into_owned())
    })?;
    let dw = sections.borrow(|s| EndianSlice::new(s, LittleEndian));
    let mut units = dw.units();
    let mut entries = HashMap::new();
    let mut objects = HashMap::new();
    let mut static_names = HashSet::new();
    let mut ancestors: Vec<g::DwTag> = Vec::new();
    while let Some(header) = units.next()? {
        let unit = dw.unit(header)?;
        let mut iter = unit.entries();
        let mut depth = 0;
        while let Some((delta, die)) = iter.next_dfs()? {
            depth += delta;
            let tag = die.tag();
            // Mirror probe-rs-debug's static scope: unit children and namespaces only.
            let static_scope = if depth >= 1 {
                ancestors.truncate(depth as usize - 1);
                ancestors.iter().all(|t| *t == g::DW_TAG_namespace)
            } else {
                ancestors.clear();
                false
            };
            if depth >= 1 {
                ancestors.push(tag);
            }
            if static_scope && tag == g::DW_TAG_variable {
                if let Some(name) = static_name(&dw, &unit, die) {
                    static_names.insert(name);
                }
            }
            if depth != 1 || tag != g::DW_TAG_variable {
                continue;
            }
            let Some(attr) = die.attr_value(g::DW_AT_name)? else {
                continue;
            };
            let name = dw.attr_string(&unit, attr)?.to_string()?;
            let Some(Some(&(addr, size, global))) = symbols.get(name).map(Option::as_ref) else {
                continue;
            };
            if let Some(A::Exprloc(expr)) = die.attr_value(g::DW_AT_location)? {
                let mut ops = expr.operations(unit.encoding());
                if let (Some(header), Ok(Some(g::Operation::Address { address }))) =
                    (unit.header.offset().as_debug_info_offset(), ops.next())
                {
                    if address == addr && matches!(ops.next(), Ok(None)) {
                        objects
                            .entry(name.to_owned())
                            .and_modify(|e| *e = None)
                            .or_insert(Some((header, die.offset(), addr, size)));
                    }
                }
            }
            if !global || !matches!(size, 1 | 2 | 4 | 8) {
                continue;
            }
            let item = entry(&dw, &unit, die, addr, size);
            entries
                .entry(name.to_owned())
                .and_modify(
                    |prev: &mut Option<Entry>| match (prev.as_mut(), item.as_ref()) {
                        (Some(a), Some(b))
                            if a.kind == b.kind && a.size == b.size && a.ty == b.ty =>
                        {
                            a.declaration_only &= b.declaration_only;
                        }
                        _ => *prev = None,
                    },
                )
                .or_insert(item);
        }
    }
    Ok(Index {
        scalar: entries
            .into_iter()
            .filter_map(|(k, v)| v.map(|e| (k, e)))
            .collect(),
        sections: Some(sections),
        objects,
        static_names,
    })
}
