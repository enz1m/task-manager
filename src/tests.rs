use super::*;
use crate::services::{ProcessData, ServiceData, Snapshot};

fn model_with(processes: Vec<ProcessData>, services: Vec<ServiceData>) -> Model {
    Model::from_snapshot(Snapshot {
        processes,
        services,
        ..Snapshot::default()
    })
}

pub(crate) fn app_on_page(page: Page) -> App {
    let mut model = model_with(vec![proc("1", "firefox", true)], vec![]);
    model.select_page(page);
    App {
        shell_activity: Default::default(),
        lifecycle: None,
        finish_then_exit: false,
        model,
        themes: test_theme_integration(enzui_theme::EnzTheme::dark()),
        nav: enzui_widgets::nav_split::NavSplitState::new(),
        desktop: enzui_widgets::single_instance::SingleInstance::standalone(),
        device_facts_source: std::sync::Arc::new(crate::device_facts::LinuxDeviceFactsSource),
        session: crate::session::store(None),
        #[cfg(feature = "center")]
        center: None,
    }
}

fn proc(pid: &str, name: &str, allowed: bool) -> ProcessData {
    ProcessData {
        pid: pid.into(),
        start_time_ticks: 100,
        name: name.into(),
        action_allowed: allowed,
        ..ProcessData::default()
    }
}

#[test]
fn memory_sorts_by_the_exact_sample_across_units() {
    let process = |name: &str, kib| crate::services::ProcessData {
        name: name.to_owned(),
        rss: crate::services::format_memory(kib),
        rss_kib: Some(kib),
        ..Default::default()
    };
    let mut rows = [
        process("small", 900 * 1024),
        process("large", 1_480_000),
        process("larger", 1_500_000),
    ];
    crate::projection::sort_processes(&mut rows, "memory", false);
    assert_eq!(
        rows.map(|p| (p.name, p.rss)),
        [
            ("larger".to_owned(), "1.4 GiB".to_owned()),
            ("large".to_owned(), "1.4 GiB".to_owned()),
            ("small".to_owned(), "900.0 MiB".to_owned()),
        ]
    );
}
