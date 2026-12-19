//! Stage and validate the complete image before allowing any target writes.
use super::*;
use object::{Object, ObjectSegment};
use probe_rs::{
    config::{MemoryRegion, Target},
    flashing::{FlashLoader, Format},
};
use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashFormat {
    Hex,
    Elf,
    Srec,
    Bin(u64),
}

impl FlashFormat {
    pub fn detect(path: &Path) -> Result<Self> {
        Ok(
            match path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "hex" | "ihex" | "ihx" => Self::Hex,
                "elf" | "axf" | "out" => Self::Elf,
                "s19" | "s28" | "s37" | "srec" | "srecord" | "mot" | "s68" | "s32" => Self::Srec,
                "bin" => Self::Bin(0),
                _ => bail!("不支持的烧写文件类型"),
            },
        )
    }
}

pub struct ProgramRequest {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub format: FlashFormat,
    pub attach: Option<(Probe, String, u32)>,
    pub entry: String,
}

pub fn default_base(chip: &str) -> Result<u64> {
    let target = catalog::resolve(chip)?;
    let flash = || {
        target
            .memory_map
            .iter()
            .filter_map(MemoryRegion::as_nvm_region)
    };
    flash()
        .find(|n| n.is_boot_memory())
        .or_else(|| flash().min_by_key(|n| n.range.start))
        .map(|n| n.range.start)
        .context("芯片没有可用的 Flash 区域")
}

// S1/S2/S3 carry big-endian 16/24/32-bit addresses. Count includes the checksum.
fn srec(loader: &mut FlashLoader, bytes: &[u8]) -> Result<()> {
    let text = std::str::from_utf8(bytes)?.trim_start_matches('\u{feff}');
    let mut count = 0u64;
    let mut declared = None;
    let mut ended = false;
    for (idx, line) in text.lines().enumerate() {
        let n = idx + 1;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        ensure!(!ended, "S-record 第 {n} 行位于终止记录之后");
        ensure!(
            line.is_ascii()
                && line.starts_with(['S', 's'])
                && (10..=514).contains(&line.len())
                && line.len() % 2 == 0,
            "S-record 第 {n} 行格式错误"
        );
        let kind = line.as_bytes()[1];
        let width = match kind {
            b'0' | b'1' | b'5' | b'9' => 2,
            b'2' | b'6' | b'8' => 3,
            b'3' | b'7' => 4,
            _ => bail!("S-record 第 {n} 行类型无效"),
        };
        let data = (2..line.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&line[i..i + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .with_context(|| format!("S-record 第 {n} 行数据无效"))?;
        ensure!(
            data.len() == data[0] as usize + 1 && data.len() >= width + 2,
            "S-record 第 {n} 行长度错误"
        );
        ensure!(
            data.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)) == 0xff,
            "S-record 第 {n} 行校验和错误"
        );
        let address = data[1..=width]
            .iter()
            .fold(0u64, |a, b| a * 256 + u64::from(*b));
        let payload = &data[width + 1..data.len() - 1];
        match kind {
            b'1'..=b'3' => {
                loader.add_data(address, payload)?;
                count += 1;
            }
            b'0' => {}
            b'5' | b'6' => {
                ensure!(
                    payload.is_empty() && declared.is_none(),
                    "S-record 计数记录错误"
                );
                declared = Some(address);
            }
            _ => {
                ensure!(payload.is_empty(), "S-record 终止记录错误");
                ended = true;
            }
        }
    }
    ensure!(ended, "S-record 缺少 S7/S8/S9 终止记录");
    ensure!(
        declared.is_none_or(|v| v == count),
        "S-record 数据记录数不匹配"
    );
    Ok(())
}

