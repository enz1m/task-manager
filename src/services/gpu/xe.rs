use super::{FrequencyProxy, GpuBusy, decimal, read_frequency};
use crate::services::ProcessData;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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
    processes: HashMap<u32, u64>,
    pci_slot: String,
    clients: BTreeMap<u64, Client>,
    descriptors: BTreeMap<(String, u64), PathBuf>,
    discovered: Option<Instant>,
    memory: bool,
    cycles: bool,
    ram: super::ram::IntelRam,
}

impl XeCollector {
    pub(crate) fn new_processes(&mut self, rows: &[ProcessData]) -> Option<Vec<u32>> {
        let mut current = HashMap::with_capacity(rows.len());
        let mut new = Vec::new();
        for row in rows {
            let Ok(pid) = row.pid.parse::<u32>() else {
                continue;
            };
            if self.processes.get(&pid) != Some(&row.start_time_ticks) {
                new.push(pid);
            }
            current.insert(pid, row.start_time_ticks);
        }
        self.processes = current;
        // A launch burst must fit the host worker's bounded packet. None requests a full scan.
        (new.len() <= 64).then_some(new)
    }

    pub(crate) fn collect(
        &mut self,
        proc_root: &Path,
        pci_slot: &str,
        memory: bool,
        cycles: bool,
        new_pids: Option<&[u32]>,
    ) -> (Option<GpuBusy>, Option<u64>) {
        self.collect_at(
            proc_root,
            pci_slot,
            memory,
            cycles,
            new_pids,
            Instant::now(),
        )
    }

    fn collect_at(
        &mut self,
        proc_root: &Path,
        pci_slot: &str,
        memory: bool,
        cycles: bool,
        new_pids: Option<&[u32]>,
        now: Instant,
    ) -> (Option<GpuBusy>, Option<u64>) {
        if self.pci_slot != pci_slot || self.memory != memory || self.cycles != cycles {
            self.clients.clear();
            self.discovered = None;
            self.memory = memory;
            self.cycles = cycles;
            pci_slot.clone_into(&mut self.pci_slot);
        }
        let discover = new_pids.is_none()
            || self
                .discovered
                .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(5));
        if !discover && !cycles {
            return (None, self.ram.estimate());
        }
        let mut clients = BTreeMap::new();
        let mut ram = super::ram::IntelRam::default();
        let mut descriptors = BTreeMap::new();
        let mut observe = |path: PathBuf, expected: Option<&(String, u64)>| {
            let Ok(text) = fs::read_to_string(&path) else {
                return;
            };
            let Some(key) = client_key(&text) else { return };
            if expected.is_some_and(|id| id != &key) || descriptors.contains_key(&key) {
                return;
            }
            let for_ram = memory && key.0 == super::ram::INTEL_SLOT;
            let for_cycles = cycles && key.0 == pci_slot;
            if !for_ram && !for_cycles {
                return;
            }
            if for_ram {
                ram.observe(&text);
            }
            if for_cycles && let Some((id, counters)) = parse_client(&text, pci_slot) {
                clients.insert(id, counters);
            }
            descriptors.insert(key, path);
        };
        if discover {
            self.discovered = Some(now);
            discover_drm(proc_root, |path| observe(path, None));
        } else {
            // Xe utilization needs deltas between ticks, even when RAM comes from meminfo.
            for (key, path) in &self.descriptors {
                observe(path.clone(), Some(key));
            }
            for pid in new_pids.unwrap_or_default() {
                discover_process(&proc_root.join(pid.to_string()), |path| observe(path, None));
            }
        }
        self.descriptors = descriptors;
        self.ram = ram;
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
        (busy, self.ram.estimate())
    }
}

fn discover_drm(root: &Path, mut visit: impl FnMut(PathBuf)) {
    let Ok(processes) = fs::read_dir(root) else {
        return;
    };
    for process in processes.flatten() {
        if process.file_name().to_str().and_then(decimal).is_none() {
            continue;
        }
        discover_process(&process.path(), &mut visit);
    }
}

fn discover_process(process: &Path, mut visit: impl FnMut(PathBuf)) {
    let Ok(fds) = fs::read_dir(process.join("fd")) else {
        return;
    };
    for fd in fds.flatten() {
        if fs::read_link(fd.path()).is_ok_and(|target| target.starts_with("/dev/dri")) {
            visit(process.join("fdinfo").join(fd.file_name()));
        }
    }
}

