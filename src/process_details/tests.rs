use super::*;
use crate::services::ProcessData;
use enzui_test_support::test_scratch::ScratchDir;
use std::path::PathBuf;

struct Fixture {
    root: ScratchDir,
}

impl Fixture {
    fn new() -> Self {
        let root = ScratchDir::new_restricted("tm-process-details");
        let fixture = Self { root };
        std::fs::create_dir_all(fixture.pid_dir().join("task/424242")).unwrap();
        std::fs::create_dir(fixture.pid_dir().join("fd")).unwrap();
        std::fs::write(fixture.pid_dir().join("task/424242/comm"), "worker\n").unwrap();
        fixture.identity(100, 1000);
        fixture.cwd("/fixture/original");
        fixture
    }

    fn pid_dir(&self) -> PathBuf {
        self.root.join("424242")
    }

    fn identity(&self, start: u64, uid: u32) {
        let mut fields = vec!["0".to_owned(); 20];
        fields[0] = "S".into();
        fields[19] = start.to_string();
        std::fs::write(
            self.pid_dir().join("stat"),
            format!("424242 (fixture) {}\n", fields.join(" ")),
        )
        .unwrap();
        std::fs::write(
            self.pid_dir().join("status"),
            format!("Uid:\t{uid}\t{uid}\t{uid}\t{uid}\n"),
        )
        .unwrap();
    }

    fn cwd(&self, value: &str) {
        let path = self.pid_dir().join("cwd");
        let _ = std::fs::remove_file(&path);
        std::os::unix::fs::symlink(value, path).unwrap();
    }
}

fn row(start_time_ticks: u64, uid: u32) -> ProcessData {
    ProcessData {
        pid: "424242".into(),
        start_time_ticks,
        kernel_uid: Some(uid),
        name: "fixture".into(),
        kind: "System".into(),
        ..Default::default()
    }
}

#[test]
fn procfs_details_refuse_an_owner_change_during_collection() {
    let fixture = Fixture::new();
    let reading = procfs::collect_observed(
        fixture.root.path(),
        &row(100, 1000).target(),
        &CancelToken::new(),
        |phase| {
            if phase == procfs::Census::Files {
                fixture.identity(100, 2000);
            }
        },
    );
    assert_eq!(reading, Reading::failed(Failure::IdentityChanged));
}
