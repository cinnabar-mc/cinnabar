//! One-shot account linking. No code or response survives leaving this account page.
use super::MenuRuntime;
use bridge::WebsiteLinkStatus as Status;
use crossbeam_channel::{Receiver, TryRecvError};
use launcher::menu::{
    MenuField, MenuScreen, auth::AuthState, settings_sections::SettingSection,
    settings_support::WebsiteLinkView,
};
use launcher_host::account_control::AccountControl;

/// Keeps the editor and reply channel local to a single signed-in account.
pub(super) struct WebsiteLink {
    pub(super) code: ui::ChatEditor,
    identity: Option<(u64, String)>,
    editing: bool,
    submitted: bool,
    pending: Option<Receiver<Status>>,
    result: Option<Status>,
}

impl std::fmt::Debug for WebsiteLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebsiteLink")
            .field("result", &self.result)
            .finish_non_exhaustive()
    }
}

impl Default for WebsiteLink {
    fn default() -> Self {
        Self {
            code: super::input::fields::field_editor(MenuField::WebsiteCode),
            identity: None,
            editing: false,
            submitted: false,
            pending: None,
            result: None,
        }
    }
}

impl WebsiteLink {
    /// Only expose text while the editor is visible. Discard the undo history on submission.
    pub(super) fn view(&self) -> WebsiteLinkView {
        WebsiteLinkView {
            code: self.editing.then(|| self.code.as_str().to_owned()),
            pending: self.submitted || self.pending.is_some(),
            status: self.result.map(|status| match status {
                Status::Linked => "Website account linked.",
                Status::Invalid => "Check the code and try again.",
                Status::Expired => "Code expired. Get a new code on the website.",
                Status::AlreadyLinked => {
                    "An account is already linked. Check Link Xbox on the website."
                }
                Status::RateLimited => "Too many attempts. Reconnect before trying again.",
                Status::Unavailable => {
                    "Could not confirm the link. Check Link Xbox on the website."
                }
            }),
        }
    }
}

impl MenuRuntime {
    /// Linking belongs only to the active signed-in account page.
    fn website_page(&self) -> bool {
        self.nav.visible
            && self.nav.screen == MenuScreen::Settings
            && self.settings_section() == Some(SettingSection::Account)
            && !self.settings_search_active()
            && !self.account_change_pending()
            && matches!(self.current_auth().as_ref(), AuthState::Authenticated)
    }

    /// Accept text focus and submission only while the code editor is shown.
    pub(super) fn website_code_editable(&self) -> bool {
        self.website_page() && self.account.website_link.editing
    }

    /// Start editing only after the core has identified the account shown on screen.
    pub(super) fn edit_website_code(&mut self) {
        if !self.website_page() {
            self.text.field = None;
            return;
        }
        let link = &mut self.account.website_link;
        if link.pending.is_some() || link.submitted {
            self.text.field = None;
            return;
        }
        if link.identity.is_none() {
            self.text.field = None;
            link.result = Some(Status::Unavailable);
            return;
        }
        link.editing = true;
        link.result = None;
        if self.text.field != Some(MenuField::WebsiteCode) {
            self.focus_field(MenuField::WebsiteCode);
        }
    }

    /// Mark one submission for the account controller to deliver on its next update.
    pub(super) fn submit_website_link(&mut self) {
        if !self.website_code_editable() {
            return;
        }
        let link = &mut self.account.website_link;
        if link.code.as_str().trim().is_empty() {
            link.result = Some(Status::Invalid);
            return;
        }
        self.text.field = None;
        link.editing = false;
        link.submitted = true;
        link.result = None;
    }

    /// Lose the draft, undo history and pending response when its page or account service goes away.
    pub(super) fn clear_website_link(&mut self) {
        if self.text.field == Some(MenuField::WebsiteCode) {
            self.text.field = None;
        }
        let link = &mut self.account.website_link;
        if link.identity.is_some() || link.result.is_some() {
            *link = WebsiteLink::default();
        }
    }

