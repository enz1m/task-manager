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

/// Independent RAM and optional swap measurements from one meminfo read.
/// Missing or invalid fields invalidate their pair, not the other pair. RAM
/// requires positive total capacity; an explicit zero/zero swap pair is valid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MemoryReading {
    ram: Option<MemoryUsage>,
    swap: Option<MemoryUsage>,
    tmpfs_allocated: Option<u64>,
    anonymous: Option<u64>,
    graphics: Option<u64>,
    kernel_graphics: Option<u64>,
}

impl MemoryReading {
    pub(crate) fn from_meminfo(text: Option<&str>) -> Self {
        let Some(text) = text else {
            return Self::default();
        };
        Self {
            ram: capacity(text, "MemTotal", "MemAvailable").filter(|usage| usage.total_bytes > 0),
            swap: capacity(text, "SwapTotal", "SwapFree"),
            anonymous: field_bytes(text, "AnonPages"),
            kernel_graphics: field_bytes(text, "GPUActive")
                .and_then(|active| {
                    active.checked_add(field_bytes(text, "GPUReclaim").unwrap_or_default())
                })
                .filter(|&bytes| bytes > 0),
            ..Self::default()
        }
    }

    pub(super) fn with_tmpfs(mut self, allocated: Option<u64>) -> Self {
        self.tmpfs_allocated = allocated;
        self
    }

    pub(super) fn with_graphics(mut self, integrated_only: bool, fallback: Option<u64>) -> Self {
        // Global counters include discrete adapters' system allocations on hybrid machines.
        let bytes = self
            .kernel_graphics
            .filter(|_| integrated_only)
            .or(fallback);
        self.graphics = bytes.filter(|&n| n > 0 && self.ram.is_some_and(|ram| n <= ram.used_bytes));
        self
    }

    pub(crate) fn graphics_basis_points(self) -> Option<u16> {
        let total = u128::from(self.ram?.total_bytes);
        Some(((u128::from(self.graphics?) * 10000 + total / 2) / total) as u16)
    }

    fn breakdown(self) -> Vec<(String, String)> {
        let mut rows = Vec::new();
        if let Some(bytes) = self.anonymous {
            rows.push(("Apps and services".into(), format_bytes(bytes)));
        }
        if let Some(bytes) = self.graphics {
            rows.push(("Graphics".into(), format_bytes(bytes)));
        }
        let no_swap = self.swap.is_some_and(|swap| swap.used_bytes == 0);
        if let Some(bytes) = self.tmpfs_allocated {
            let size = format_bytes(bytes);
            let value = if no_swap {
                size
            } else {
                crate::i18n::message(
                    "tm-tmpfs-ram-or-swap",
                    &[("size", crate::i18n::argument(&size))],
                )
            };
            rows.push(("Temporary storage".into(), value));
        }
        // Filesystem blocks can include swapped pages. Avoid claiming an exact
        // remainder when residency is unknown or independent counters disagree.
        if (no_swap || self.tmpfs_allocated.is_none())
            && let Some(ram) = self.ram
            && let Some(anonymous) = self.anonymous
            && let Some(rest) = ram
                .used_bytes
                .checked_sub(anonymous)
                .and_then(|n| n.checked_sub(self.graphics.unwrap_or_default()))
                .and_then(|n| n.checked_sub(self.tmpfs_allocated.unwrap_or_default()))
        {
            rows.push(("System".into(), format_bytes(rest)));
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
            extra_stats: self.breakdown(),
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

pub(crate) fn tmpfs_allocated() -> Option<u64> {
    let mounts = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    let mut seen = std::collections::BTreeSet::new();
    let mut total = 0u64;
    for line in mounts.lines() {
        let Some((device, path)) = temporary_mount(line) else {
            continue;
        };
        if !seen.contains(device)
            && let Some(bytes) = allocated(path, line)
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
    fn graphics_is_included_in_used_and_subtracted_from_system() {
        let reading = MemoryReading::from_meminfo(Some("MemTotal: 10000 kB\nMemAvailable: 6000 kB\nAnonPages: 2000 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB"))
            .with_graphics(false, Some(345 * 1024)).with_tmpfs(Some(1000 * 1024));
        assert_eq!(reading.graphics_basis_points(), Some(345));
        assert_eq!(reading.ram().map(MemoryUsage::used_percent), Some(40));
        assert_eq!(
            reading.breakdown().last(),
            Some(&("System".into(), format_bytes(655 * 1024)))
        );
        assert_eq!(
            reading
                .with_graphics(false, Some(0))
                .graphics_basis_points(),
            None
        );
    }

    #[test]
    fn global_gpu_pools_are_only_attributed_on_integrated_systems() {
        let reading = MemoryReading::from_meminfo(Some(
            "MemTotal: 10000 kB\nMemAvailable: 6000 kB\nGPUActive: 800 kB\nGPUReclaim: 700 kB",
        ));
        assert_eq!(
            reading
                .with_graphics(true, Some(500 * 1024))
                .graphics_basis_points(),
            Some(1500)
        );
        assert_eq!(
            reading
                .with_graphics(false, Some(500 * 1024))
                .graphics_basis_points(),
            Some(500)
        );
        assert_eq!(
            reading.with_graphics(false, None).graphics_basis_points(),
            None
        );
    }
}
