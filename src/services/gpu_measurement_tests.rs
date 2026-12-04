use super::*;
use enzui_test_support::test_scratch::ScratchDir;
use std::os::unix::fs::symlink;

#[test]
fn gpu_unknown_does_not_graph_a_clock_proxy_or_previous_utilization() {
    let root = ScratchDir::new_restricted("tm-gpu");
    let device = root.join("device");
    let drm = root.join("drm");
    fs::create_dir_all(drm.join("card0")).unwrap();
    fs::create_dir(&device).unwrap();
    symlink(&device, drm.join("card0/device")).unwrap();
    fs::write(device.join("vendor"), "0x1002").unwrap();
    fs::write(device.join("gpu_busy_percent"), "45").unwrap();
    let mut collector = gpu::GpuCollector::default();
    let clock = device.join("drm/card0");
    fs::create_dir_all(&clock).unwrap();
    fs::write(clock.join("gt_cur_freq_mhz"), "500").unwrap();
    fs::write(clock.join("gt_max_freq_mhz"), "1000").unwrap();
    let measured = collector.collect_in(&drm);
    assert_eq!(measured.busy().unwrap().percent(), 45);
    let mut model = crate::model::Model::from_snapshot(Snapshot {
        resources: vec![measured.resource()],
        gpu_reading: measured,
        ..Default::default()
    });
    model.select_resource("gpu");
    assert!(!model.active_history().is_empty());
    fs::write(device.join("gpu_busy_percent"), "101").unwrap();
    let unknown = collector.collect_in(&drm);
    assert!(unknown.busy().is_none());
    model.apply_snapshot(Snapshot {
        resources: vec![unknown.resource()],
        gpu_reading: unknown,
        ..Default::default()
    });
    assert!(model.active_history().is_empty());
    fs::remove_file(device.join("gpu_busy_percent")).unwrap();
    assert!(collector.collect_in(&drm).busy().is_none());
}

#[test]
fn gpu_without_utilization_keeps_the_tile_headline_short() {
    let root = ScratchDir::new_restricted("tm-gpu-headline");
    let device = root.join("device");
    let drm = root.join("drm");
    fs::create_dir_all(drm.join("card0")).unwrap();
    fs::create_dir(&device).unwrap();
    symlink(&device, drm.join("card0/device")).unwrap();
    fs::write(device.join("vendor"), "0x1af4").unwrap();
    let reading = gpu::GpuCollector::default().collect_in(&drm);
    assert!(reading.busy().is_none());
    let resource = reading.resource();
    assert_eq!(resource.name, "GPU");
    assert_eq!(resource.value, "\u{2014}");
    assert_eq!(resource.stat1_value, "Utilization unavailable");
}

struct XeFixture {
    root: ScratchDir,
    start: std::time::Instant,
}

impl XeFixture {
    const SLOT: &str = "0000:00:02.0";

    fn new() -> Self {
        let root = ScratchDir::new_restricted("tm-gpu-xe");
        let device = root.join(Self::SLOT);
        fs::create_dir_all(root.join("drm/card0")).unwrap();
        fs::create_dir_all(device.join("tile0/gt0/freq0")).unwrap();
        symlink(&device, root.join("drm/card0/device")).unwrap();
        symlink("/sys/bus/pci/drivers/xe", device.join("driver")).unwrap();
        fs::write(device.join("vendor"), "0x8086").unwrap();
        fs::write(device.join("device"), "0xb080").unwrap();
        // These files must never substitute for Xe cycle counters.
        fs::write(device.join("gpu_busy_percent"), "91").unwrap();
        fs::create_dir_all(root.join("drm/card0/gt/gt0")).unwrap();
        fs::write(root.join("drm/card0/gt/gt0/rc6_residency_ms"), "0").unwrap();
        Self {
            root,
            start: std::time::Instant::now(),
        }
    }

    fn frequency(&self, name: &str, value: &str) {
        fs::write(
            self.root
                .join(Self::SLOT)
                .join("tile0/gt0/freq0")
                .join(name),
            value,
        )
        .unwrap();
    }

    fn fdinfo(&self, file: &str, id: u64, driver: &str, slot: &str, counters: &str) {
        let path = self.root.join("proc").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!("drm-driver:\t{driver}\ndrm-pdev:\t{slot}\ndrm-client-id:\t{id}\n{counters}"),
        )
        .unwrap();
    }

    fn sample(&self, collector: &mut gpu::GpuCollector, step: u64) -> gpu::GpuReading {
        collector.collect_at(
            &self.root.join("drm"),
            &self.root.join("proc"),
            self.start + std::time::Duration::from_secs(step),
        )
    }
}

