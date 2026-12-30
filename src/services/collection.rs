//! Process and service collection.

use super::*;

pub(crate) fn collect_processes_with(cancellation: &CancelToken) -> (Vec<ProcessData>, bool) {
    if crate::host_processes::in_flatpak() {
        match crate::host_processes::sample(cancellation) {
            Some(sample) => {
                PROCESS_THREAD_TOTAL.store(sample.threads, std::sync::atomic::Ordering::Relaxed);
                crate::view::app_icon::add_host_icons(sample.icons);
                let empty = sample.rows.is_empty();
                return (sample.rows, empty);
            }
            None => {
                PROCESS_THREAD_TOTAL.store(0, std::sync::atomic::Ordering::Relaxed);
                return (Vec::new(), true);
            }
        }
    }
    collect_processes_local(cancellation)
}

pub(crate) fn collect_processes_local(cancellation: &CancelToken) -> (Vec<ProcessData>, bool) {
    collect_processes_in(std::path::Path::new("/proc"), cancellation)
}

struct ScannedProcess {
    pid: String,
    stat_line: ProcessStatLine,
    state: String,
    threads: u64,
    rss_kib: u64,
    command: String,
}

struct MemorySample {
    at: Instant,
    rss: u64,
    pss: Option<u64>,
}

type MemorySamples = HashMap<(u32, u64), MemorySample>;

fn share_memory(root: &Path, rows: &mut [ScannedProcess], cancel: &CancelToken) {
    static CACHE: OnceLock<Mutex<MemorySamples>> = OnceLock::new();
    let Ok(mut cache) = CACHE.get_or_init(Mutex::default).lock() else {
        return;
    };
    let now = Instant::now();
    let first = cache.is_empty();
    let mut due = Vec::new();
    let mut current = MemorySamples::with_capacity(rows.len());
    for (index, row) in rows.iter_mut().enumerate() {
        let rss = row.rss_kib;
        if rss == 0 {
            continue;
        }
        let Ok(pid) = row.pid.parse::<u32>() else {
            continue;
        };
        let key = (pid, row.stat_line.stat.start_time_ticks);
        let mut priority = rss;
        if let Some(sample) = cache.remove(&key) {
            if let Some(pss) = sample.pss {
                row.rss_kib = rss.saturating_mul(pss) / sample.rss;
            }
            let age = now.duration_since(sample.at);
            let change = rss.abs_diff(sample.rss);
            current.insert(key, sample);
            if age < Duration::from_secs(10) {
                continue;
            }
            if change >= 4096 && change >= rss / 5 {
                priority = priority.saturating_add(change);
            }
        }
        due.push((priority, index, key, rss));
    }
    // Reading a rollup walks the process's page tables under its memory lock.
    // Fill the largest rows first, then bound both reads and elapsed time.
    due.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.0));
    // Reserve one slot for an unsampled or long-waiting process.
    if !first && due.len() > 3 {
        let oldest = (3..due.len()).min_by_key(|&i| current.get(&due[i].2).map(|sample| sample.at));
        if let Some(index) = oldest {
            due.swap(3, index);
        }
    }
    let (limit, millis) = if first { (12, 12) } else { (4, 2) };
    let start = Instant::now();
    let mut text = String::new();
    for (_, index, key, rss) in due.into_iter().take(limit) {
        if cancel.is_terminal() || start.elapsed() >= Duration::from_millis(millis) {
            break;
        }
        let row = &mut rows[index];
        let pss = read_pss(root, row, &mut text);
        row.rss_kib = pss.unwrap_or(rss);
        current.insert(key, MemorySample { at: now, rss, pss });
    }
    *cache = current;
}

