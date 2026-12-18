# Task Manager

Inspect applications, processes, services and system performance. Built with [enzUI](https://github.com/enz1m/enzui).

[Task Manager on enzim.dev](https://enzim.dev/apps/task-manager)

<table>
  <tr>
    <td align="center"><a href="docs/screenshots/basic-light.png"><img src="docs/screenshots/basic-light.png" width="200" alt="Task Manager — CPU · light"></a><br><sub>CPU · light</sub></td>
    <td align="center"><a href="docs/screenshots/basic-dark.png"><img src="docs/screenshots/basic-dark.png" width="200" alt="Task Manager — Process details · dark"></a><br><sub>Process details · dark</sub></td>
    <td align="center"><a href="docs/screenshots/lavender.png"><img src="docs/screenshots/lavender.png" width="200" alt="Task Manager — Memory"></a><br><sub>Memory</sub></td>
    <td align="center"><a href="docs/screenshots/sage.png"><img src="docs/screenshots/sage.png" width="200" alt="Task Manager — Services"></a><br><sub>Services</sub></td>
  </tr>
  <tr>
    <td align="center"><a href="docs/screenshots/ember.png"><img src="docs/screenshots/ember.png" width="200" alt="Task Manager — GPU"></a><br><sub>GPU</sub></td>
    <td align="center"><a href="docs/screenshots/lagoon.png"><img src="docs/screenshots/lagoon.png" width="200" alt="Task Manager — Network"></a><br><sub>Network</sub></td>
    <td align="center"><a href="docs/screenshots/precision.png"><img src="docs/screenshots/precision.png" width="200" alt="Task Manager — CPU"></a><br><sub>CPU</sub></td>
    <td align="center"><a href="docs/screenshots/comfort.png"><img src="docs/screenshots/comfort.png" width="200" alt="Task Manager — Processes"></a><br><sub>Processes</sub></td>
  </tr>
</table>

Click a screenshot to enlarge.

## Features

- Live CPU, memory, network, disk and available GPU graphs.
- Grouped applications, searchable processes and detailed resource usage.
- Identity-checked process actions and a systemd services browser.

## Install with Flatpak

Run these commands on an x86-64 Linux desktop with Flatpak.

```sh
flatpak remote-add --user --if-not-exists enzim https://flatpak.enzim.dev/enzim.flatpakrepo
flatpak install --user enzim dev.enzim.TaskManager
```

If the launcher opens an older build, see [Flatpak troubleshooting](https://enzim.dev/docs/apps#install-with-flatpak).

## Build and run

Use Rust **1.99.1** (minimum **1.95**), a C/C++ toolchain and pkg-config.
Linux UI builds need Wayland/XKB, GLib/GIO, fontconfig and Vulkan/EGL development support.

```sh
git clone https://github.com/enz1m/task-manager.git
cd task-manager
cargo build --locked
cargo run --locked
```

Dependencies pin public [enzUI source](https://github.com/enz1m/enzui)
and its matching public foundation forks. No sibling framework checkout is needed.
Wayland is enabled by default; use `--features x11` when X11 support is needed.
Use `cargo build --release --locked` for an optimized binary.

## Files and desktop integration

Task Manager does not register document formats. It reads Linux process and system information; destructive actions require an explicit user action.

## Reading the memory graph

Used is total RAM minus available RAM. Both lines use total RAM as their
scale. On supported integrated GPUs, the second line shows active graphics
memory when available. The reclaimable pool is shown separately and is
excluded from the graphics line. These readings help explain
Used and can overlap other accounting. They do not form a partition of RAM.

- On integrated-only systems, Task Manager reads `GPUActive` and `GPUReclaim`
  independently from Linux memory statistics. The reuse pool can shrink
  under pressure.
- Without an active counter or on mixed systems, the graphics estimate uses
  GTT allocations on recognised AMD APUs and readable Intel DRM clients at
  `0000:00:02.0`. It counts each client once and includes only the largest
  shared contribution per region. Distinct shared buffers and unreadable
  clients can be missed. GTT allocations may include evictable pages.
  Changes of source start a new graphics trace.
- Xe utilization checks known clients and newly observed processes each
  tick. A full scan every five seconds finds new descriptors in processes
  that were already running. A utilization delta needs two readings.
- Temporary files count allocated blocks on distinct tmpfs mounts at
  `/tmp`, `/dev/shm`, `/run/user` and numeric user runtime directories.
  When swap is in use, some blocks may be on disk.
- With no recognised integrated GPU, the page retains its original RAM,
  swap and optional RAM-backed `/tmp` readings.

## Requirements and limits

Sensor and GPU information depends on kernel/driver support and permissions. System services need systemd. Elevated actions follow the host authorization policy; unavailable values are shown rather than invented.

The Flatpak uses `org.freedesktop.Flatpak` to run its bundled process collector
as the logged-in user. The collector reads host process lists and details, sends
signals through pidfds, and exits when Task Manager closes. This permission
allows the app to launch commands on the host. Native builds read procfs directly.

Shared enzUI theme settings apply live. Translations are under `assets/locales`;
locale coverage varies.

## Development

```sh
cargo fmt --all -- --check
ICED_TEST_BACKEND=software cargo test --locked --all-targets -- --test-threads=1
cargo clippy --locked --all-targets -- -D warnings
```

Keep tests for durable workflows, data integrity, resource ownership and security
boundaries. See [contributing](CONTRIBUTING.md).

Licensed under [MIT](LICENSE); retained dependency notices and licenses apply to
third-party code and assets.
