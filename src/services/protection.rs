//! Which services have to stay as they are, and why.

use super::service_request;
use enzui_core::cancellation::CancelToken;
use enzui_services::process_transport;
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The desktop's own service helper. Settings refuses the same services through it.
pub(crate) const HELPER: &str = "/usr/lib/enzimos-desktop/enzimos-services";
const REFRESH: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protection {
    SignIn,
    Network,
    Updates,
    Recovery,
    System,
}

impl Protection {
    pub(crate) fn parse(code: &str) -> Option<Self> {
        Some(match code {
            "sign-in" => Self::SignIn,
            "network" => Self::Network,
            "updates" => Self::Updates,
            "recovery" => Self::Recovery,
            "system" => Self::System,
            _ => return None,
        })
    }
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::SignIn => "This is needed to sign in, so it can't be changed.",
            Self::Network => "The network needs this, so it can't be changed.",
            Self::Updates => "Updates need this, so it can't be changed.",
            Self::Recovery => "Recovery needs this, so it can't be changed.",
            Self::System => "The system needs this, so it can't be changed.",
        }
    }
}

/// The list for desktops without the helper. A name also covers its instances;
/// a trailing `*` covers every name that starts like it.
const WITHOUT_HELPER: [(Protection, &[&str]); 3] = [
    (
        Protection::SignIn,
        &[
            "display-manager",
            "greetd",
            "gdm",
            "gdm3",
            "sddm",
            "lightdm",
            "ly",
            "getty",
            "dbus",
            "dbus-broker",
            "polkit",
            "accounts-daemon",
            "systemd-logind",
            "systemd-user-sessions",
            "systemd-homed",
            "systemd-userdbd",
            "user",
            "user-runtime-dir",
        ],
    ),
    (
        Protection::Network,
        &[
            "NetworkManager*",
            "systemd-networkd*",
            "systemd-resolved*",
            "wpa_supplicant",
            "iwd",
        ],
    ),
    (
        Protection::System,
        &[
            "systemd-*",
            "upower",
            "udisks2",
            "rtkit-daemon",
            "pipewire*",
            "wireplumber",
            "xdg-desktop-portal*",
        ],
    ),
];

pub(crate) fn without_helper(unit: &str) -> Option<Protection> {
    let name = unit.strip_suffix(".service").unwrap_or(unit);
    let name = name.split('@').next().unwrap_or(name);
    WITHOUT_HELPER.iter().find_map(|(reason, rules)| {
        rules
            .iter()
            .any(|rule| match rule.strip_suffix('*') {
                Some(start) => name.starts_with(start),
                None => name == *rule,
            })
            .then_some(*reason)
    })
}

struct Reading {
    at: Instant,
    /// `None` without the helper, or while it has not answered yet.
    units: Option<HashMap<String, Protection>>,
}
static LAST: Mutex<Option<Reading>> = Mutex::new(None);

/// Whether this desktop has no helper. A slow or unclear answer does not count as none.
pub(crate) fn helper_missing(cancel: &CancelToken) -> bool {
    let request =
        service_request("/usr/bin/test", 1024, 1024, Duration::from_secs(4)).args(["-x", HELPER]);
    process_transport::run(request, cancel).is_ok_and(|output| output.status.code() == Some(1))
}

/// Marks the rows that have to stay as they are. Runs on a collection worker.
pub(crate) fn mark(rows: &mut [super::ServiceData], cancel: &CancelToken) {
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    if last
        .as_ref()
        .is_none_or(|reading| reading.at.elapsed() >= REFRESH)
    {
        let read = ask(cancel);
        // One failed read keeps the answer of an earlier one.
        if read.is_some() || last.as_ref().is_none_or(|reading| reading.units.is_none()) {
            *last = Some(Reading {
                at: Instant::now(),
                units: read,
            });
        }
    }
    let Some(units) = last.as_ref().and_then(|reading| reading.units.as_ref()) else {
        return;
    };
    for row in rows {
        row.protection = units.get(&row.name).copied();
        row.action_allowed = row.protection.is_none();
    }
}

fn ask(cancel: &CancelToken) -> Option<HashMap<String, Protection>> {
    let request =
        service_request(HELPER, 256 * 1024, 16 * 1024, Duration::from_secs(4)).args(["protected"]);
    let output = process_transport::run(request, cancel).ok()?;
    if !output.status.success() {
        return None;
    }
    let units: HashMap<String, String> = serde_json::from_slice(&output.stdout).ok()?;
    Some(
        units
            .into_iter()
            .map(|(unit, code)| {
                let reason = Protection::parse(&code).unwrap_or(Protection::System);
                (unit, reason)
            })
            .collect(),
    )
}
