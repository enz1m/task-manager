//! The small icon beside an application's name in the Applications list.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use enzui_widgets::icon::IconSource;
use iced::Element;
use iced::widget::{image, svg};
use serde::{Deserialize, Serialize};

use crate::host_processes::in_flatpak;
use crate::message::Message;

pub(crate) const APP_ICON_SIZE: f32 = 16.0;

pub(crate) const HEADING_ICON_SIZE: f32 = 24.0;

// One lookup serves both icon sizes at up to 2x scale.
const LOOKUP_SIZE: u16 = 48;

const MAX_ICON_BYTES: u64 = 1024 * 1024;

/// An icon file the host sends into the sandbox, which cannot read it.
#[derive(Deserialize, Serialize)]
pub(crate) struct AppIcon {
    pub(crate) svg: bool,
    pub(crate) bytes: Vec<u8>,
}

impl AppIcon {
    pub(crate) fn read(name: &str) -> Option<Self> {
        let path = icon_path(name)?;
        if std::fs::metadata(&path).ok()?.len() > MAX_ICON_BYTES {
            return None;
        }
        Some(Self {
            svg: is_svg(&path),
            bytes: std::fs::read(path).ok()?,
        })
    }

    fn into_source(self) -> IconSource {
        if self.svg {
            svg::Handle::from_memory(self.bytes).into()
        } else {
            image::Handle::from_bytes(self.bytes).into()
        }
    }
}

static HOST_ICONS: Mutex<Vec<(String, AppIcon)>> = Mutex::new(Vec::new());

pub(crate) fn add_host_icons(icons: Vec<(String, AppIcon)>) {
    if let Ok(mut waiting) = HOST_ICONS.lock() {
        waiting.extend(icons);
    }
}

fn is_svg(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
}

fn from_path(path: &Path) -> IconSource {
    if is_svg(path) {
        svg::Handle::from_path(path).into()
    } else {
        image::Handle::from_path(path).into()
    }
}

thread_local! {
    // Cache misses too, so absent icons do not trigger repeated filesystem searches.
    static ICONS: RefCell<HashMap<String, Option<IconSource>>> = RefCell::new(HashMap::new());
}

pub(crate) fn app_icon(name: &str) -> Option<IconSource> {
    ICONS.with_borrow_mut(|icons| {
        if in_flatpak() {
            if let Ok(mut waiting) = HOST_ICONS.lock() {
                for (name, icon) in waiting.drain(..) {
                    icons.insert(name, Some(icon.into_source()));
                }
            }
            return icons.get(name).cloned().flatten();
        }
        if let Some(icon) = icons.get(name) {
            return icon.clone();
        }
        let icon = icon_path(name).map(|path| from_path(&path));
        icons.insert(name.to_owned(), icon.clone());
        icon
    })
}

fn icon_path(name: &str) -> Option<PathBuf> {
    let icon = crate::services::desktop_app_index().icon_for_name(name)?;
    enzui_icons::app_icon::find_app_icon(icon, LOOKUP_SIZE, roots())
}

fn roots() -> &'static [PathBuf] {
    static ROOTS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    ROOTS.get_or_init(|| {
        let mut roots = enzui_icons::app_icon::data_roots();
        // The host worker starts without XDG_DATA_DIRS.
        for dir in crate::services::desktop_app_dirs() {
            if let Some(root) = dir.parent().filter(|root| !roots.iter().any(|r| r == root)) {
                roots.push(root.to_path_buf());
            }
        }
        roots
    })
}

pub(crate) fn app_icon_element<'a>(icon: Option<IconSource>, size: f32) -> Element<'a, Message> {
    icon.unwrap_or_else(|| "app-window".into())
        .into_element(size)
}