fn read_pss(root: &Path, row: &ScannedProcess, text: &mut String) -> Option<u64> {
    let dir = std::fs::File::open(root.join(&row.pid)).ok()?;
    // The PID may have been reused since the initial scan.
    read_proc_file_into(&dir, c"stat", text).ok()?;
    if parse_process_stat(text)?.start_time_ticks != row.stat_line.stat.start_time_ticks {
        return None;
    }
    read_proc_file_into(&dir, c"smaps_rollup", text).ok()?;
    text.lines().find_map(|line| {
        line.strip_prefix("Pss:")?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

pub(crate) fn collect_processes_in(
    proc_root: &std::path::Path,
    cancellation: &CancelToken,
) -> (Vec<ProcessData>, bool) {
    use std::sync::atomic::Ordering;
    let Ok(entries) = std::fs::read_dir(proc_root) else {
        return (Vec::new(), true);
    };
    let previous_samples = process_cpu_previous()
        .lock()
        .ok()
        .map(|mut samples| std::mem::take(&mut *samples))
        .unwrap_or_default();
    let mut samples = ProcessCpuSamples::new();
    let start = std::time::Instant::now();
    let app_index = desktop_app_index();
    let mem_total_kib = read_mem_total_kib(proc_root);

    let mut scanned = Vec::new();
    let mut buffers = ScanBuffers::default();
    for entry in entries.flatten() {
        if cancellation.is_terminal() {
            return (Vec::new(), true);
        }
        let Ok(pid) = entry.file_name().into_string() else {
            continue;
        };
        if pid.is_empty() || !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Some(process) = scan_process(&entry.path(), pid, &mut buffers) {
            scanned.push(process);
        }
    }
    share_memory(proc_root, &mut scanned, cancellation);
    let uptime_ticks = read_uptime_ticks(proc_root);
    scanned.sort_by(|a, b| {
        lifetime_share(b, uptime_ticks).total_cmp(&lifetime_share(a, uptime_ticks))
    });

    let mut rows = Vec::with_capacity(scanned.len());
    let mut thread_total: u64 = 0;
    let sampled_at = std::time::Instant::now();
    let ticks_per_second = clock_ticks_per_second();
    let logical_cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    let caller = current_user();
    let caller_uid = rustix::process::getuid().as_raw();
    // Prune identities absent from this scan to bound cache growth under process churn.
    let mut seen_identities: std::collections::HashSet<ProcessIdentityKey> =
        std::collections::HashSet::with_capacity(scanned.len());
    let mut identity_cache = process_identity_cache().lock().ok();
    for row in scanned {
        let ScannedProcess {
            pid,
            stat_line,
            state,
            threads,
            rss_kib,
            command,
        } = row;
        thread_total = thread_total.saturating_add(threads);
        let comm = stat_line.comm;
        let user = user_name_for(stat_line.kernel_uid, caller_uid, &caller);
        let start_time_ticks = stat_line.stat.start_time_ticks;
        let process_instance = ProcessTarget {
            pid: pid.clone(),
            start_time_ticks,
            kernel_uid: stat_line.kernel_uid,
        };
        let current = ProcessCpuSample {
            user_ticks: stat_line.stat.user_ticks,
            system_ticks: stat_line.stat.system_ticks,
            sampled_at,
        };
        let cpu = process_cpu_reading(
            &previous_samples,
            &mut samples,
            process_instance,
            current,
            ticks_per_second,
            logical_cpus,
        );
        let identity_key = ProcessIdentityKey {
            comm: comm.clone(),
            command: command.clone(),
        };
        let identity = if let Some(cache) = identity_cache.as_deref_mut() {
            match cache.get(&identity_key) {
                Some(identity) => identity.clone(),
                None => {
                    let identity = derive_process_identity(app_index, &comm, &command);
                    cache.insert(identity_key.clone(), identity.clone());
                    identity
                }
            }
        } else {
            derive_process_identity(app_index, &comm, &command)
        };
        seen_identities.insert(identity_key);
        let display_name = identity.display_name.clone();
        let kind = kind_for_owner(identity.kind.clone(), &user, &caller);
        let action_allowed =
            row_action_allowed(&identity, &pid, &user, &caller) && !is_task_manager(&command);
        rows.push(ProcessData {
            parent_pid: stat_line.stat.parent_pid,
            application_name: None,
            rss_kib: Some(rss_kib),
            pid,
            start_time_ticks,
            kernel_uid: stat_line.kernel_uid,
            name: display_name,
            command_line: command,
            action_allowed,
            cpu,
            memory: format_percent(&percent_of(rss_kib, mem_total_kib)),
            rss: format_memory(rss_kib),
            user,
            state: decode_process_state(&state),
            kind,
            selected: false,
        });
    }

    if let Some(cache) = identity_cache.as_deref_mut() {
        cache.retain(|key, _| seen_identities.contains(key));
    }
    drop(identity_cache);
    attribute_application_trees(&mut rows);
    if let Ok(mut previous) = process_cpu_previous().lock() {
        *previous = samples;
    }
    PROCESS_THREAD_TOTAL.store(thread_total, Ordering::Relaxed);
    perf_log("collect_processes (background)", start);

    let fabricated = rows.is_empty();
    (rows, fabricated)
}

pub(crate) fn local_signal_target(pid: u32) -> bool {
    let directory = Path::new("/proc").join(pid.to_string());
    let mut buffers = ScanBuffers::default();
    scan_process(&directory, pid.to_string(), &mut buffers).is_some_and(|row| {
        !is_task_manager(&row.command)
            && !super::process_stat::is_protected_process(&row.stat_line.comm, &row.command)
    })
}

fn is_task_manager(command: &str) -> bool {
    command.split_whitespace().any(|arg| {
        Path::new(arg)
            .file_name()
            .is_some_and(|name| name == "enzim-task-manager")
    })
}

#[derive(Default)]
struct ScanBuffers {
    stat: String,
    status: String,
    cmdline: Vec<u8>,
}

fn open_proc_child(dir: &std::fs::File, name: &std::ffi::CStr) -> std::io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, openat};
    let fd = openat(dir, name, OFlags::RDONLY | OFlags::CLOEXEC, Mode::empty())?;
    Ok(std::fs::File::from(fd))
}

fn read_proc_file_into(
    dir: &std::fs::File,
    name: &std::ffi::CStr,
    out: &mut String,
) -> Result<(), ()> {
    use std::io::Read;
    out.clear();
    let file = open_proc_child(dir, name).map_err(|_| ())?;
    file.take(4097).read_to_string(out).map_err(|_| ())?;
    if out.len() > 4096 {
        return Err(());
    }
    Ok(())
}

fn scan_process(
    directory: &std::path::Path,
    pid: String,
    buffers: &mut ScanBuffers,
) -> Option<ScannedProcess> {
    // One open proc directory prevents PID reuse from mixing files from two processes.
    let handle = std::fs::File::open(directory).ok()?;
    read_proc_file_into(&handle, c"stat", &mut buffers.stat).ok()?;
    let counters = parse_process_stat(&buffers.stat)?;
    let comm = parse_process_stat_comm(&buffers.stat)
        .unwrap_or_default()
        .to_owned();
    read_proc_file_into(&handle, c"status", &mut buffers.status).ok()?;
    let fields = parse_process_status(&buffers.status);
    let argv = read_cmdline_from_dir(&handle, &mut buffers.cmdline);
    let command = if argv.is_empty() {
        format!("[{comm}]")
    } else {
        argv
    };
    Some(ScannedProcess {
        pid,
        stat_line: ProcessStatLine {
            stat: counters,
            kernel_uid: fields.uid,
            comm,
        },
        state: fields.state,
        threads: fields.threads,
        rss_kib: fields.rss_kib,
        command,
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StatusFields {
    pub(crate) state: String,
    pub(crate) threads: u64,
    /// Zero for a kernel thread, which has no `VmRSS` line.
    pub(crate) rss_kib: u64,
    pub(crate) uid: Option<u32>,
}

pub(crate) fn parse_process_status(text: &str) -> StatusFields {
    let mut fields = StatusFields::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let first = value.split_whitespace().next().unwrap_or("");
        match key {
            "State" => first.clone_into(&mut fields.state),
            "Threads" => fields.threads = first.parse().unwrap_or(0),
            "VmRSS" => fields.rss_kib = first.parse().unwrap_or(0),
            "Uid" => fields.uid = first.parse().ok(),
            _ => {}
        }
    }
    fields
}

// Retain at most 64 KiB of argv, replacing NUL separators with spaces.
fn read_cmdline_from_dir(dir: &std::fs::File, bytes: &mut Vec<u8>) -> String {
    use std::io::Read;
    const CMDLINE_MAX_BYTES: u64 = 64 * 1024;
    bytes.clear();
    if let Ok(file) = open_proc_child(dir, c"cmdline") {
        let _ = file.take(CMDLINE_MAX_BYTES).read_to_end(bytes);
    }
    while bytes.last() == Some(&0) {
        bytes.pop();
    }
    for byte in bytes.iter_mut() {
        if *byte == 0 {
            *byte = b' ';
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}

fn lifetime_share(process: &ScannedProcess, uptime_ticks: u64) -> f64 {
    let stat = process.stat_line.stat;
    let alive = uptime_ticks.saturating_sub(stat.start_time_ticks).max(1);
    (stat.user_ticks + stat.system_ticks) as f64 / alive as f64
}

fn read_mem_total_kib(proc_root: &std::path::Path) -> u64 {
    std::fs::read_to_string(proc_root.join("meminfo"))
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("MemTotal:"))
                .and_then(|value| value.split_whitespace().next())
                .and_then(|kib| kib.parse().ok())
        })
        .unwrap_or(0)
}

fn read_uptime_ticks(proc_root: &std::path::Path) -> u64 {
    let seconds = std::fs::read_to_string(proc_root.join("uptime"))
        .ok()
        .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0);
    (seconds * clock_ticks_per_second()) as u64
}

fn percent_of(rss_kib: u64, mem_total_kib: u64) -> String {
    if mem_total_kib == 0 {
        return "0.0".to_owned();
    }
    format!("{:.1}", rss_kib as f64 * 100.0 / mem_total_kib as f64)
}

// Match the caller by UID even when its account exists only through NSS.
fn user_name_for(uid: Option<u32>, caller_uid: u32, caller: &str) -> String {
    static PASSWD: std::sync::LazyLock<HashMap<u32, String>> = std::sync::LazyLock::new(|| {
        std::fs::read_to_string("/etc/passwd")
            .map(|text| parse_passwd(&text))
            .unwrap_or_default()
    });
    let Some(uid) = uid else {
        return String::new();
    };
    if uid == 0 {
        return "root".to_owned();
    }
    if uid == caller_uid {
        return caller.to_owned();
    }
    PASSWD.get(&uid).cloned().unwrap_or_else(|| uid.to_string())
}

pub(crate) fn parse_passwd(text: &str) -> HashMap<u32, String> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            let uid = fields.nth(1)?.parse().ok()?;
            (!name.is_empty()).then(|| (uid, name.to_owned()))
        })
        .collect()
}

