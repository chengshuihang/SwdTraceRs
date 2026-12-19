//! Native Cortex-M7 inspection for the qualified STM32H743 target.
use anyhow::{ensure, Result};
use probe_rs::{Core, MemoryInterface, RegisterId};

use super::{within, AXI, D3, DTCM, FLASH};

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
    // STM32H743 Cortex-M7 DCRSR register selectors.
    const NAMES: &[&str] = &[
        "r0", "r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9", "r10", "r11", "r12", "sp",
        "lr", "pc", "xpsr", "msp", "psp",
    ];
    let mut regs = Vec::new();
    for (id, name) in NAMES.iter().enumerate() {
        let read: Option<u32> = core.read_core_reg(RegisterId(id as u16)).ok();
        regs.push(((*name).to_owned(), read));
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

fn data_ram(at: u64, n: usize) -> bool {
    // Limit reads to one allowlisted on-chip data RAM bank at a time.
    let d2_sram1 = 0x3000_0000..0x3002_0000;
    let d2_sram2 = 0x3002_0000..0x3004_0000;
    let d2_sram3 = 0x3004_0000..0x3004_8000;
    [DTCM, AXI, d2_sram1, d2_sram2, d2_sram3, D3]
        .into_iter()
        .any(|r| within(r, at, n))
}

fn supported_memory(at: u64, n: usize) -> bool {
    (1..=4096).contains(&n) && (within(FLASH, at, n) || data_ram(at, n))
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

fn checked_write(at: u64, desired: &str, expected: &str) -> Result<(Vec<u8>, Vec<u8>)> {
    let data = decode_block(desired)?;
    let before = decode_block(expected)?;
    ensure!(
        data.len() == before.len() && data_ram(at, data.len()),
        "write must fit within one approved SRAM bank and match the snapshot length"
    );
    Ok((data, before))
}

pub fn write_memory(
    core: &mut Core<'_>,
    at: u64,
    desired: &str,
    expected: &str,
) -> Result<Vec<u8>> {
    let (data, before) = checked_write(at, desired, expected)?;
    ensure!(halted(core)?, "memory write requires a halted core");
    super::watch_expr::verify_cache(core, at, data.len())?;
    let mut actual = vec![0u8; data.len()];
    core.read(at, &mut actual)?;
    ensure!(
        actual == before,
        "RAM changed since the last read; no write"
    );
    ensure!(halted(core)?, "target resumed before write");
    // Byte accesses only: never rewrite neighbouring bytes on an unaligned edit.
    // A probe failure can leave a partial write. Do not retry or auto-restore.
    super::watch_expr::verify_cache(core, at, data.len())?;
    core.write_8(at, &data)?;
    core.flush()?;
    ensure!(halted(core)?, "target resumed during write; result unknown");
    core.read(at, &mut actual)?;
    ensure!(
        halted(core)? && actual == data,
        "RAM write could not be verified; read again"
    );
    Ok(actual)
}

pub fn memory(core: &mut Core<'_>, at: u64, n: usize) -> Result<Vec<u8>> {
    ensure!(
        supported_memory(at, n),
        "read must fit within Flash or one approved SRAM bank (1 to 4096 bytes)"
    );
    ensure!(halted(core)?, "memory inspection requires a halted core");
    let mut data = vec![0u8; n];
    // The optimized read may align to 32 bits, always inside the same bank
    // because all allowed boundaries are aligned to a word.
    core.read(at, &mut data)?;
    ensure!(halted(core)?, "target resumed during memory inspection");
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_bounded_and_never_writes_flash_or_peripherals() {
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
