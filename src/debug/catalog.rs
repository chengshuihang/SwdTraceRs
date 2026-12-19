//! The picker and session admission use the same offline probe-rs registry.
use anyhow::{ensure, Context, Result};
use probe_rs::config;
use std::{collections::BTreeMap, sync::OnceLock};

pub struct Chip {
    pub name: String,
    pub packages: Vec<String>,
    search: String,
}

impl Chip {
    pub fn matches(&self, query: &str) -> bool {
        self.search.contains(query)
    }
}

pub type Catalog = BTreeMap<String, Vec<Chip>>;

pub fn targets() -> &'static Catalog {
    static TARGETS: OnceLock<Catalog> = OnceLock::new();
    TARGETS.get_or_init(|| {
        let mut groups = Catalog::new();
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
                let search = chip
                    .package_variants()
                    .map(|v| v.to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join("\n");
                groups.entry(vendor.into()).or_default().push(Chip {
                    name: chip.name,
                    packages: chip.package_variants,
                    search,
                });
            }
        }
        for chips in groups.values_mut() {
            chips.sort_by_cached_key(|c| c.name.to_ascii_lowercase());
            chips.dedup_by(|a, b| a.name == b.name);
        }
        groups
    })
}

pub fn exact(input: &str) -> Option<&'static str> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let mut matches = targets().values().flatten().filter(|c| {
        c.name.eq_ignore_ascii_case(input)
            || c.packages.iter().any(|p| p.eq_ignore_ascii_case(input))
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first.name.as_str())
}

pub fn resolve(input: &str) -> Result<config::Target> {
    let canonical = exact(input).with_context(|| {
        format!("无法唯一确定单核 Cortex-M 芯片 {input}，请从列表中选择完整型号")
    })?;
    let target = config::get_target_by_name(canonical)?;
    ensure!(
        target.name == canonical
            && target.cores.len() == 1
            && target.cores[0].core_type.is_cortex_m(),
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
        assert_eq!(exact(" stm32f407vgtx "), Some("STM32F407VG"));
        assert!(targets().len() > 1);
        assert!(targets()["STMicroelectronics"]
            .iter()
            .any(|c| c.matches("743vitx")));
        assert!(exact("").is_none());
    }
}