pub(crate) const DEFAULT_CGROUP_ROOT: &str = "/sys/fs/cgroup";

/// Cumulative cgroup CPU time and current memory; missing readings remain unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ServiceUsage {
    /// Cumulative CPU time consumed by the unit, in nanoseconds.
    pub(crate) cpu_nsec: Option<u64>,
    /// The unit's current memory footprint, in bytes.
    pub(crate) memory_bytes: Option<u64>,
}

pub(crate) fn parse_cgroup_cpu_usage_usec(text: &str) -> Option<u64> {
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("usage_usec") {
            return rest.trim().parse::<u64>().ok();
        }
    }
    None
}

pub(crate) fn read_service_usage_in(cgroup_root: &Path, unit: &str) -> ServiceUsage {
    let unit = unit.trim();
    if unit.is_empty() {
        return ServiceUsage::default();
    }
    for rel in [format!("system.slice/{unit}"), unit.to_owned()] {
        let base = cgroup_root.join(&rel);
        let mem = fs::read_to_string(base.join("memory.current"))
            .ok()
            .and_then(|t| t.trim().parse::<u64>().ok());
        let cpu = fs::read_to_string(base.join("cpu.stat"))
            .ok()
            .and_then(|t| parse_cgroup_cpu_usage_usec(&t))
            .map(|usec| usec.saturating_mul(1_000));
        if mem.is_some() || cpu.is_some() {
            return ServiceUsage {
                cpu_nsec: cpu,
                memory_bytes: mem,
            };
        }
    }
    ServiceUsage::default()
}