#[test]
fn xe_utilization_sums_unique_clients_and_reports_the_busiest_engine_class() {
    let fixture = XeFixture::new();
    let mut collector = gpu::GpuCollector::default();
    for step in 0..=2 {
        let total = 1000 + step * 100;
        let render = 40 + step * 40;
        let media = 100 + step * 150;
        let first = format!(
            "drm-cycles-rcs: {render}\ndrm-total-cycles-rcs: {total}\n\
             drm-cycles-vcs: {media}\ndrm-total-cycles-vcs: {total}\n\
             drm-engine-capacity-vcs: 2\n",
        );
        fixture.fdinfo("101/fdinfo/3", 1, "xe", XeFixture::SLOT, &first);
        fixture.fdinfo("102/fdinfo/7", 1, "xe", XeFixture::SLOT, &first);
        let other_render = 25 + step * 45;
        let second = format!("drm-cycles-rcs: {other_render}\ndrm-total-cycles-rcs: {total}\n");
        fixture.fdinfo("103/fdinfo/3", 2, "xe", XeFixture::SLOT, &second);
        fixture.fdinfo("104/fdinfo/3", 3, "xe", "0000:03:00.0", &second);
        fixture.fdinfo("105/fdinfo/3", 4, "i915", XeFixture::SLOT, &second);
        fixture.fdinfo("self/fdinfo/3", 5, "xe", XeFixture::SLOT, &second);
        let reading = fixture.sample(&mut collector, step);
        assert_eq!(
            reading.busy().map(|busy| busy.percent()),
            (step > 0).then_some(85)
        );
    }
}

#[test]
fn xe_clock_and_utilization_are_independently_available() {
    let fixture = XeFixture::new();
    let mut collector = gpu::GpuCollector::default();
    fixture.frequency("act_freq", "0");
    fixture.frequency("cur_freq", "350");
    fixture.frequency("max_freq", "2450");
    let reading = fixture.sample(&mut collector, 0);
    assert_eq!(reading.headline(), "0 MHz");
    assert_eq!(reading.utilization_text(), "Utilization unavailable");

    fixture.frequency("act_freq", "1050");
    let sample = |collector: &mut gpu::GpuCollector, step, busy, total| {
        fixture.fdinfo(
            "101/fdinfo/3",
            1,
            "xe",
            XeFixture::SLOT,
            &format!("drm-cycles-rcs: {busy}\ndrm-total-cycles-rcs: {total}\n"),
        );
        fixture.sample(collector, step)
    };
    assert!(sample(&mut collector, 1, 200, 1000).busy().is_none());
    assert_eq!(
        sample(&mut collector, 2, 200, 1100).utilization_text(),
        "0%"
    );
    assert!(sample(&mut collector, 3, 180, 1200).busy().is_none());
    assert_eq!(
        sample(&mut collector, 4, 220, 1300).utilization_text(),
        "10%"
    );
    assert!(sample(&mut collector, 5, 0, 5).busy().is_none());
    assert_eq!(sample(&mut collector, 6, 40, 105).utilization_text(), "40%");
    fs::remove_file(fixture.root.join("proc/101/fdinfo/3")).unwrap();
    let reading = fixture.sample(&mut collector, 7);
    assert_eq!(reading.utilization_text(), "Utilization unavailable");
    assert!(sample(&mut collector, 8, 50, 205).busy().is_none());
    assert_eq!(reading.headline(), "1.05 GHz");
    assert_eq!(
        reading.resource().stat5_value,
        crate::i18n::message(
            "tm-of-mhz-c34bb9",
            &[
                ("arg0", crate::i18n::argument(&1050_u64)),
                ("arg1", crate::i18n::argument(&2450_u64)),
            ],
        )
    );
}

#[test]
fn i915_keeps_its_rc6_estimate_and_legacy_frequency_paths() {
    let root = ScratchDir::new_restricted("tm-gpu-i915");
    let device = root.join("device");
    let drm = root.join("drm");
    let card = drm.join("card0");
    let clock = device.join("drm/card0");
    fs::create_dir_all(card.join("gt/gt0")).unwrap();
    fs::create_dir_all(&clock).unwrap();
    symlink(&device, card.join("device")).unwrap();
    symlink("/sys/bus/pci/drivers/i915", device.join("driver")).unwrap();
    fs::write(clock.join("gt_act_freq_mhz"), "800").unwrap();
    fs::write(clock.join("gt_RP0_freq_mhz"), "1200").unwrap();

    let mut collector = gpu::GpuCollector::default();
    let now = std::time::Instant::now();
    let residency = card.join("gt/gt0/rc6_residency_ms");
    fs::write(&residency, "1000").unwrap();
    let first = collector.collect_at(&drm, root.path(), now);
    assert_eq!(first.headline(), "800 MHz");
    assert!(first.busy().is_none());

    fs::write(&residency, "1750").unwrap();
    let reading = collector.collect_at(&drm, root.path(), now + std::time::Duration::from_secs(1));
    assert_eq!(reading.utilization_text(), "25%");
}

#[test]
fn xe_uses_the_host_reading_for_the_selected_pci_device() {
    let fixture = XeFixture::new();
    let mut collector = gpu::GpuCollector::default();
    let drm = fixture.root.join("drm");
    let reading = collector.collect_with_xe(&drm, |slot| {
        assert_eq!(slot, XeFixture::SLOT);
        gpu::GpuBusy::from_percent(42)
    });
    assert_eq!(reading.utilization_text(), "42%");

    let unavailable = collector.collect_with_xe(&drm, |_| None);
    assert_eq!(unavailable.utilization_text(), "Utilization unavailable");
}
