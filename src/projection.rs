//! Filtering, sorting, and application grouping for cached table projections.

use std::cell::RefCell;
use std::cmp::{Ordering, Reverse};
use std::collections::{BTreeSet, HashMap};

use enzui_core::localization::{Collation, Collator, Locale, LocaleCategory};

use crate::services::{ProcessData, ServiceData};
use crate::table::RowShape;

#[derive(Clone, Copy)]
struct TotalF64(f64);

impl PartialEq for TotalF64 {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for TotalF64 {}

impl PartialOrd for TotalF64 {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for TotalF64 {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

fn contains_normalized(haystack: &str, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    if haystack.is_ascii() {
        if !query.is_ascii() || query.len() > haystack.len() {
            return false;
        }
        thread_local! {
            static SCRATCH: RefCell<String> = const { RefCell::new(String::new()) };
        }
        return SCRATCH.with(|buf| {
            let mut scratch = buf.borrow_mut();
            scratch.clear();
            scratch.push_str(haystack);
            scratch.make_ascii_lowercase();
            scratch.contains(query)
        });
    }
    enzui_core::palette::normalize(haystack).contains(query)
}

pub(crate) fn process_matches(p: &ProcessData, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    p.application_name
        .as_deref()
        .is_some_and(|name| contains_normalized(name, query))
        || contains_normalized(&p.name, query)
        || p.pid.contains(query)
        || contains_normalized(&p.user, query)
}

pub(crate) fn service_matches(s: &ServiceData, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    contains_normalized(&s.name, query)
        || contains_normalized(&s.description, query)
        || contains_normalized(&s.state, query)
}

pub(crate) fn sort_processes(items: &mut [ProcessData], key: &str, ascending: bool) {
    match key {
        "pid" => sort_by_numeric(items, ascending, |item| numeric_text(&item.pid)),
        "cpu" => sort_by_numeric(items, ascending, |item| numeric_text(&item.cpu)),
        "memory" | "rss" => sort_by_numeric(items, ascending, |item| memory_text(&item.rss)),
        "mem_percent" => sort_by_numeric(items, ascending, |item| numeric_text(&item.memory)),
        "user" => with_natural_collator(|compare_text| {
            sort_with_direction(items, ascending, |left, right| {
                compare_text(&left.user, &right.user)
            });
        }),
        "state" => with_natural_collator(|compare_text| {
            sort_with_direction(items, ascending, |left, right| {
                compare_text(&left.state, &right.state)
            });
        }),
        _ => with_natural_collator(|compare_text| {
            sort_with_direction(items, ascending, |left, right| {
                compare_text(&left.name, &right.name)
            });
        }),
    }
}

pub(crate) fn sort_services(items: &mut [ServiceData], key: &str, ascending: bool) {
    with_natural_collator(|compare_text| match key {
        "load" => sort_with_direction(items, ascending, |left, right| {
            compare_text(&left.load, &right.load)
        }),
        "state" => sort_with_direction(items, ascending, |left, right| {
            compare_text(&left.state, &right.state)
        }),
        "sub_state" => sort_with_direction(items, ascending, |left, right| {
            compare_text(&left.sub_state, &right.sub_state)
        }),
        "description" => sort_with_direction(items, ascending, |left, right| {
            compare_text(&left.description, &right.description)
        }),
        _ => sort_with_direction(items, ascending, |left, right| {
            compare_text(&left.name, &right.name)
        }),
    });
}

fn sort_by_numeric<T>(items: &mut [T], ascending: bool, value: impl Fn(&T) -> f64) {
    if ascending {
        items.sort_by_cached_key(|item| TotalF64(value(item)));
    } else {
        items.sort_by_cached_key(|item| Reverse(TotalF64(value(item))));
    }
}

fn sort_with_direction<T>(
    items: &mut [T],
    ascending: bool,
    mut compare: impl FnMut(&T, &T) -> Ordering,
) {
    items.sort_by(|left, right| {
        let ordering = compare(left, right);
        if ascending {
            ordering
        } else {
            ordering.reverse()
        }
    });
}

pub(crate) fn default_process_sort_ascending(key: &str) -> bool {
    !matches!(key, "pid" | "cpu" | "memory" | "rss" | "mem_percent")
}

pub(crate) fn default_service_sort_ascending(_key: &str) -> bool {
    true
}

// Group after filtering, so searches expand only matching members and totals reflect them.
pub(crate) fn group_applications(
    items: Vec<ProcessData>,
    expanded: &BTreeSet<String>,
    expand_all: bool,
    key: &str,
    ascending: bool,
) -> (Vec<ProcessData>, Vec<RowShape>) {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for item in &items {
        *counts
            .entry(item.application_name.as_deref().unwrap_or(&item.name))
            .or_default() += 1;
    }
    let grouped: BTreeSet<String> = counts
        .into_iter()
        .filter(|(_, count)| *count > 1)
        .map(|(name, _)| name.to_owned())
        .collect();
    if grouped.is_empty() {
        let shapes = vec![RowShape::Process { member: false }; items.len()];
        return (items, shapes);
    }
    let mut members: HashMap<String, Vec<ProcessData>> = HashMap::new();
    let mut top = Vec::with_capacity(items.len());
    for item in items {
        let application = item.application_name.as_ref().unwrap_or(&item.name);
        if grouped.contains(application) {
            members.entry(application.clone()).or_default().push(item);
        } else {
            top.push(item);
        }
    }
    top.extend(members.values().map(|group| group_row(group)));
    sort_processes(&mut top, key, ascending);
    let mut rows = Vec::with_capacity(top.len());
    let mut shapes = Vec::with_capacity(top.len());
    for row in top {
        let group = if row.pid.is_empty() {
            members.remove(&row.name)
        } else {
            None
        };
        let Some(group) = group else {
            rows.push(row);
            shapes.push(RowShape::Process { member: false });
            continue;
        };
        let open = expand_all || expanded.contains(&row.name);
        shapes.push(RowShape::Group {
            name: row.name.clone(),
            members: group.clone(),
            expanded: open,
        });
        rows.push(row);
        if open {
            shapes.extend(std::iter::repeat_n(
                RowShape::Process { member: true },
                group.len(),
            ));
            rows.extend(group);
        }
    }
    (rows, shapes)
}

// Aggregate rows have no process identity and must never become action targets.
fn group_row(members: &[ProcessData]) -> ProcessData {
    let first = &members[0];
    let mut known_cpu = members
        .iter()
        .filter(|process| !matches!(process.cpu.trim(), "" | "—"))
        .map(|process| numeric_text(&process.cpu))
        .peekable();
    let cpu = if known_cpu.peek().is_none() {
        "—".to_owned()
    } else {
        format!("{:.1}%", known_cpu.sum::<f64>())
    };
    let exact_rss = members
        .iter()
        .try_fold(0u64, |total, p| total.checked_add(p.rss_kib?));
    let memory: f64 = members.iter().map(|p| numeric_text(&p.memory)).sum();
    let user = if members.iter().all(|p| p.user == first.user) {
        first.user.clone()
    } else {
        "—".to_owned()
    };
    let state = members
        .iter()
        .find(|p| p.state.eq_ignore_ascii_case("running"))
        .unwrap_or(first)
        .state
        .clone();
    ProcessData {
        name: first
            .application_name
            .clone()
            .unwrap_or_else(|| first.name.clone()),
        action_allowed: members.iter().any(|p| p.action_allowed),
        cpu,
        memory: format!("{memory:.1}%"),
        rss: exact_rss.map_or_else(
            || {
                let rss: f64 = members.iter().map(|p| memory_text(&p.rss)).sum();
                crate::i18n::message(
                    "tm-rss-1-mib-2c9d03",
                    &[(
                        "arg0",
                        crate::i18n::argument(&crate::i18n::number_text(format!("{rss:.1}"))),
                    )],
                )
            },
            crate::services::format_mib,
        ),
        user,
        state,
        kind: first.kind.clone(),
        ..ProcessData::default()
    }
}

fn with_natural_collator<R>(f: impl FnOnce(&dyn Fn(&str, &str) -> Ordering) -> R) -> R {
    thread_local! {
        static CACHE: RefCell<Option<(Locale, Option<Collator>)>> = const { RefCell::new(None) };
    }
    let locale = enzui_core::localization::current().locale_for(LocaleCategory::Collate);
    CACHE.with(|cache| {
        let mut slot = cache.borrow_mut();
        let needs_init = slot
            .as_ref()
            .is_none_or(|(cached_locale, _)| cached_locale != &locale);
        if needs_init {
            let collator = locale.collator(Collation::NATURAL).ok();
            *slot = Some((locale, collator));
        }
        let collator = slot.as_ref().and_then(|(_, collator)| collator.as_ref());
        let compare = |left: &str, right: &str| {
            collator.map_or_else(|| left.cmp(right), |collator| collator.compare(left, right))
        };
        f(&compare)
    })
}

fn numeric_text(value: &str) -> f64 {
    value
        .trim()
        .trim_end_matches('%')
        .parse::<f64>()
        .unwrap_or(0.0)
}

fn memory_text(value: &str) -> f64 {
    let mut parts = value.split_whitespace();
    let amount = parts
        .next()
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.0);
    match parts.next().unwrap_or_default() {
        "GiB" => amount * 1024.0,
        "MiB" => amount,
        "KiB" => amount / 1024.0,
        _ => amount,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_normalized_matches_palette_normalize_across_ascii_and_unicode() {
        let cases = [
            ("systemd-journald", "journal"),
            ("Firefox", "FIRE"),
            ("worker_12", ""),
            ("short", "longer-query"),
            ("ascii-only", "café"),
            ("Café Manager", "cafe"),
            ("Straße-daemon", "strasse"),
            ("ΟΔΟΣ", "οδος"),
        ];
        for (haystack, raw_query) in cases {
            let query = enzui_core::palette::normalize(raw_query);
            assert_eq!(
                contains_normalized(haystack, &query),
                enzui_core::palette::normalize(haystack).contains(&query),
                "contains_normalized must match palette::normalize for {haystack:?} / {raw_query:?}"
            );
        }
    }

    #[test]
    fn application_cpu_totals_keep_the_sign_of_negative_zero() {
        let processes = [
            ProcessData {
                cpu: "-0.0%".into(),
                ..ProcessData::default()
            },
            ProcessData {
                cpu: "—".into(),
                ..ProcessData::default()
            },
        ];
        assert_eq!(group_row(&processes).cpu, "-0.0%");
        assert_eq!(group_row(&processes[1..]).cpu, "—");
    }

    #[test]
    fn service_sort_matches_a_fresh_collator_when_locale_changes() {
        use enzui_core::localization::{CatalogBuilder, Localizer};

        let services: Vec<_> = [
            ("worker10", "loaded", "active", "running", "État"),
            ("worker2", "loaded", "failed", "failed", "Ärger"),
            ("worker1", "masked", "inactive", "dead", "Zebra"),
            ("worker3", "loaded", "active", "running", "Ärger"),
        ]
        .into_iter()
        .map(|(name, load, state, sub_state, description)| ServiceData {
            name: name.into(),
            load: load.into(),
            state: state.into(),
            sub_state: sub_state.into(),
            description: description.into(),
            ..ServiceData::default()
        })
        .collect();

        let localizer = Localizer::new(
            CatalogBuilder::new().build(),
            vec![Locale::default()],
            Locale::default(),
        );
        for tag in ["de", "sv", "de"] {
            let locale: Locale = tag.parse().expect("fixture locale");
            localizer.select(vec![locale.clone()]);
            localizer.scope(|| {
                let collator = locale
                    .collator(Collation::NATURAL)
                    .expect("fixture collator");
                fn field<'a>(service: &'a ServiceData, column: &str) -> &'a str {
                    match column {
                        "load" => &service.load,
                        "state" => &service.state,
                        "sub_state" => &service.sub_state,
                        "description" => &service.description,
                        _ => &service.name,
                    }
                }
                for column in ["name", "load", "state", "sub_state", "description"] {
                    for ascending in [true, false] {
                        let mut expected = services.clone();
                        expected.sort_by(|left, right| {
                            let order = collator.compare(field(left, column), field(right, column));
                            if ascending { order } else { order.reverse() }
                        });
                        let mut actual = services.clone();
                        sort_services(&mut actual, column, ascending);
                        assert_eq!(
                            actual
                                .iter()
                                .map(|row| row.name.as_str())
                                .collect::<Vec<_>>(),
                            expected
                                .iter()
                                .map(|row| row.name.as_str())
                                .collect::<Vec<_>>(),
                            "{tag} {column} ascending={ascending}"
                        );
                    }
                }
            });
        }
    }

