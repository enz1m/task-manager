use super::{FrequencyProxy, GpuBusy, decimal, read_frequency};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const ENGINES: [&str; 5] = ["rcs", "bcs", "vcs", "vecs", "ccs"];
type Client = [Engine; ENGINES.len()];

#[derive(Clone, Copy, Default)]
struct Engine {
    busy: Option<u64>,
    total: Option<u64>,
    capacity: Option<u64>,
}

#[derive(Default)]
pub(crate) struct XeCollector {
    pci_slot: String,
    clients: BTreeMap<u64, Client>,
}

impl XeCollector {
    pub(crate) fn collect(
        &mut self,
        proc_root: &Path,
        pci_slot: &str,
    ) -> (Option<GpuBusy>, Option<u64>) {
        if self.pci_slot != pci_slot {
            self.clients.clear();
            pci_slot.clone_into(&mut self.pci_slot);
        }
        let mut ram = super::ram::IntelRam::default();
        let mut clients = BTreeMap::new();
        if let Ok(processes) = fs::read_dir(proc_root) {
            for process in processes.flatten() {
                if process.file_name().to_str().and_then(decimal).is_none() {
                    continue;
                }
                let Ok(descriptors) = fs::read_dir(process.path().join("fdinfo")) else {
                    continue;
                };
                for descriptor in descriptors.flatten() {
                    let Ok(text) = fs::read_to_string(descriptor.path()) else {
                        continue;
                    };
                    if !text.contains("drm-driver:") {
                        continue;
                    }
                    ram.observe(&text);
                    if let Some((id, counters)) = parse_client(&text, pci_slot) {
                        // A shared DRM file can appear under multiple FDs and PIDs.
                        clients.entry(id).or_insert(counters);
                    }
                }
            }
        }

        let mut utilization = [None; ENGINES.len()];
        for (id, current) in &mut clients {
            if let Some(previous) = self.clients.get(id) {
                for (index, (current, previous)) in current.iter_mut().zip(previous).enumerate() {
                    if let Some(fraction) = current.fraction_since(*previous) {
                        let sum = utilization[index].get_or_insert(0.0);
                        *sum += fraction;
                    }
                }
            }
        }
        self.clients = clients;
        // Report the busiest engine class across the readable clients. Independent
        // engine classes can run concurrently, so their percentages cannot be added.
        let busy = utilization
            .into_iter()
            .flatten()
            .reduce(f64::max)
            .map(|fraction| GpuBusy((fraction.min(1.0) * 100.0).round() as u8));
        (busy, ram.estimate())
    }
}

impl Engine {
    fn fraction_since(&mut self, previous: Self) -> Option<f64> {
        let total = self.total?.checked_sub(previous.total?)?;
        let capacity = self.capacity.unwrap_or(1);
        if total == 0 || capacity == 0 || capacity != previous.capacity.unwrap_or(1) {
            return None;
        }
        let busy = self.busy?;
        let previous_busy = previous.busy?;
        if busy < previous_busy {
            // DRM may temporarily report fewer accumulated cycles. Keep the
            // paired baseline until the counter catches up.
            *self = previous;
            return None;
        }
        Some((busy - previous_busy) as f64 / (total as f64 * capacity as f64))
    }
}

pub(super) fn frequency(device: &Path) -> Option<FrequencyProxy> {
    // The primary GT exposes the render clock. A measured zero is valid at idle.
    let path = device.join("tile0/gt0/freq0");
    let current = read_frequency(&path, "act_freq", "cur_freq")?;
    let maximum = read_frequency(&path, "max_freq", "rp0_freq")?;
    FrequencyProxy::parse(&current, &maximum)
}

fn parse_client(text: &str, pci_slot: &str) -> Option<(u64, Client)> {
    let mut driver = None;
    let mut device = None;
    let mut id = None;
    let mut counters = Client::default();
    for (field, value) in text.lines().filter_map(|line| line.split_once(':')) {
        let value = value.trim();
        match field {
            "drm-driver" => {
                if value != "xe" {
                    return None;
                }
                driver = Some(value);
            }
            "drm-pdev" => {
                if value != pci_slot {
                    return None;
                }
                device = Some(value);
            }
            "drm-client-id" => id = decimal(value),
            _ => {
                let Some((prefix, engine)) = field.rsplit_once('-') else {
                    continue;
                };
                let Some(index) = ENGINES.iter().position(|name| *name == engine) else {
                    continue;
                };
                match prefix {
                    "drm-cycles" => counters[index].busy = decimal(value),
                    "drm-total-cycles" => counters[index].total = decimal(value),
                    "drm-engine-capacity" => {
                        counters[index].capacity = Some(decimal(value).unwrap_or(0));
                    }
                    _ => {}
                }
            }
        }
    }
    driver?;
    device?;
    Some((id?, counters))
}