fn client_key(text: &str) -> Option<(String, u64)> {
    let field = |key| {
        text.lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
    };
    matches!(field("drm-driver:")?, "i915" | "xe").then_some(())?;
    Some((
        field("drm-pdev:")?.to_owned(),
        decimal(field("drm-client-id:")?)?,
    ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use enzui_test_support::test_scratch::ScratchDir;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn discovery_filters_non_drm_files_and_expires_denied_clients() -> std::io::Result<()> {
        let scratch = ScratchDir::new_restricted("drm-clients");
        let root = scratch.join("proc");
        let pid = root.join("42");
        fs::create_dir_all(pid.join("fd"))?;
        fs::create_dir_all(pid.join("fdinfo"))?;
        let slot = super::super::ram::INTEL_SLOT;
        for (fd, target, id) in [
            (1, "/dev/dri/renderD128", 5),
            (2, "/dev/null", 6),
            (3, "/dev/dri/card0", 5),
        ] {
            symlink(target, pid.join(format!("fd/{fd}")))?;
            fs::write(
                pid.join(format!("fdinfo/{fd}")),
                format!(
                    "drm-driver: i915\ndrm-pdev: {slot}\ndrm-client-id: {id}\ndrm-resident-system: 128 KiB\ndrm-shared-system: 0"
                ),
            )?;
        }
        let mut collector = XeCollector::default();
        let now = Instant::now();
        assert_eq!(
            collector
                .collect_at(&root, slot, true, false, Some(&[]), now)
                .1,
            Some(128 * 1024)
        );
        assert_eq!(collector.descriptors.len(), 1);
        for fd in [1, 3] {
            let path = pid.join(format!("fdinfo/{fd}"));
            fs::set_permissions(&path, fs::Permissions::from_mode(0o000))?;
            if rustix::process::geteuid().is_root() {
                fs::remove_file(path)?;
            } else {
                assert!(
                    matches!(fs::read(path), Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied)
                );
            }
        }
        assert_eq!(
            collector
                .collect_at(
                    &root,
                    slot,
                    true,
                    false,
                    Some(&[]),
                    now + Duration::from_secs(4)
                )
                .1,
            Some(128 * 1024)
        );
        assert_eq!(
            collector
                .collect_at(
                    &root,
                    slot,
                    true,
                    false,
                    Some(&[]),
                    now + Duration::from_secs(5)
                )
                .1,
            None
        );
        assert!(collector.descriptors.is_empty());
        Ok(())
    }

    #[test]
    fn short_lived_xe_client_contributes_between_full_scans() -> std::io::Result<()> {
        let scratch = ScratchDir::new_restricted("xe-discovery");
        let root = scratch.join("proc");
        let slot = "0000:03:00.0";
        let write = |pid: u32, busy, total| -> std::io::Result<()> {
            let dir = root.join(pid.to_string());
            fs::create_dir_all(dir.join("fd"))?;
            fs::create_dir_all(dir.join("fdinfo"))?;
            if !dir.join("fd/4").is_symlink() {
                symlink("/dev/dri/renderD129", dir.join("fd/4"))?;
            }
            fs::write(
                dir.join("fdinfo/4"),
                format!(
                    "drm-driver: xe\ndrm-pdev: {slot}\ndrm-client-id: {pid}\ndrm-cycles-rcs: {busy}\ndrm-total-cycles-rcs: {total}"
                ),
            )
        };
        let row = |pid: &str, start| ProcessData {
            pid: pid.to_owned(),
            start_time_ticks: start,
            ..Default::default()
        };
        let mut collector = XeCollector::default();
        let now = Instant::now();
        let mut sample = |second, rows: &[ProcessData]| -> std::io::Result<Option<i32>> {
            write(11, 0, second * 100)?;
            let new = collector.new_processes(rows);
            Ok(collector
                .collect_at(
                    &root,
                    slot,
                    false,
                    true,
                    new.as_deref(),
                    now + Duration::from_secs(second),
                )
                .0
                .map(GpuBusy::percent))
        };
        assert_eq!(sample(0, &[row("11", 1)])?, None);
        write(22, 0, 100)?;
        assert_eq!(sample(1, &[row("11", 1), row("22", 2)])?, Some(0));
        write(22, 75, 200)?;
        assert_eq!(sample(2, &[row("11", 1), row("22", 2)])?, Some(75));
        fs::remove_file(root.join("22/fdinfo/4"))?;
        assert_eq!(sample(3, &[row("11", 1)])?, Some(0));
        assert_eq!(collector.discovered, Some(now));
        assert_eq!(collector.new_processes(&[row("11", 5)]), Some(vec![11]));
        Ok(())
    }
}
