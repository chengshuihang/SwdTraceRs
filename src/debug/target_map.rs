//! One immutable description shared by the session and its UI.
use super::{within, Global};
use probe_rs::{config::MemoryRegion, CoreType, Target};
use std::ops::Range;

#[derive(Debug)]
pub struct Region {
    pub name: String,
    pub range: Range<u64>,
    pub ram: bool,
    pub writable: bool,
    executable: bool,
    tcm: bool,
}

#[derive(Debug)]
pub struct TargetMap {
    pub chip: String,
    pub regions: Vec<Region>,
    pub core_type: CoreType,
}

impl TargetMap {
    pub(crate) fn for_target(target: &Target) -> Self {
        let core = &target.cores[0];
        let mut regions = Vec::new();
        for m in &target.memory_map {
            let (name, ram, writable, executable) = match m {
                MemoryRegion::Ram(r) if r.accessible_by(&core.name) && r.is_readable() => {
                    (r.name.as_deref(), true, r.is_writable(), r.is_executable())
                }
                MemoryRegion::Nvm(n) if n.accessible_by(&core.name) && n.is_readable() => {
                    (n.name.as_deref(), false, false, n.is_executable())
                }
                _ => continue,
            };
            let range = m.address_range();
            if range.is_empty() || range.end > 1u64 << 32 {
                continue;
            }
            let name = name
                .unwrap_or(if ram { "RAM" } else { "Flash" })
                .to_string();
            let upper = name.to_ascii_uppercase();
            let tcm = ram && (upper.starts_with("DTCM") || upper.starts_with("ITCM"));
            regions.push(Region {
                name,
                range,
                ram,
                writable,
                executable,
                tcm,
            });
        }
        Self {
            chip: target.name.clone(),
            regions,
            core_type: core.core_type,
        }
    }

    pub fn region(&self, at: u64, n: usize) -> Option<&Region> {
        self.regions.iter().find(|r| within(r.range.clone(), at, n))
    }
    pub fn readable(&self, at: u64, n: usize) -> bool {
        self.region(at, n).is_some()
    }
    pub fn writable(&self, at: u64, n: usize) -> bool {
        self.region(at, n).is_some_and(|r| r.ram && r.writable)
    }
    pub fn sampleable(&self, g: &Global) -> bool {
        matches!(g.width, 1 | 2 | 4 | 8) && self.region(g.address, g.width).is_some_and(|r| r.ram)
    }
    pub fn default_region(&self) -> Option<&Region> {
        self.regions
            .iter()
            .find(|r| r.writable && !r.name.to_ascii_uppercase().starts_with("ITCM"))
            .or_else(|| self.regions.iter().find(|r| r.ram))
            .or_else(|| self.regions.first())
    }
    pub(super) fn executable(&self, at: u64, n: usize) -> bool {
        self.region(at, n).is_some_and(|r| r.executable)
    }
    pub(super) fn window(&self, at: u64) -> Option<usize> {
        self.region(at, 2)
            .filter(|r| r.executable)
            .map(|r| (r.range.end - at).min(256) as usize)
    }
    pub(super) fn check_dcache(&self, at: u64, n: usize) -> bool {
        matches!(self.core_type, CoreType::Armv7em | CoreType::Armv8m)
            && !self.region(at, n).is_some_and(|r| r.tcm)
    }
    // Only this model has a bundled GPIO register table. All models support SVD.
    pub fn builtin_gpio(&self) -> bool {
        self.chip == "STM32H743VI"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug::catalog;

    #[test]
    fn maps_are_per_chip_and_do_not_expose_mmio() {
        let f = TargetMap::for_target(&catalog::resolve("STM32F407VG").unwrap());
        let h = TargetMap::for_target(&catalog::resolve("STM32H743VI").unwrap());
        let n = TargetMap::for_target(&catalog::resolve("nRF51822_xxAC").unwrap());
        assert!(n.readable(0, 4) && !n.writable(0, 4));
        assert!(n.writable(0x20000000, 4) && !n.check_dcache(0x20000000, 4));
        assert!(!n.readable(0x08000000, 4));
        assert!(f.readable(0x08000000, 4) && !f.writable(0x08000000, 4));
        assert!(h.writable(0x24000000, 4) && !f.readable(0x24000000, 4));
        assert!(h.check_dcache(0x24000000, 4) && !h.check_dcache(0x20000000, 4));
        for map in [&n, &f, &h] {
            assert!(!map.readable(0x40000000, 4));
            assert!(!map.readable(0xe000ed00, 4));
            assert!(!map.readable(u64::MAX, 4));
            let ram = map.default_region().unwrap();
            assert!(map.writable(ram.range.start, 1));
            assert!(!map.writable(ram.range.end - 1, 2));
        }
    }
    #[test]
    fn read_only_and_inaccessible_banks_are_respected() {
        let mut target = catalog::resolve("STM32F407VG").unwrap();
        let ram = target
            .memory_map
            .iter_mut()
            .find_map(|r| match r {
                MemoryRegion::Ram(r) => Some(r),
                _ => None,
            })
            .unwrap();
        ram.range = 0x1000..0x1800;
        ram.access.get_or_insert_default().write = false;
        let map = TargetMap::for_target(&target);
        assert!(map.readable(0x1000, 4) && !map.writable(0x1000, 4));
        let ram = target
            .memory_map
            .iter_mut()
            .find_map(|r| match r {
                MemoryRegion::Ram(r) => Some(r),
                _ => None,
            })
            .unwrap();
        ram.access.get_or_insert_default().read = false;
        assert!(!TargetMap::for_target(&target).readable(0x1000, 4));
    }
}