    #[test]
    fn sort_processes_matches_reference_order_for_every_column() {
        let base = vec![
            ProcessData {
                pid: "42".into(),
                name: "worker10".into(),
                cpu: "12.5%".into(),
                rss: "1.5 GiB".into(),
                memory: "4.2%".into(),
                user: "alice".into(),
                state: "Running".into(),
                ..ProcessData::default()
            },
            ProcessData {
                pid: "7".into(),
                name: "worker2".into(),
                cpu: "—".into(),
                rss: "512.0 KiB".into(),
                memory: "0.1%".into(),
                user: "root".into(),
                state: "Sleeping".into(),
                ..ProcessData::default()
            },
            ProcessData {
                pid: "100".into(),
                name: "Alpha".into(),
                cpu: "12.5%".into(),
                rss: "256.0 MiB".into(),
                memory: "1.0%".into(),
                user: "bob".into(),
                state: "Running".into(),
                ..ProcessData::default()
            },
        ];
        let collator = enzui_core::localization::current()
            .locale_for(LocaleCategory::Collate)
            .collator(Collation::NATURAL)
            .ok();
        let compare_text = |l: &str, r: &str| {
            collator
                .as_ref()
                .map_or_else(|| l.cmp(r), |c| c.compare(l, r))
        };
        for key in [
            "name",
            "pid",
            "cpu",
            "rss",
            "memory",
            "mem_percent",
            "user",
            "state",
        ] {
            for ascending in [true, false] {
                let mut actual = base.clone();
                sort_processes(&mut actual, key, ascending);
                let mut expected = base.clone();
                expected.sort_by(|left, right| {
                    let ord = match key {
                        "name" => compare_text(&left.name, &right.name),
                        "pid" => numeric_text(&left.pid).total_cmp(&numeric_text(&right.pid)),
                        "cpu" => numeric_text(&left.cpu).total_cmp(&numeric_text(&right.cpu)),
                        "memory" | "rss" => {
                            memory_text(&left.rss).total_cmp(&memory_text(&right.rss))
                        }
                        "mem_percent" => {
                            numeric_text(&left.memory).total_cmp(&numeric_text(&right.memory))
                        }
                        "user" => compare_text(&left.user, &right.user),
                        "state" => compare_text(&left.state, &right.state),
                        _ => compare_text(&left.name, &right.name),
                    };
                    if ascending { ord } else { ord.reverse() }
                });
                let actual_pids: Vec<_> = actual.iter().map(|p| p.pid.as_str()).collect();
                let expected_pids: Vec<_> = expected.iter().map(|p| p.pid.as_str()).collect();
                assert_eq!(
                    actual_pids, expected_pids,
                    "sort order must match for key={key} ascending={ascending}"
                );
            }
        }
    }
}
