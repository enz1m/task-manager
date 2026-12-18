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