fn hex_text(bytes: &[u8]) -> Result<String> {
    let text = match bytes {
        [0xff, 0xfe, rest @ ..] | [0xfe, 0xff, rest @ ..] => {
            ensure!(rest.len() % 2 == 0, "UTF-16 HEX 文件被截断");
            let decode = if bytes[0] == 0xff {
                u16::from_le_bytes
            } else {
                u16::from_be_bytes
            };
            char::decode_utf16(rest.chunks_exact(2).map(|p| decode([p[0], p[1]])))
                .collect::<Result<String, _>>()
                .context("无效的 UTF-16 HEX 文件")?
        }
        _ => std::str::from_utf8(bytes)
            .context("HEX 需使用 ASCII、UTF-8 或带 BOM 的 UTF-16")?
            .trim_start_matches('\u{feff}')
            .to_owned(),
    };
    let mut normalized = String::with_capacity(text.len());
    let mut eof = false;
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        ensure!(!eof, "HEX 第 {} 行在结束记录之后", i + 1);
        ensure!(line.len() <= 521, "HEX 第 {} 行超过最大记录长度", i + 1);
        // probe-rs stops at the first type 01 record, even if data follows.
        // Require one canonical terminator. The loader checks all checksums.
        if line.get(7..9) == Some("01") {
            ensure!(
                line.eq_ignore_ascii_case(":00000001FF"),
                "HEX 第 {} 行结束记录无效",
                i + 1
            );
            eof = true;
        }
        normalized.push_str(line);
        normalized.push('\n');
    }
    ensure!(eof, "HEX 缺少结束记录，文件可能被截断");
    Ok(normalized)
}

fn validate_flash(target: &Target, loader: &FlashLoader) -> Result<()> {
    ensure!(loader.data().next().is_some(), "镜像中没有可烧写的数据");
    // add_data also accepts RAM. Only stage NVM, allowing adjacent banks.
    for (start, bytes) in loader.data() {
        let mut at = start;
        let end = start + bytes.len() as u64;
        while at < end {
            at = target
                .memory_map
                .iter()
                .find_map(|region| match region {
                    MemoryRegion::Nvm(nvm) if nvm.range.contains(&at) => Some(nvm.range.end),
                    _ => None,
                })
                .with_context(|| format!("地址 0x{at:08X} 不在 {} 的 Flash 中", target.name))?;
        }
    }
    Ok(())
}

fn stage(
    session: &mut Session,
    loader: &mut FlashLoader,
    bytes: &[u8],
    op: FlashFormat,
) -> Result<()> {
    match op {
        FlashFormat::Srec => srec(loader, bytes)?,
        FlashFormat::Bin(base) => {
            ensure!(
                base.checked_add(bytes.len() as u64)
                    .is_some_and(|end| end <= 1u64 << 32),
                "BIN 地址越界"
            );
            loader.add_data(base, bytes)?;
        }
        FlashFormat::Elf => {
            // probe-rs 0.27 can skip PT_LOAD segments without matching sections.
            // Count file-backed bytes only, so a skipped segment cannot go unnoticed.
            let elf = crate::image::arm_elf(bytes)?;
            let expected: u64 = elf.segments().map(|s| s.file_range().1).sum();
            loader.load_image(session, &mut Cursor::new(bytes), Format::Elf, None)?;
            let staged: u64 = loader.data().map(|(_, data)| data.len() as u64).sum();
            ensure!(
                staged == expected,
                "ELF 存在未载入的 PT_LOAD 段，已取消烧写"
            );
        }
        FlashFormat::Hex => {
            let text = hex_text(bytes)?;
            loader.load_image(
                session,
                &mut Cursor::new(text.as_bytes()),
                Format::Hex,
                None,
            )?;
        }
    }
    Ok(())
}

pub fn read_firmware(path: &Path, op: FlashFormat) -> Result<Vec<u8>> {
    let limit = match op {
        FlashFormat::Elf => 512 * 1024 * 1024,
        _ => 32 * 1024 * 1024,
    };
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "镜像文件过大");
    ensure!(!bytes.is_empty(), "镜像文件为空");
    Ok(bytes)
}

