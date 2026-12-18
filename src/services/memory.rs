use super::{ResourceData, format_bytes};

/// A consistent byte-capacity reading. Available is MemAvailable for RAM and
/// SwapFree for swap; zero capacity is valid only for a disabled swap pair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MemoryUsage {
    total_bytes: u64,
    available_bytes: u64,
    used_bytes: u64,
    used_percent: i32,
}

impl MemoryUsage {
    fn from_bytes(total_bytes: u64, available_bytes: u64) -> Option<Self> {
        let used_bytes = total_bytes.checked_sub(available_bytes)?;
        let used_percent = if total_bytes == 0 {
            0
        } else {
            let percent = u128::from(used_bytes)
                .checked_mul(100)?
                .checked_add(u128::from(total_bytes) / 2)?
                .checked_div(u128::from(total_bytes))?;
            i32::try_from(percent).ok()?
        };
        Some(Self {
            total_bytes,
            available_bytes,
            used_bytes,
            used_percent,
        })
    }

    pub(crate) fn total_bytes(self) -> u64 {
        self.total_bytes
    }

    pub(crate) fn available_bytes(self) -> u64 {
        self.available_bytes
    }

    pub(crate) fn used_bytes(self) -> u64 {
        self.used_bytes
    }

    pub(crate) fn used_percent(self) -> i32 {
        self.used_percent
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GraphicsSource {
    Active,
    Clients,
    Gtt,
    ClientsAndGtt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GraphicsPoint {
    pub(crate) basis_points: u16,
    pub(crate) source: GraphicsSource,
}

/// Independent RAM and optional swap measurements from one meminfo read.
/// Missing or invalid fields invalidate their pair, not the other pair. RAM
/// requires positive total capacity; an explicit zero/zero swap pair is valid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MemoryReading {
    ram: Option<MemoryUsage>,
    swap: Option<MemoryUsage>,
    tmpfs_allocated: Option<u64>,
    integrated: bool,
    active: Option<u64>,
    reclaimable: Option<u64>,
    graphics: Option<(GraphicsSource, u64)>,
}

impl MemoryReading {
    pub(crate) fn from_meminfo(text: Option<&str>) -> Self {
        let Some(text) = text else {
            return Self::default();
        };
        Self {
            ram: capacity(text, "MemTotal", "MemAvailable").filter(|usage| usage.total_bytes > 0),
            swap: capacity(text, "SwapTotal", "SwapFree"),
            active: field_bytes(text, "GPUActive"),
            reclaimable: field_bytes(text, "GPUReclaim"),
            ..Self::default()
        }
    }

    pub(super) fn with_tmpfs(mut self, allocated: Option<u64>) -> Self {
        self.tmpfs_allocated = allocated;
        self
    }

    pub(super) fn has_active_counter(self) -> bool {
        self.active.is_some()
    }

    pub(super) fn with_graphics(mut self, gpu: &super::GpuReading) -> Self {
        self.integrated = gpu.integrated;
        if !gpu.integrated_only {
            self.reclaimable = None;
        }
        // Global counters include discrete adapters' system allocations on hybrid machines.
        self.graphics = self
            .active
            .filter(|_| gpu.integrated_only)
            .map(|bytes| (GraphicsSource::Active, bytes))
            .or(gpu.graphics_ram)
            .filter(|&(_, bytes)| bytes > 0 && self.ram.is_some_and(|ram| bytes <= ram.used_bytes));
        self
    }

    pub(crate) fn graphics_point(self) -> Option<GraphicsPoint> {
        let total = u128::from(self.ram?.total_bytes);
        let (source, bytes) = self.graphics?;
        Some(GraphicsPoint {
            source,
            basis_points: ((u128::from(bytes) * 10000 + total / 2) / total) as u16,
        })
    }

    fn breakdown(self) -> Vec<(String, String)> {
        let mut rows = Vec::new();
        if let Some((source, bytes)) = self.graphics {
            let size = format_bytes(bytes);
            let value = if source == GraphicsSource::Active {
                size
            } else {
                crate::i18n::message("tm-about-size", &[("size", crate::i18n::argument(&size))])
            };
            rows.push(("Graphics".into(), value));
        }
        if let Some(bytes) = self.tmpfs_allocated {
            let size = format_bytes(bytes);
            let no_swap = self.swap.is_some_and(|swap| swap.used_bytes == 0);
            let value = if no_swap {
                size
            } else {
                crate::i18n::message(
                    "tm-tmpfs-ram-or-swap",
                    &[("size", crate::i18n::argument(&size))],
                )
            };
            let label = match (self.integrated, no_swap) {
                (false, _) => "RAM-backed /tmp",
                (true, true) => "Temporary files (in memory)",
                (true, false) => "Temporary files",
            };
            rows.push((label.into(), value));
        }
        rows
    }

    pub(crate) fn ram(self) -> Option<MemoryUsage> {
        self.ram
    }

    pub(crate) fn summary(self) -> String {
        self.ram.map_or_else(
            || "Memory unavailable".to_owned(),
            |usage| {
                format!(
                    "{} / {}",
                    format_bytes(usage.used_bytes),
                    format_bytes(usage.total_bytes)
                )
            },
        )
    }

    pub(crate) fn resource(self) -> ResourceData {
        let ram_value = |value: fn(MemoryUsage) -> u64| {
            self.ram.map_or_else(
                || "Unavailable".to_owned(),
                |usage| format_bytes(value(usage)),
            )
        };
        let swap_value = |value: fn(MemoryUsage) -> u64| {
            self.swap.map_or_else(
                || "Unavailable".to_owned(),
                |usage| format_bytes(value(usage)),
            )
        };
        let extra_stats = self.breakdown();
        let extra_heading = (self.integrated && !extra_stats.is_empty()).then_some(
            if self
                .graphics
                .is_some_and(|(source, _)| source != GraphicsSource::Active)
                || (self.tmpfs_allocated.is_some()
                    && self.swap.is_none_or(|swap| swap.used_bytes != 0))
            {
                "Memory details"
            } else {
                "Included in Used"
            },
        );
        ResourceData {
            id: "memory".to_owned(),
            name: "Memory".to_owned(),
            subtitle: self.summary(),
            value: self.ram.map_or_else(
                || "Unavailable".to_owned(),
                |usage| format!("{}%", usage.used_percent),
            ),
            detail: "System RAM".to_owned(),
            percent: self.ram.map_or(0, MemoryUsage::used_percent),
            color: (82, 143, 219),
            stat1_label: "Used".to_owned(),
            stat1_value: ram_value(MemoryUsage::used_bytes),
            stat2_label: "Available".to_owned(),
            stat2_value: ram_value(MemoryUsage::available_bytes),
            stat3_label: "Total".to_owned(),
            stat3_value: ram_value(MemoryUsage::total_bytes),
            stat4_label: "Swap Used".to_owned(),
            stat4_value: self.swap.map_or_else(
                || "Unavailable".to_owned(),
                |usage| {
                    format!(
                        "{} ({}%)",
                        format_bytes(usage.used_bytes),
                        usage.used_percent
                    )
                },
            ),
            stat5_label: "Swap Free".to_owned(),
            stat5_value: swap_value(MemoryUsage::available_bytes),
            stat6_label: "Swap Total".to_owned(),
            stat6_value: swap_value(MemoryUsage::total_bytes),
            reclaimable_graphics: self
                .reclaimable
                .filter(|&n| n > 0 && self.integrated)
                .map(format_bytes),
            extra_stats,
            extra_heading,
            ..ResourceData::default()
        }
    }
}

fn capacity(text: &str, total: &str, available: &str) -> Option<MemoryUsage> {
    MemoryUsage::from_bytes(field_bytes(text, total)?, field_bytes(text, available)?)
}

fn field_bytes(text: &str, key: &str) -> Option<u64> {
    let mut matching = text
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.trim() == key);
    let (_, value) = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    // Linux meminfo's kB unit is 1024 bytes, not a decimal kilobyte.
    parse_kib(value)?.checked_mul(1024)
}

pub(super) fn parse_kib(value: &str) -> Option<u64> {
    let mut parts = value.split_whitespace();
    let digits = parts.next()?;
    if !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let kib = digits.parse::<u64>().ok()?;
    if parts.next() != Some("kB") || parts.next().is_some() {
        return None;
    }
    Some(kib)
}

pub(crate) fn tmpfs_allocated(integrated: bool) -> Option<u64> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    allocated_mounts(&mounts, integrated, allocated)
}