pub(crate) fn format_cpu_time(nsec: u64) -> String {
    let secs = nsec as f64 / 1_000_000_000.0;
    if secs < 1.0 {
        format!("{:.0} ms", nsec as f64 / 1_000_000.0)
    } else if secs < 60.0 {
        format!("{secs:.1} s")
    } else {
        let total = secs as u64;
        format!("{}m {:02}s", total / 60, total % 60)
    }
}

/// Formats CPU duration and memory size, using empty strings for missing readings.
pub(crate) fn format_service_usage(usage: &ServiceUsage) -> (String, String) {
    let cpu = usage.cpu_nsec.map(format_cpu_time).unwrap_or_default();
    let memory = usage.memory_bytes.map(format_bytes).unwrap_or_default();
    (cpu, memory)
}

pub(crate) fn collect_services_with(cancellation: &CancelToken) -> (Vec<ServiceData>, bool) {
    let mut run = run_request;
    let (mut rows, failed) = collect_services_via(cancellation, &mut run);
    super::protection::mark(&mut rows, cancellation);
    (rows, failed)
}

pub(crate) fn collect_services_via(
    cancellation: &CancelToken,
    run: &mut impl FnMut(ProcessRequest, &CancelToken) -> Result<ProcessOutput, ProcessError>,
) -> (Vec<ServiceData>, bool) {
    // `list-units` and the `show` fragment fetch share one deadline, so the
    // compound refresh cannot run for twice the ceiling.
    collect_services_budgeted_via(SNAPSHOT_HELPER_DEADLINE, cancellation, run)
}