pub(super) fn image_loader(
    session: &mut Session,
    bytes: &[u8],
    op: FlashFormat,
) -> Result<FlashLoader> {
    let mut loader = session.target().flash_loader();
    stage(session, &mut loader, bytes, op)?;
    validate_flash(session.target(), &loader)?;
    Ok(loader)
}

// FlashLoader::verify loads a RAM algorithm and resets the target. For a
// standalone comparison use only memory reads, preserving the halted context.
pub(super) fn compare(
    loader: &FlashLoader,
    mut read: impl FnMut(u64, &mut [u8]) -> Result<()>,
) -> Result<()> {
    let mut buffer = [0; 4096];
    for (mut at, data) in loader.data() {
        for chunk in data.chunks(buffer.len()) {
            let actual = &mut buffer[..chunk.len()];
            read(at, actual).with_context(|| format!("读取 Flash 失败，地址 0x{at:08X}"))?;
            if let Some(i) = actual.iter().zip(chunk).position(|(a, b)| a != b) {
                bail!(
                    "校验失败，地址 0x{:08X}，文件 0x{:02X}，芯片 0x{:02X}",
                    at + i as u64,
                    chunk[i],
                    actual[i]
                );
            }
            at += chunk.len() as u64;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use probe_rs::{config::get_target_by_name, probe::fake_probe::FakeProbe};

    // Use the same mock session as probe-rs's fake_probe tests. Image loading
    // uses the H743 loader's memory map, and never opens a USB probe.
    fn load(data: &[u8], op: FlashFormat) -> Result<FlashLoader> {
        let mut session = FakeProbe::with_mocked_core()
            .into_probe()
            .attach("nrf51822_xxAC", Permissions::default())?;
        let target = get_target_by_name("STM32H743VI")?;
        let mut loader = target.flash_loader();
        stage(&mut session, &mut loader, data, op)?;
        validate_flash(&target, &loader)?;
        Ok(loader)
    }

    #[test]
    fn srecord_widths_counts_and_termination() -> Result<()> {
        for ext in ["s19", "S28", "s37", "mot", "SREC"] {
            assert_eq!(
                FlashFormat::detect(Path::new(&format!("test.{ext}")))?,
                FlashFormat::Srec
            );
        }
        let data = b"S0030000FC\nS3070800000000BF31\nS5030001FB\nS70508000000F2\n";
        let loader = load(data, FlashFormat::Srec)?;
        assert_eq!(
            loader.data().collect::<Vec<_>>(),
            [(0x08000000, &[0, 0xbf][..])]
        );
        let target = get_target_by_name("nrf51822_xxAC")?;
        for file in [
            "S105000000BF3B\nS9030000FC",
            "S20600000000BF3A\nS804000000FB",
        ] {
            let mut loader = target.flash_loader();
            srec(&mut loader, file.as_bytes())?;
            validate_flash(&target, &loader)?;
            assert!(loader.has_data_for_address(1));
        }
        for file in [
            "S3070800000000BF30\nS70508000000F2",
            "S3070800000000BF31",
            "S5030001FB\nS70508000000F2",
            "S70508000000F2\nS3070800000000BF31",
        ] {
            assert!(srec(&mut target.flash_loader(), file.as_bytes()).is_err());
        }
        Ok(())
    }
    #[test]
    fn bin_base_and_bootloader_offset() -> Result<()> {
        assert_eq!(default_base("STM32H743VI")?, 0x0800_0000);
        assert_eq!(default_base("nrf51822_xxAC")?, 0);
        let loader = load(b"firmware", FlashFormat::Bin(0x08020000))?;
        assert_eq!(loader.data().next(), Some((0x08020000, &b"firmware"[..])));
        assert!(load(b"", FlashFormat::Bin(0x08000000)).is_err());
        assert!(load(b"firmware", FlashFormat::Bin(0x24000000)).is_err());
        assert!(load(b"firmware", FlashFormat::Bin(0xfffffffe)).is_err());
        Ok(())
    }

    #[test]
    fn hex_handles_start_addresses_order_and_encoding() -> Result<()> {
        let input = "  :020000021000EC  \r\n \t\n:020000040800F2\n:020002000304F5\n:020000000102FB\n:0400000300000000F9\n:0400000508000001EE\n:00000001FF\n";
        let utf8 = format!("\u{feff}{input}");
        let utf16: Vec<u8> = utf8.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = utf8.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for bytes in [utf8.as_bytes(), &utf16, &be] {
            let loader = load(bytes, FlashFormat::Hex)?;
            assert_eq!(
                loader
                    .data()
                    .flat_map(|(_, d)| d.iter().copied())
                    .collect::<Vec<_>>(),
                [1, 2, 3, 4]
            );
            assert!(loader.has_data_for_address(0x0800_0000));
            assert!(loader.has_data_for_address(0x0800_0003));
        }
        Ok(())
    }

    #[test]
    fn invalid_hex_never_reaches_verify_or_program() {
        for text in [
            ":00000001FF",
            ":020000040800F2\n:020000000102FB",
            ":020000040800F2\n:020000000102FB\n:00000001FF\n:020002000304F5",
            ":020000040800F2\n:020000000102FC\n:00000001FF",
            ":020000040800F2\n:020000000102FB\n:020000000102FB\n:00000001FF",
            ":020000042400D6\n:020000000102FB\n:00000001FF",
            ":020000040820D2\n:020000000102FB\n:00000001FF",
        ] {
            assert!(load(text.as_bytes(), FlashFormat::Hex).is_err(), "{text}");
        }
        assert!(hex_text(&[0xff, 0xfe, 0x20]).is_err());
    }

    #[test]
    fn readback_checks_sparse_data_across_bank_and_chunk_boundaries() -> Result<()> {
        let target = get_target_by_name("STM32H743VI")?;
        let mut loader = target.flash_loader();
        loader.add_data(0x080f_fff0, &[0x55; 4099])?;
        loader.add_data(0x0810_4000, &[0x55])?;
        validate_flash(&target, &loader)?;
        let mut calls = vec![];
        compare(&loader, |at, data| {
            calls.push((at, data.len()));
            data.fill(0x55);
            Ok(())
        })?;
        assert_eq!(
            calls,
            [(0x080f_fff0, 4096), (0x0810_0ff0, 3), (0x0810_4000, 1)]
        );
        let err = compare(&loader, |_, data| {
            data.fill(0x55);
            data[2] = 0;
            Ok(())
        })
        .unwrap_err();
        assert!(err.to_string().contains("080FFFF2"));
        Ok(())
    }

    #[test]
    fn elf_stages_physical_address_and_only_file_backed_bytes() -> Result<()> {
        // Tiny ELF32, one PT_LOAD with a RAM VMA, Flash LMA and four data bytes.
        let mut elf = [0u8; 0x110];
        elf[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
        for (offset, word) in [
            (16, 0x0028_0002u32),
            (20, 1),
            (28, 52),
            (32, 0x80),
            (40, 0x0020_0034),
            (44, 0x0028_0001),
            (48, 0x0002_0003),
            (52, 1),
            (56, 0x100),
            (60, 0x2400_0000),
            (64, 0x0800_4000),
            (68, 4),
            (72, 16),
            (0xa8, 1),
            (0xac, 1),
            (0xb0, 3),
            (0xb4, 0x2400_0000),
            (0xb8, 0x100),
            (0xbc, 4),
            (0xd4, 3),
            (0xe0, 0x104),
            (0xe4, 7),
        ] {
            elf[offset..offset + 4].copy_from_slice(&word.to_le_bytes());
        }
        elf[0x100..0x10b].copy_from_slice(b"ABCD\0.data\0");
        let loader = load(&elf, FlashFormat::Elf)?;
        assert_eq!(
            loader.data().collect::<Vec<_>>(),
            [(0x0800_4000, &b"ABCD"[..])]
        );
        elf[18] = 3; // x86
        assert!(load(&elf, FlashFormat::Elf).is_err());
        Ok(())
    }
}
