//! Phone-only reducer code: the Back key.

use super::*;

impl App {
    /// Phone Back.
    pub(crate) fn phone_back(&mut self) -> Task<Message> {
        // a context menu / the titlebar menu closes first
        if self.model.menu.is_open() {
            self.model.menu.close();
            return Task::none();
        }
        if self.model.titlebar_menu_open {
            self.model.titlebar_menu_open = false;
            return Task::none();
        }
        // an open confirmation (End task, …) is cancelled first, as Escape / its Cancel
        if self.model.pending_action.is_some() {
            let cancel = ConfirmDialogEvent::Resolved(enzui_core::modal::DismissCause::Escape);
            let generation = self.model.actions.confirmation.as_ref().map(|i| i.generation);
            return self.update(match generation {
                Some(g) => Message::ActionConfirmEvent(g, cancel),
                None => Message::ConfirmEvent(cancel),
            });
        }
        // the Logs / Shortcuts dialogs close like their own close buttons
        match self.model.dialogs.topmost() {
            Some(crate::model::DialogKey::Logs) => return self.update(Message::CloseLogs),
            Some(crate::model::DialogKey::Shortcuts) => {
                return self.update(Message::CloseShortcuts);
            }
            None => {}
        }
        if self.model.inspector_open && self.model.active != Page::Performance {
            self.model.inspector_open = false;
        } else if self.model.active != Page::Performance {
            return self.update(Message::SelectPage(Page::Performance));
        } else {
            // Nothing left to close: leave the app. The live charts redraw every second, so
            // the compositor's "no redraw = nothing to go back to" check would never fire;
            // minimise, which a phone shell takes as going Home.
            return iced::window::latest().and_then(|id| iced::window::minimize(id, true));
        }
        Task::none()
    }
}