pub(crate) fn collect_services_budgeted_via(
    route_deadline: Duration,
    cancellation: &CancelToken,
    run: &mut impl FnMut(ProcessRequest, &CancelToken) -> Result<ProcessOutput, ProcessError>,
) -> (Vec<ServiceData>, bool) {
    let budget = RouteBudget::new(route_deadline);
    let request = crate::services::service_request(
        SYSTEMCTL_EXE,
        SERVICES_STDOUT_MAX_BYTES,
        HELPER_STDERR_MAX_BYTES,
        budget.remaining(),
    )
    .args([
        "list-units",
        "--plain",
        "--type=service",
        "--all",
        "--no-legend",
        "--no-pager",
    ]);
    let output = match run(request, cancellation) {
        Ok(output) if output.status.success() => output,
        _ => return (Vec::new(), true),
    };

    let mut service_names = Vec::new();
    let mut services = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let cleaned = line.trim_start().trim_start_matches('●').trim_start();
        let parts: Vec<&str> = cleaned.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        service_names.push(parts[0].to_owned());
        let protection = super::protection::without_helper(parts[0]);
        services.push(ServiceData {
            name: parts[0].to_owned(),
            load: parts[1].to_owned(),
            state: parts[2].to_owned(),
            sub_state: parts[3].to_owned(),
            description: parts[4..].join(" "),
            cpu: String::new(),
            memory: String::new(),
            fragment_path: String::new(),
            action_allowed: protection.is_none(),
            protection,
            selected: false,
        });
    }

    if services.is_empty() {
        return (
            Vec::new(),
            !output.stdout.iter().all(u8::is_ascii_whitespace),
        );
    }

    // Keep the primary unit list when too little shared budget remains for metadata.
    let fragment_paths = match budget.next_child_deadline() {
        Some(remaining) => batch_fragment_paths_via(&service_names, remaining, cancellation, run),
        None => std::collections::HashMap::new(),
    };
    let cgroup_root = Path::new(DEFAULT_CGROUP_ROOT);
    for service in &mut services {
        if let Some(path) = fragment_paths.get(&service.name) {
            service.fragment_path = path.clone();
        }
        let (cpu, memory) =
            format_service_usage(&read_service_usage_in(cgroup_root, &service.name));
        service.cpu = cpu;
        service.memory = memory;
    }

    (services, false)
}

fn attribute_application_trees(rows: &mut [ProcessData]) {
    let by_pid: HashMap<u32, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(index, row)| row.pid.parse().ok().map(|pid| (pid, index)))
        .collect();
    let mut names: Vec<Option<String>> = rows
        .iter()
        .map(|row| (row.kind == "App").then(|| row.name.clone()))
        .collect();
    let mut resolved: Vec<bool> = names.iter().map(Option::is_some).collect();
    for origin in 0..rows.len() {
        if resolved[origin] {
            continue;
        }
        let mut path = Vec::new();
        let mut visited = std::collections::HashSet::new();
        let mut current = origin;
        let name = loop {
            if resolved[current] {
                break names[current].clone();
            }
            if !visited.insert(current) {
                break None;
            }
            path.push(current);
            let Some(&parent) = by_pid.get(&rows[current].parent_pid) else {
                break None;
            };
            if rows[current].kernel_uid.is_none()
                || rows[current].kernel_uid != rows[parent].kernel_uid
                || rows[parent].start_time_ticks > rows[current].start_time_ticks
            {
                break None;
            }
            current = parent;
        };
        for index in path {
            names[index].clone_from(&name);
            resolved[index] = true;
        }
    }
    for (row, name) in rows.iter_mut().zip(names) {
        row.application_name = name;
    }
}

#[cfg(test)]
mod application_tree_tests {
    use super::*;
    fn row(pid: u32, parent: u32, kind: &str, name: &str, kib: u64, cpu: &str) -> ProcessData {
        ProcessData {
            pid: pid.to_string(),
            parent_pid: parent,
            kind: kind.into(),
            name: name.into(),
            kernel_uid: Some(1000),
            start_time_ticks: u64::from(pid),
            rss_kib: Some(kib),
            rss: format_memory(kib),
            cpu: cpu.into(),
            ..Default::default()
        }
    }
    #[test]
    fn attribution_rejects_changed_owners_younger_parents_and_cycles() {
        let mut rows = vec![
            row(10, 1, "App", "Zen Browser", 1, "1.0%"),
            row(11, 10, "System", "other owner", 1, "1.0%"),
            row(12, 10, "System", "reused parent", 1, "1.0%"),
            row(20, 21, "System", "cycle", 1, "1.0%"),
            row(21, 20, "System", "cycle", 1, "1.0%"),
        ];
        rows[1].kernel_uid = Some(1001);
        rows[2].start_time_ticks = 5;
        attribute_application_trees(&mut rows);
        assert!(rows[1..].iter().all(|row| row.application_name.is_none()));
    }
}
