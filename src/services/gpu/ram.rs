use super::{Adapter, decimal, pci_id};
use std::collections::BTreeMap;
use std::fs;

pub(super) const INTEL_SLOT: &str = "0000:00:02.0";

pub(super) fn integrated_intel(card: &Adapter) -> bool {
    let path = &card.key.device;
    path.ends_with(INTEL_SLOT)
        && fs::read_link(path.join("driver"))
            .is_ok_and(|driver| driver.ends_with("xe") || driver.ends_with("i915"))
}

pub(super) fn integrated_amd(card: &Adapter) -> bool {
    amd_apu_id(card).is_some()
}

fn amd_apu_id(card: &Adapter) -> Option<u16> {
    let path = &card.key.device;
    if !fs::read_link(path.join("driver")).ok()?.ends_with("amdgpu") {
        return None;
    }
    // Discrete cards also expose GTT. Accept only known APU device IDs.
    let id = pci_id(&fs::read_to_string(path.join("device")).ok()?)?;
    matches!(
        id,
        0x1114
            | 0x13c0
            | 0x1435
            | 0x1506
            | 0x150e
            | 0x1586
            | 0x15bf
            | 0x15c8
            | 0x15d8
            | 0x15dd
            | 0x1636
            | 0x1638
            | 0x163f
            | 0x164c
            | 0x164d
            | 0x164e
            | 0x1681
            | 0x1900
            | 0x1901
    )
    .then_some(id)
}

#[derive(Default)]
pub(super) struct IntelRam {
    clients: BTreeMap<u64, [Region; 2]>,
}

#[derive(Clone, Copy, Default)]
struct Region {
    resident: Option<u64>,
    shared: Option<u64>,
}

impl IntelRam {
    pub(super) fn observe(&mut self, text: &str) {
        let mut id = None;
        let mut integrated = false;
        let mut intel = false;
        let mut regions = [Region::default(); 2];
        for (field, value) in text.lines().filter_map(|line| line.split_once(':')) {
            match field {
                "drm-driver" => intel = matches!(value.trim(), "xe" | "i915"),
                "drm-pdev" => integrated = value.trim() == INTEL_SLOT,
                "drm-client-id" => id = decimal(value),
                "drm-resident-system" => regions[0].resident = bytes(value),
                "drm-shared-system" => regions[0].shared = bytes(value),
                "drm-resident-gtt" => regions[1].resident = bytes(value),
                "drm-shared-gtt" => regions[1].shared = bytes(value),
                _ => {}
            }
        }
        if integrated
            && intel
            && let Some(id) = id
        {
            self.clients.entry(id).or_insert(regions);
        }
    }

    pub(super) fn estimate(&self) -> Option<u64> {
        let mut total = 0u64;
        for index in 0..2 {
            let mut largest_shared = 0;
            for regions in self.clients.values() {
                let Region {
                    resident: Some(resident),
                    shared: Some(shared),
                } = regions[index]
                else {
                    continue;
                };
                // fdinfo lacks buffer identities. Count private bytes across clients
                // plus the largest shared contribution in each region.
                total = total.checked_add(resident.saturating_sub(shared))?;
                largest_shared = largest_shared.max(resident.min(shared));
            }
            total = total.checked_add(largest_shared)?;
        }
        (total > 0).then_some(total)
    }
}

