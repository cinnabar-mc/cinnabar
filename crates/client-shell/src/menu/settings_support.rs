//! Host support-link actions.
use launcher::menu::settings_support::*;
use {super::MenuRuntime, launcher::menu::MenuDialog};

impl MenuRuntime {
    /// Opens the authored confirmation or launches its fixed browser destination.
    pub(super) fn activate_support(&mut self, action: SupportAction) {
        match action {
            SupportAction::EditWebsiteCode => self.edit_website_code(),
            SupportAction::FocusWebsiteCode => {}
            SupportAction::LinkWebsite => self.submit_website_link(),
            SupportAction::Dialog(dialog) => {
                self.nav.dialog = Some(MenuDialog::SettingsSupport(dialog))
            }
            SupportAction::Open(link) => {
                self.nav.dialog = None;
                launcher_host::desktop::open_url(link.url());
            }
            SupportAction::CopyPerformanceReport => {
                self.preferences.performance_report_requested = true
            }
        }
    }

    /// Takes a pressed "Copy performance report" button for the app to answer.
    pub fn take_performance_report_request(&mut self) -> bool {
        std::mem::take(&mut self.preferences.performance_report_requested)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::MenuAction;

    #[test]
    fn copy_performance_report_is_requested_once_per_press() {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        assert!(!menu.take_performance_report_request());
        menu.activate(MenuAction::SettingsSupport(
            SupportAction::CopyPerformanceReport,
        ));
        assert!(menu.take_performance_report_request());
        assert!(!menu.take_performance_report_request());
    }
}
