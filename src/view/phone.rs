//! Phone-only view code: the shell (large title, resource chips, bottom navigation bar) and the
//! process / service pages.

use enzui_theme::EnzTheme;
use iced::widget::{column, container, row};
use iced::{Alignment, Element, Length};

use crate::message::Message;
use crate::model::{Model, Page};
use crate::view::{inspector, table};

/// Phone layout: a large title, the resources as chips (the desktop sidebar), the page, and the
/// three sections in a bottom navigation bar
pub(super) fn shell<'a>(model: &'a Model, theme: &'a EnzTheme) -> Element<'a, Message> {
    use enzui_widgets::phone::{NavItem, enz_chip_bar, enz_header_button, enz_large_title, enz_phone_frame};
    let titles = ["Performance", "Processes", "Services"];
    let current = super::shell::switcher_index(model.active);
    let details = model.inspector_open && model.active.has_searchable_list();
    let mut header = iced::widget::column![enz_large_title(
        crate::i18n::display(titles[current]),
        vec![enz_header_button("refresh-cw", Message::Refresh)],
    )];
    if model.active.has_sidebar() {
        let chips = model
            .sidebar_resources()
            .into_iter()
            .map(|r| {
                let on = r.id == model.selected_resource_id;
                (r.name.clone(), on, Message::SelectResource(r.id.clone()))
            })
            .collect();
        header = header.push(enz_chip_bar(chips));
    }
    if model.active.has_searchable_list() && !details {
        header = header.push(container(super::shell::titlebar_search(model, theme)).padding([4, 16]).width(Length::Fill));
    }
    let content: Element<'a, Message> = enzui_widgets::responsive::enz_responsive(move |size| {
        Element::from(container(super::collection::page(model, theme, size.width)).padding([0, 4]))
    })
    .into();
    let pages = [Page::Performance, Page::Processes, Page::Services];
    let icons = ["activity", "list-tree", "settings"];
    let sections = if crate::model::phone_has_services() { 3 } else { 2 };
    let items: Vec<NavItem<Message>> = (0..sections)
        .map(|i| NavItem::new(icons[i], crate::i18n::display(titles[i]), current == i, Message::SelectPage(pages[i])))
        .collect();
    // a details page has its own header (with Back); the sections swipe; the bar is solid or
    // floating as Settings says
    // (the process table has its own viewport, so with a floating bar the page ends above it)
    let body = enzui_widgets::phone::enz_nav_frame_above_bar(content, items);
    enz_phone_frame((!details).then(|| header.into()), body, None)
}

/// Phone: the list fills the page (the title is the app's large title); tapping a row opens its
/// details as a page of their own, with Back
pub(super) fn page<'a>(model: &'a Model, theme: &'a EnzTheme) -> Element<'a, Message> {
    let sp = &theme.spacing;
    if model.inspector_open {
        let title = if model.active == Page::Services { "Service" } else { "Process" };
        return column![
            enzui_widgets::phone::enz_page_header(crate::i18n::display(title), Some(Message::CloseInspector), vec![]),
            container(inspector::view(model, theme)).padding([0, 12]).width(Length::Fill).height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    }
    let mut col = column![
        row![iced::widget::Space::new().width(Length::Fill), super::page::filter_button(model)].padding([0, 12]).align_y(Alignment::Center),
    ];
    if model.active_list_fabricated() {
        col = col.push(super::page::fallback_banner(model.active));
    }
    col = col.push(container(table::view(model, theme)).width(Length::Fill).height(Length::Fill));
    if matches!(model.active, Page::Apps | Page::Processes) {
        col = col.push(container(super::page::summary_bar(model, theme)).padding([0, 8]));
    }
    col.spacing(sp.sm()).padding(iced::Padding::ZERO.bottom(sp.sm())).width(Length::Fill).height(Length::Fill).into()
}
