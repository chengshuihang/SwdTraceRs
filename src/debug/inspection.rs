//! Register and memory access for the attached Cortex-M core.
use anyhow::{ensure, Result};
use probe_rs::{Core, CoreType, MemoryInterface};

use super::TargetMap;

const DHCSR: u64 = 0xe000_edf0;
const S_HALT: u32 = 1 << 17;

const CFSR: u64 = 0xe000_ed28;
const HFSR: u64 = 0xe000_ed2c;
const MMFAR: u64 = 0xe000_ed34;
const BFAR: u64 = 0xe000_ed38;
const MMARVALID: u32 = 1 << 7;
const BFARVALID: u32 = 1 << 15;

// Core::status() clears DFSR, so inspection checks the halt bit directly.
fn halted(core: &mut Core<'_>) -> Result<bool> {
    Ok(core.read_word_32(DHCSR)? & S_HALT != 0)
}

fn valid_fault_address(cfsr: Option<u32>, mask: u32) -> bool {
    cfsr.is_some_and(|bits| bits & mask != 0)
}

pub fn registers(core: &mut Core<'_>) -> Result<Vec<(String, Option<u32>)>> {
    ensure!(halted(core)?, "register inspection requires a halted core");
    let mut regs = Vec::new();
    for reg in core.registers().core_registers() {
        let read: Option<u32> = core.read_core_reg(reg.id()).ok();
        regs.push((reg.name().to_owned(), read));
    }
    // ARMv6-M and ARMv8-M Baseline do not expose the full fault-status block.
    let faults = matches!(core.core_type(), CoreType::Armv7m | CoreType::Armv7em)
        || (core.core_type() == CoreType::Armv8m
            && core
                .read_word_32(0xe000_ed00)
                .is_ok_and(|v| matches!((v >> 4) & 0xfff, 0xd21 | 0xd22 | 0xd23 | 0xd31)));
    if !faults {
        ensure!(
            halted(core)? && regs.iter().any(|(_, v)| v.is_some()),
            "无法读取内核寄存器"
        );
        return Ok(regs);
    }
    let cfsr = core.read_word_32(CFSR).ok();
    let hfsr = core.read_word_32(HFSR).ok();
    let mmfar = if valid_fault_address(cfsr, MMARVALID) {
        core.read_word_32(MMFAR).ok()
    } else {
        None
    };
    let bfar = if valid_fault_address(cfsr, BFARVALID) {
        core.read_word_32(BFAR).ok()
    } else {
        None
    };
    ensure!(halted(core)?, "target resumed during register inspection");
    ensure!(
        regs.iter().any(|(_, v)| v.is_some()) || cfsr.is_some() || hfsr.is_some(),
        "register inspection could not read any registers"
    );
    for (name, value) in [
        ("CFSR", cfsr),
        ("HFSR", hfsr),
        ("MMFAR", mmfar),
        ("BFAR", bfar),
    ] {
        regs.push((name.to_owned(), value));
    }
    Ok(regs)
}

fn supported_memory(map: &TargetMap, at: u64, n: usize) -> bool {
    (1..=4096).contains(&n) && map.readable(at, n)
}

fn decode_block(s: &str) -> Result<Vec<u8>> {
    ensure!(
        (2..=512).contains(&s.len())
            && s.len() % 2 == 0
            && s.bytes().all(|c| c.is_ascii_hexdigit()),
        "expected 1 to 256 hexadecimal bytes"
    );
    (0..s.len())
        .step_by(2)
        .map(|i| Ok(u8::from_str_radix(&s[i..i + 2], 16)?))
        .collect()
}

fn checked_write(
    map: &TargetMap,
    at: u64,
    desired: &str,
    expected: &str,
) -> Result<(Vec<u8>, Vec<u8>)> {
    let data = decode_block(desired)?;
    let before = decode_block(expected)?;
    ensure!(
        data.len() == before.len() && map.writable(at, data.len()),
        "写入必须限于当前芯片的一个可写 RAM 区域，且长度须匹配读取快照"
    );
    Ok((data, before))
}

pub fn write_memory(
    map: &TargetMap,
    core: &mut Core<'_>,
    at: u64,
    desired: &str,
    expected: &str,
) -> Result<Vec<u8>> {
    let (data, before) = checked_write(map, at, desired, expected)?;
    ensure!(halted(core)?, "memory write requires a halted core");
    super::watch_expr::verify_cache(core, map, at, data.len())?;
    let mut actual = vec![0u8; data.len()];
    core.read_8(at, &mut actual)?;
    ensure!(
        actual == before,
        "RAM changed since the last read; no write"
    );
    ensure!(halted(core)?, "target resumed before write");
    // Byte accesses only: never rewrite neighbouring bytes on an unaligned edit.
    // A probe failure can leave a partial write. Do not retry or auto-restore.
    super::watch_expr::verify_cache(core, map, at, data.len())?;
    core.write_8(at, &data)?;
    core.flush()?;
    ensure!(halted(core)?, "target resumed during write; result unknown");
    core.read_8(at, &mut actual)?;
    ensure!(
        halted(core)? && actual == data,
        "RAM write could not be verified; read again"
    );
    Ok(actual)
}

