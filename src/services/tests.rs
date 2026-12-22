use super::*;

#[path = "procfs_scan_tests.rs"]
mod procfs_scan_tests;

#[test]
fn process_policy_protects_system_desktop_and_other_users_without_blocking_owned_apps() {
    for (pid, name, owner, caller, allowed) in [
        ("1", "systemd", "root", "alice", false),
        ("4242", "gnome-shell", "alice", "alice", false),
        ("4243", "editor", "bob", "alice", false),
        ("4244", "editor", "alice", "alice", true),
        ("4245", "editor", "bob", "root", true),
    ] {
        assert_eq!(
            process_action_allowed(pid, name, name, owner, "App", caller),
            allowed
        );
    }
    assert!(!process_action_allowed(
        &std::process::id().to_string(),
        "enzim-task-manager",
        "enzim-task-manager",
        "alice",
        "App",
        "alice"
    ));
}