fn bytes(value: &str) -> Option<u64> {
    let mut parts = value.split_whitespace();
    let amount = decimal(parts.next()?)?;
    let scale = match parts.next() {
        None | Some("B") => 1,
        Some("KiB") => 1024,
        Some("MiB") => 1024 * 1024,
        Some("GiB") => 1024 * 1024 * 1024,
        _ => return None,
    };
    parts.next().is_none().then_some(())?;
    amount.checked_mul(scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_clients_and_shared_buffers_count_once() {
        let mut ram = IntelRam::default();
        for (id, resident, shared) in [(1, 10, 4), (1, 10, 4), (2, 8, 6)] {
            ram.observe(&format!("drm-driver: xe\ndrm-pdev: {INTEL_SLOT}\ndrm-client-id: {id}\ndrm-resident-gtt: {resident} MiB\ndrm-shared-gtt: {shared} MiB"));
        }
        assert_eq!(ram.estimate(), Some(14 * 1024 * 1024));
    }

    #[test]
    fn discrete_or_unbacked_allocations_are_excluded() {
        let mut ram = IntelRam::default();
        ram.observe("drm-driver: xe\ndrm-pdev: 0000:03:00.0\ndrm-client-id: 1\ndrm-resident-gtt: 1 MiB\ndrm-shared-gtt: 0");
        ram.observe(&format!("drm-driver: i915\ndrm-pdev: {INTEL_SLOT}\ndrm-client-id: 2\ndrm-total-system: 2 MiB\ndrm-shared-system: 0"));
        assert_eq!(ram.estimate(), None);
    }
}

#[cfg(test)]
mod inventory_tests {
    use super::super::GpuCollector;
    use super::*;
    use crate::services::{GraphicsSource, MemoryReading};
    use enzui_test_support::test_scratch::ScratchDir;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    fn card(root: &Path, name: &str, slot: &str, driver: &str, id: &str) -> std::io::Result<()> {
        let device = root.join(name).join(slot);
        fs::create_dir_all(&device)?;
        symlink(slot, root.join(name).join("device"))?;
        symlink(driver, device.join("driver"))?;
        fs::write(device.join("device"), id)?;
        fs::write(device.join("mem_info_gtt_used"), "524288")
    }

    fn reading(fields: &str) -> MemoryReading {
        MemoryReading::from_meminfo(Some(&format!(
            "MemTotal: 10000 kB\nMemAvailable: 6000 kB\n{fields}"
        )))
    }

    #[test]
    fn active_and_reclaimable_are_independent_and_i915_skips_discovery() -> std::io::Result<()> {
        let scratch = ScratchDir::new_restricted("integrated");
        let root = scratch.join("drm");
        card(&root, "card0", INTEL_SLOT, "i915", "0x1234")?;
        let mut collector = GpuCollector::default();
        for fields in ["GPUActive: 800 kB", "GPUActive: 800 kB\nGPUReclaim: 700 kB"] {
            let memory = reading(fields);
            let mut scanned = false;
            let gpu = collector.collect_with(&root, memory.has_active_counter(), |_, _, _, _| {
                scanned = true;
                (None, None)
            });
            assert!(!scanned);
            let result = memory.with_graphics(&gpu);
            assert_eq!(result.graphics_point().map(|p| p.basis_points), Some(800));
            let resource = result.resource();
            assert_eq!(resource.extra_heading, Some("Included in Used"));
            assert_eq!(resource.extra_stats.len(), 1);
            assert_eq!(
                resource.reclaimable_graphics.is_some(),
                fields.contains("GPUReclaim")
            );
        }
        let gpu = collector.collect_with(&root, false, |_, _, _, _| (None, None));
        let result = reading("GPUReclaim: 700 kB").with_graphics(&gpu);
        assert_eq!(result.graphics_point(), None);
        assert!(result.resource().extra_stats.is_empty());
        assert!(result.resource().reclaimable_graphics.is_some());
        assert_eq!(result.resource().extra_heading, None);
        Ok(())
    }

    #[test]
    fn hybrid_ignores_global_and_discrete_counters_and_clears_failed_samples() -> std::io::Result<()>
    {
        let scratch = ScratchDir::new_restricted("hybrid");
        let root = scratch.join("drm");
        card(&root, "card0", "0000:03:00.0", "amdgpu", "0x73bf")?;
        let mut collector = GpuCollector::default();
        let memory = reading("GPUActive: 800 kB\nGPUReclaim: 700 kB");
        let gpu = collector.collect_with(&root, true, |_, _, _, _| (None, None));
        assert!(!gpu.integrated);
        assert!(memory.with_graphics(&gpu).resource().extra_stats.is_empty());
        card(&root, "card1", INTEL_SLOT, "i915", "0x1234")?;
        let gpu = collector.collect_with(&root, true, |_, slot, ram, cycles| {
            assert_eq!(slot, INTEL_SLOT);
            assert!(ram && !cycles);
            (None, Some(300 * 1024))
        });
        let result = memory.with_graphics(&gpu);
        assert_eq!(
            result.graphics_point().map(|p| (p.source, p.basis_points)),
            Some((GraphicsSource::Clients, 300))
        );
        assert_eq!(result.resource().extra_stats.len(), 1);
        assert_eq!(result.resource().extra_heading, Some("Memory details"));
        let failed = collector.collect_with(&root, true, |_, _, _, _| (None, None));
        let result = memory.with_graphics(&failed);
        assert_eq!(result.graphics_point(), None);
        assert!(result.resource().extra_stats.is_empty());
        Ok(())
    }

    #[test]
    fn malformed_or_incomplete_counters_do_not_create_readings() {
        for value in ["1 KB", "10 KiB extra", "18446744073709551615 MiB", "-1 B"] {
            assert_eq!(bytes(value), None);
        }
        for fields in [
            "GPUActive: 1 MB",
            "GPUActive: 18446744073709551615 kB",
            "GPUActive: 1 kB\nGPUActive: 2 kB",
        ] {
            assert!(!reading(fields).has_active_counter());
        }
        let mut ram = IntelRam::default();
        ram.observe("drm-driver: i915\ndrm-pdev: 0000:03:00.0\ndrm-client-id: 7\ndrm-resident-system: 5 MiB\ndrm-shared-system: 0");
        ram.observe(&format!(
            "drm-driver: i915\ndrm-pdev: {INTEL_SLOT}\ndrm-client-id: 8\ndrm-resident-system: 7 MiB"
        ));
        ram.observe(&format!("drm-driver: i915\ndrm-pdev: {INTEL_SLOT}\ndrm-client-id: 7\ndrm-resident-system: 2 MiB\ndrm-shared-system: 0"));
        assert_eq!(ram.estimate(), Some(2 * 1024 * 1024));
    }
}