pub fn memory(map: &TargetMap, core: &mut Core<'_>, at: u64, n: usize) -> Result<Vec<u8>> {
    ensure!(
        supported_memory(map, at, n),
        "读取必须限于当前芯片的一个可读 RAM 或 Flash 区域（1 至 4096 字节）"
    );
    ensure!(halted(core)?, "memory inspection requires a halted core");
    let mut data = vec![0u8; n];
    if at % 4 == 0 && n % 4 == 0 {
        core.read(at, &mut data)?;
    } else {
        core.read_8(at, &mut data)?;
    }
    ensure!(halted(core)?, "target resumed during memory inspection");
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_bounded_and_never_writes_flash_or_peripherals() {
        let map = TargetMap::for_target(&crate::debug::catalog::resolve("STM32H743VI").unwrap());
        let checked_write =
            |at, desired: &str, before: &str| super::checked_write(&map, at, desired, before);
        let supported_memory = |at, n| super::supported_memory(&map, at, n);
        for base in [
            0x2000_0000,
            0x2400_0000,
            0x3000_0000,
            0x3002_0000,
            0x3004_0000,
            0x3800_0000,
        ] {
            assert!(supported_memory(base, 256));
            assert!(supported_memory(base, 4096));
            assert!(!supported_memory(base, 4097));
            assert!(checked_write(base + 1, &"af".repeat(256), &"00".repeat(256)).is_ok());
            assert!(checked_write(base, &"00".repeat(257), &"00".repeat(257)).is_err());
            assert!(!supported_memory(base, 0));
        }
        assert!(supported_memory(0x0800_0000, 4096));
        assert!(supported_memory(0x081f_ffff, 1));
        assert!(!supported_memory(0x081f_ffff, 2));
        assert!(checked_write(0x0800_0000, "aa", "00").is_err());
        assert!(checked_write(0x3001_ffff, "aaaa", "0000").is_err());
        assert!(checked_write(0x2000_0000, "aaaa", "00").is_err());
        for malformed in ["", "a", "+1", "-1", "ab c", "ç", "0xFF", "GG"] {
            assert!(decode_block(malformed).is_err());
        }
        for denied in [0x0820_0000, 0x1ff1_e800, 0x4000_0000, 0xe000_ed28, u64::MAX] {
            assert!(checked_write(denied, "aa", "00").is_err());
            assert!(!supported_memory(denied, 1));
        }
        assert!(supported_memory(0x3001_ffff, 1));
        assert!(!supported_memory(0x3001_ffff, 2));
        assert!(!supported_memory(0x3004_7fff, 2));
        assert!(!supported_memory(0x3800_ffff, 2));
    }

    #[test]
    fn writes_follow_target_permissions_even_below_0x20000000() {
        let f = TargetMap::for_target(&crate::debug::catalog::resolve("STM32F407VG").unwrap());
        let h = TargetMap::for_target(&crate::debug::catalog::resolve("STM32H743VI").unwrap());
        let at = 0x1000_0000;
        assert!(supported_memory(&f, at, 4));
        assert!(checked_write(&f, at, "0102", "0000").is_ok());
        assert!(checked_write(&h, at, "0102", "0000").is_err());
        assert!(checked_write(&f, 0x1000_ffff, "0102", "0000").is_err());
        assert!(!f.executable(at, 2));
        assert!(!supported_memory(&f, 0x0810_0000, 1));
    }

    #[test]
    fn address_status_bits_are_independent() {
        assert!(!valid_fault_address(None, MMARVALID));
        assert!(!valid_fault_address(Some(0), BFARVALID));
        assert!(valid_fault_address(Some(MMARVALID | BFARVALID), MMARVALID));
        assert!(valid_fault_address(Some(MMARVALID | BFARVALID), BFARVALID));
        assert!(!valid_fault_address(Some(BFARVALID), MMARVALID));
        assert!(!valid_fault_address(Some(MMARVALID), BFARVALID));
    }
}

#[path = "peripheral.rs"]
mod peripheral_reader;
pub(crate) use peripheral_reader::peripheral;