    /// A receiver belongs to one attempt. Closing the page or changing accounts retires it.
    pub(super) fn sync_website_link(&mut self, control: &mut dyn AccountControl) {
        if !self.website_page() {
            self.clear_website_link();
            return;
        }
        let generation = control.account_generation();
        let xuid = self.account.control_xuid.as_ref();
        let link = &mut self.account.website_link;
        if link.identity.as_ref().map(|(g, id)| (*g, id)) != generation.zip(xuid) {
            if self.text.field == Some(MenuField::WebsiteCode) {
                self.text.field = None;
            }
            *link = WebsiteLink::default();
            link.identity = generation.zip(xuid.cloned());
        }
        let Some((generation, xuid)) = &link.identity else {
            return;
        };
        if std::mem::take(&mut link.submitted) {
            let code = link.code.as_str().trim().to_owned();
            link.code = super::input::fields::field_editor(MenuField::WebsiteCode);
            link.pending = control.link_website(*generation, xuid.clone(), code);
            if link.pending.is_none() {
                link.result = Some(Status::Unavailable);
            }
        }
        if let Some(receive) = &link.pending {
            let status = match receive.try_recv() {
                Ok(status) => status,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Status::Unavailable,
            };
            link.pending = None;
            link.result = Some(status);
            link.editing = matches!(status, Status::Invalid | Status::Expired);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::{
        MenuAction,
        settings_options::layout::SettingsFilter,
        settings_support::SupportAction,
        view::{MenuFriendCard, MenuRealmCard},
    };
    use launcher_host::account_control::AccountEvent;

    #[derive(Default)]
    struct Control {
        generation: u64,
        attempts: usize,
        reply: Option<crossbeam_channel::Sender<Status>>,
    }

    impl AccountControl for Control {
        fn account_status(&mut self) -> Option<AuthState> {
            Some(AuthState::Authenticated)
        }
        fn account_generation(&mut self) -> Option<u64> {
            Some(self.generation)
        }
        fn realms(&mut self) -> Option<Vec<MenuRealmCard>> {
            None
        }
        fn friends(&mut self) -> Option<Vec<MenuFriendCard>> {
            None
        }
        fn sign_out(&mut self) -> bool {
            false
        }
        fn poll_event(&mut self) -> Option<AccountEvent> {
            None
        }
        fn link_website(
            &mut self,
            generation: u64,
            xuid: String,
            code: String,
        ) -> Option<Receiver<Status>> {
            assert_eq!(generation, self.generation);
            assert_eq!(xuid, "11");
            assert_eq!(code, "ABCD-EFGH");
            self.attempts += 1;
            let (tx, rx) = crossbeam_channel::bounded(1);
            self.reply = Some(tx);
            Some(rx)
        }
    }

    /// Open the Account page against a synthetic authenticated account.
    fn open_account() -> (MenuRuntime, Control) {
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        menu.account.control_auth = Some(AuthState::Authenticated);
        menu.account.control_xuid = Some("11".into());
        menu.enter(MenuScreen::Settings);
        menu.activate_settings_section(SettingSection::Account.definition().index);
        let mut control = Control::default();
        menu.sync_website_link(&mut control);
        (menu, control)
    }

    /// Start a draft against the signed-in account.
    fn setup() -> (MenuRuntime, Control) {
        let (mut menu, control) = open_account();
        menu.activate(MenuAction::SettingsSupport(SupportAction::EditWebsiteCode));
        menu.edit_text("ABCD-EFGH");
        (menu, control)
    }

    #[test]
    fn keyboard_focus_activates_the_button_before_editing() {
        let (mut menu, _) = open_account();
        let button = MenuAction::SettingsSupport(SupportAction::EditWebsiteCode);
        menu.refresh_settings_focus([MenuAction::SearchSettings, button]);
        menu.focus_pointer(MenuAction::SearchSettings);
        menu.move_focus(1);
        assert_eq!(menu.focused_action(), Some(button));
        assert_eq!(menu.view().field, None);
        menu.edit_text("text typed before opening");
        menu.activate_focused();
        assert_eq!(menu.view().field, Some(MenuField::WebsiteCode));
        assert_eq!(menu.view().website_link.code.as_deref(), Some(""));
        menu.edit_text("ABCD-EFGH");
        assert_eq!(menu.view().website_link.code.as_deref(), Some("ABCD-EFGH"));
    }

    #[test]
    fn opening_settings_search_retires_the_draft_and_reply() {
        let (mut menu, _) = setup();
        menu.activate(MenuAction::SearchSettings);
        menu.edit_text(" ");
        assert_eq!(menu.view().website_link.code.as_deref(), Some("ABCD-EFGH"));
        menu.edit_text("volume");
        menu.activate(MenuAction::ClearSettingsSearch);
        assert_eq!(menu.view().website_link, WebsiteLinkView::default());

        for search in [
            MenuAction::SearchSettings,
            MenuAction::SettingsFilter(SettingsFilter::Favorites),
        ] {
            let (mut menu, mut control) = setup();
            menu.submit_website_link();
            menu.sync_website_link(&mut control);
            menu.activate(search);
            if search == MenuAction::SearchSettings {
                menu.edit_text("volume");
            }
            assert!(control.reply.take().unwrap().send(Status::Linked).is_err());
            menu.sync_website_link(&mut control);
            assert_eq!(menu.view().website_link, WebsiteLinkView::default());
        }
    }

    #[test]
    fn waits_for_server_and_clears_the_code_even_on_retry() {
        let (mut menu, mut control) = setup();
        assert_eq!(
            menu.account.website_link.view().code.as_deref(),
            Some("ABCD-EFGH")
        );
        menu.activate(MenuAction::SettingsSupport(SupportAction::LinkWebsite));
        menu.sync_website_link(&mut control);
        menu.submit_website_link();
        menu.sync_website_link(&mut control);
        assert_eq!(control.attempts, 1);
        assert!(menu.account.website_link.view().pending);
        assert!(menu.field_text(MenuField::WebsiteCode).is_empty());
        control.reply.take().unwrap().send(Status::Expired).unwrap();
        menu.sync_website_link(&mut control);
        assert!(
            menu.account
                .website_link
                .view()
                .status
                .unwrap()
                .contains("expired")
        );
        menu.edit_website_code();
        menu.edit_text("ABCD-EFGH");
        menu.submit_website_link();
        menu.sync_website_link(&mut control);
        control.reply.take().unwrap().send(Status::Linked).unwrap();
        menu.sync_website_link(&mut control);
        assert_eq!(menu.account.website_link.result, Some(Status::Linked));
        assert_eq!(control.attempts, 2);
    }

    #[test]
    fn retiring_account_or_leaving_the_page_discards_pending_work() {
        let (mut menu, mut control) = setup();
        menu.submit_website_link();
        control.generation += 1;
        menu.sync_website_link(&mut control);
        assert_eq!(control.attempts, 0);
        assert!(menu.field_text(MenuField::WebsiteCode).is_empty());
        let (mut menu, mut control) = setup();
        menu.submit_website_link();
        menu.sync_website_link(&mut control);
        menu.enter(MenuScreen::Home);
        assert!(control.reply.take().unwrap().send(Status::Linked).is_err());
        assert_eq!(menu.account.website_link.view(), WebsiteLinkView::default());
    }

    #[test]
    fn back_then_reopen_settings_discards_the_website_link_form() {
        for pending in [false, true] {
            let (mut menu, mut control) = setup();
            if pending {
                menu.submit_website_link();
                menu.sync_website_link(&mut control);
            }

            menu.go_back_from_input();
            assert_eq!(menu.scene(), Some(MenuScreen::Home));
            menu.activate(MenuAction::Navigate(MenuScreen::Settings));
            assert_eq!(menu.scene(), Some(MenuScreen::Settings));
            assert_eq!(menu.settings_section(), Some(SettingSection::Account));
            menu.sync_website_link(&mut control);

            assert_eq!(menu.view().website_link, WebsiteLinkView::default());
            if let Some(reply) = control.reply.take() {
                assert!(reply.send(Status::Linked).is_err());
            }
        }
    }
}
