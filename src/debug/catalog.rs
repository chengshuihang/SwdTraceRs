// The same built-in registry is used offline by Tools and at session admission.
// Exclude generic, multi-core and non-Cortex-M targets. Never guess a device
// from a prefix or a package wildcard supplied by an imported project.
use anyhow::{ensure, Result};
use probe_rs::config;
use std::collections::{BTreeMap, BTreeSet};

pub fn targets() -> BTreeMap<String, BTreeSet<String>> {
    let mut groups = BTreeMap::<String, BTreeSet<String>>::new();
    for family in config::families() {
        for chip in family.variants {
            if chip.cores.len() != 1
                || !chip.cores[0].core_type.is_cortex_m()
                || chip.name.starts_with("Cortex-")
            {
                continue;
            }
            let vendor = if chip.name.starts_with("STM32") {
                "STMicroelectronics"
            } else {
                family
                    .manufacturer
                    .and_then(|code| code.get())
                    .unwrap_or("Other")
            };
            groups.entry(vendor.into()).or_default().insert(chip.name);
        }
    }
    groups
}

pub fn resolve(input: &str) -> Result<config::Target> {
    let name = if input == "STM32H743VITx" {
        "STM32H743VI"
    } else {
        input
    };
    ensure!(
        targets().values().any(|chips| chips.contains(name)),
        "unsupported chip"
    );
    let target = config::get_target_by_name(name)?;
    ensure!(
        target.name == name && target.cores.len() == 1 && target.cores[0].core_type.is_cortex_m(),
        "target mismatch"
    );
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn target_admission() {
        assert_eq!(resolve("STM32H743VITx").unwrap().name, "STM32H743VI");
        assert!(resolve("STM32F407VG").is_ok());
        assert!(resolve("STM32H743").is_err());
        assert!(resolve("Cortex-M4").is_err());
    }
}