fn allocated_mounts(
    mounts: &str,
    integrated: bool,
    mut read: impl FnMut(&str, &str) -> Option<u64>,
) -> Option<u64> {
    let mut seen = std::collections::BTreeSet::new();
    let mut total = 0u64;
    for line in mounts.lines() {
        let Some((device, path)) = temporary_mount(line) else {
            continue;
        };
        if (integrated || path == "/tmp")
            && !seen.contains(device)
            && let Some(bytes) = read(path, line)
        {
            seen.insert(device);
            total = total.checked_add(bytes)?;
        }
    }
    (!seen.is_empty()).then_some(total)
}

fn temporary_mount(line: &str) -> Option<(&str, &str)> {
    let (mount, filesystem) = line.split_once(" - ")?;
    let mut fields = mount.split_ascii_whitespace();
    let device = fields.nth(2)?;
    let root = fields.next()?;
    let path = fields.next()?;
    let user_runtime = path
        .strip_prefix("/run/user/")
        .is_some_and(|uid| !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()));
    (root == "/"
        && (matches!(path, "/tmp" | "/dev/shm" | "/run/user") || user_runtime)
        && filesystem.split_ascii_whitespace().next() == Some("tmpfs"))
    .then_some((device, path))
}

fn allocated(path: &str, line: &str) -> Option<u64> {
    use rustix::fs::{Mode, OFlags, fstatvfs, open};
    use std::os::fd::AsRawFd;

    let fd = open(
        path,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let descriptor =
        std::fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd())).ok()?;
    let mount_id = descriptor
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))?
        .trim();
    if line.split_ascii_whitespace().next()? != mount_id {
        return None;
    }
    let size = fstatvfs(&fd).ok()?;
    // An unbounded tmpfs reports zero capacity.
    (size.f_blocks > 0).then_some(())?;
    (size.f_blocks.checked_sub(size.f_bfree)?).checked_mul(size.f_frsize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_dedicated_temporary_filesystems_qualify() {
        for path in ["/tmp", "/dev/shm", "/run/user/1000"] {
            let line = format!("3 1 0:42 / {path} rw - tmpfs tmpfs rw");
            assert_eq!(temporary_mount(&line), Some(("0:42", path)));
        }
        for line in [
            "3 1 0:42 / /tmp rw - ext4 /dev/root rw",
            "3 1 0:42 / /run rw - tmpfs tmpfs rw",
            "3 1 0:42 /subdir /tmp rw - tmpfs tmpfs rw",
            "3 1 0:42 / /run/user/1000/doc rw - tmpfs tmpfs rw",
        ] {
            assert_eq!(temporary_mount(line), None);
        }
    }

    #[test]
    fn mount_scope_and_aliases_follow_the_adapter_inventory() {
        let mounts = "3 1 0:42 / /dev/shm rw - tmpfs tmpfs rw\n4 1 0:42 / /run/user/1000 rw - tmpfs tmpfs rw";
        assert_eq!(allocated_mounts(mounts, false, |_, _| Some(42)), None);
        assert_eq!(allocated_mounts(mounts, true, |_, _| Some(42)), Some(42));
        let mounts = format!("{mounts}\n5 1 0:43 / /tmp rw - tmpfs tmpfs rw");
        assert_eq!(allocated_mounts(&mounts, false, |_, _| Some(42)), Some(42));
        assert_eq!(allocated_mounts(&mounts, true, |_, _| Some(42)), Some(84));
    }

    #[test]
    fn discrete_memory_retains_only_the_original_tmp_stat() {
        let reading = MemoryReading::from_meminfo(Some("MemTotal: 10000 kB\nMemAvailable: 6000 kB\nGPUActive: 800 kB\nGPUReclaim: 700 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB"))
            .with_graphics(&super::super::GpuReading::default());
        assert_eq!(reading.graphics_point(), None);
        assert!(reading.resource().extra_stats.is_empty());
        assert_eq!(
            reading.with_tmpfs(Some(1024)).resource().extra_stats,
            [("RAM-backed /tmp".into(), format_bytes(1024))]
        );
    }

    #[test]
    fn swap_prevents_claiming_all_temporary_files_are_resident() {
        let mut memory = MemoryReading::from_meminfo(Some("SwapTotal: 100 kB\nSwapFree: 10 kB"))
            .with_tmpfs(Some(1024));
        memory.integrated = true;
        assert_eq!(memory.resource().extra_heading, Some("Memory details"));
        let stats = memory.breakdown();
        assert_eq!(stats[0].0, "Temporary files");
        assert_ne!(stats[0].1, format_bytes(1024));
    }
}
