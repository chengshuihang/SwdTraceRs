//! Manual, single-register inspection for the STM32H743 direct session.
//! Only GPIO configuration and the corresponding RCC gate register are readable.
use anyhow::{ensure, Context, Result};
use probe_rs::{Core, MemoryInterface};

const AHB4ENR: u64 = 0x5802_44e0;

fn approved_register(name: &str) -> Option<(u64, Option<u32>)> {
    if name == "RCC.AHB4ENR" {
        return Some((AHB4ENR, None));
    }
    let (port, reg) = name.split_once('.')?;
    let index = match port {
        "GPIOA" => 0,
        "GPIOB" => 1,
        "GPIOC" => 2,
        "GPIOD" => 3,
        "GPIOE" => 4,
        _ => return None,
    };
    let offset = match reg {
        "MODER" => 0x00,
        "OTYPER" => 0x04,
        "OSPEEDR" => 0x08,
        "PUPDR" => 0x0c,
        _ => return None,
    };
    Some((0x5802_0000 + index * 0x400 + offset, Some(1u32 << index)))
}

pub(crate) fn peripheral(core: &mut Core<'_>, name: &str) -> Result<(u64, u32)> {
    let (address, gate) =
        approved_register(name).context("register is not in the STM32H743 read-only list")?;
    ensure!(
        super::halted(core)?,
        "peripheral inspection requires a halted core"
    );
    if let Some(mask) = gate {
        ensure!(
            core.read_word_32(AHB4ENR)? & mask != 0,
            "GPIO clock is disabled; no peripheral read issued"
        );
        ensure!(
            super::halted(core)?,
            "target resumed before the peripheral read"
        );
    }
    let value = core.read_word_32(address)?;
    ensure!(
        super::halted(core)?,
        "target resumed during peripheral inspection"
    );
    Ok((address, value))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gpio_map_and_rejections() {
        assert_eq!(
            approved_register("GPIOA.MODER"),
            Some((0x5802_0000, Some(1)))
        );
        assert_eq!(
            approved_register("GPIOE.PUPDR"),
            Some((0x5802_100c, Some(16)))
        );
        assert_eq!(approved_register("RCC.AHB4ENR"), Some((0x5802_44e0, None)));
        for bad in [
            "0x58020000",
            "GPIOG.MODER",
            "GPIOA.BSRR",
            "GPIOA.MODER ",
            "USART1.RDR",
            "",
        ] {
            assert_eq!(approved_register(bad), None, "{bad}");
        }
    }
}
