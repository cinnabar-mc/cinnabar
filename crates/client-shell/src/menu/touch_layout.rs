//! Switching, sharing and importing touch layouts from Settings.

use super::{MenuRuntime, input::fields::field_editor};
use launcher::menu::{
    MenuField, MenuScreen,
    flow::MenuInputOwner,
    settings_options::touch_layout::{
        MAX_TOUCH_CODE_BYTES, TouchCodeError, TouchLayoutAction as Action, TouchLayoutPreview,
        TouchLayoutView, TouchSetup,
    },
};
use std::sync::Arc;

/// iOS and the browser share codes by screenshot and typing.
const HAS_CLIPBOARD: bool = !cfg!(any(target_os = "ios", target_arch = "wasm32"));

/// The typed code and the open preview, which changes nothing until applied.
#[derive(Debug)]
pub(super) struct TouchLayoutMenu {
    pub(super) code: ui::ChatEditor,
    pub(super) error: Option<TouchCodeError>,
    pub(super) preview: Option<TouchLayoutPreview>,
    pub(super) copied: bool,
}

impl Default for TouchLayoutMenu {
    fn default() -> Self {
        Self {
            code: field_editor(MenuField::TouchLayoutCode),
            error: None,
            preview: None,
            copied: false,
        }
    }
}

impl TouchLayoutMenu {
    /// Drops any preview without applying it, returning whether one was open.
    pub(super) fn close_preview(&mut self) -> bool {
        self.copied = false;
        self.preview.take().is_some()
    }

    pub(super) fn view(&self) -> TouchLayoutView {
        TouchLayoutView {
            code: self.code.as_str().into(),
            error: self.error,
            preview: self.preview.clone(),
            clipboard: HAS_CLIPBOARD,
            copied: self.copied,
        }
    }
}

impl MenuRuntime {
    /// Runs a layout control while Settings is unobstructed; a preview allows only its own buttons.
    pub(super) fn activate_touch_layout(&mut self, action: Action) {
        if !self.nav.touch_available
            || self.nav.screen != MenuScreen::Settings
            || self.input_owner() != MenuInputOwner::Screen
        {
            return;
        }
        if self.preferences.touch_layout.preview.is_some()
            && !matches!(action, Action::Apply | Action::Copy | Action::ClosePreview)
        {
            return;
        }
        let changed = match action {
            Action::Select(profile) => {
                Arc::make_mut(&mut self.preferences.settings_options).switch_touch_profile(profile)
            }
            Action::Restore => {
                Arc::make_mut(&mut self.preferences.settings_options).restore_touch_setup()
            }
            Action::EnterCode => false,
            Action::Share => {
                self.preferences.touch_layout.copied = false;
                self.preferences.touch_layout.preview = Some(TouchLayoutPreview::Share);
                false
            }
            Action::Paste if HAS_CLIPBOARD => {
                if let Some(code) = read_code().filter(|code| !code.trim().is_empty()) {
                    self.focus_field(MenuField::TouchLayoutCode);
                    self.select_all_text();
                    self.edit_text(code.trim());
                    self.activate_touch_layout(Action::PreviewCode);
                } else {
                    self.preferences.touch_layout.error = Some(TouchCodeError::Invalid);
                }
                false
            }
            Action::PreviewCode => {
                match TouchSetup::from_share_code(self.preferences.touch_layout.code.as_str()) {
                    Ok(setup) => {
                        self.text.field = None;
                        self.preferences.touch_layout.error = None;
                        self.preferences.touch_layout.preview =
                            Some(TouchLayoutPreview::Import(setup));
                    }
                    Err(error) => self.preferences.touch_layout.error = Some(error),
                }
                false
            }
            Action::Copy
                if HAS_CLIPBOARD
                    && self.preferences.touch_layout.preview == Some(TouchLayoutPreview::Share) =>
            {
                self.preferences.touch_layout.copied =
                    copy_code(self.preferences.settings_options.touch_setup().share_code());
                false
            }
            Action::Apply => {
                if let Some(TouchLayoutPreview::Import(setup)) =
                    self.preferences.touch_layout.preview.take()
                {
                    Arc::make_mut(&mut self.preferences.settings_options)
                        .apply_shared_touch_setup(setup)
                } else {
                    false
                }
            }
            Action::ClosePreview => {
                self.preferences.touch_layout.close_preview();
                false
            }
            _ => false,
        };
        if changed {
            self.preferences.settings_dirty = true;
            self.preferences.settings_apply = true;
        }
    }
}

#[cfg(not(target_os = "android"))]
fn read_code() -> Option<String> {
    use ui::ChatClipboard;
    client_ui::ui_runtime::PlatformClipboard
        .read_text_bounded(MAX_TOUCH_CODE_BYTES)
        .ok()
        .flatten()
        .map(|code| code.to_string())
}

#[cfg(not(target_os = "android"))]
fn copy_code(code: String) -> bool {
    client_ui::ui_runtime::PlatformClipboard
        .write_text(code)
        .is_ok()
}

#[cfg(target_os = "android")]
fn read_code() -> Option<String> {
    use crate::mobile_input::android::with_activity;
    use jni::objects::{JString, JValue};
    with_activity(|env, activity| {
        let value = env
            .call_method(
                activity,
                "readTouchLayoutCode",
                "(I)Ljava/lang/String;",
                &[JValue::Int(MAX_TOUCH_CODE_BYTES as i32)],
            )?
            .l()?;
        if value.is_null() {
            return Ok(None);
        }
        let value = env
            .get_string(&JString::from(value))?
            .to_string_lossy()
            .into_owned();
        Ok((value.len() <= MAX_TOUCH_CODE_BYTES).then_some(value))
    })
    .ok()
    .flatten()
}

#[cfg(target_os = "android")]
fn copy_code(code: String) -> bool {
    use crate::mobile_input::android::with_activity;
    use jni::objects::JValue;
    with_activity(|env, activity| {
        let code = env.new_string(code)?;
        env.call_method(
            activity,
            "copyTouchLayoutCode",
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&code)],
        )?
        .z()
    })
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::{MenuAction, settings_options::touch_layout::TouchProfile};
    use std::time::Duration;

    fn touch_settings() -> MenuRuntime {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.nav.touch_available = true;
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        menu
    }

    fn activate(menu: &mut MenuRuntime, action: Action) {
        menu.activate(MenuAction::TouchLayout(action));
    }

    #[test]
    fn shared_layout_requires_apply_and_can_be_restored() {
        let mut menu = touch_settings();
        let previous = menu.preferences.settings_options.touch_setup();
        let mut source = launcher::menu::settings_options::SettingsOptions::default();
        source.switch_touch_profile(TouchProfile::Bridging);

        activate(&mut menu, Action::EnterCode);
        menu.edit_text(&source.touch_setup().share_code());
        activate(&mut menu, Action::PreviewCode);
        assert!(matches!(
            menu.view().touch_layout_preview(),
            Some(TouchLayoutPreview::Import(_))
        ));
        assert_eq!(menu.preferences.settings_options.touch_setup(), previous);
        activate(&mut menu, Action::ClosePreview);
        assert_eq!(menu.preferences.settings_options.touch_setup(), previous);

        activate(&mut menu, Action::PreviewCode);
        activate(&mut menu, Action::Apply);
        assert_ne!(menu.preferences.settings_options.touch_setup(), previous);
        assert!(menu.preferences.settings_dirty && menu.preferences.settings_apply);
        activate(&mut menu, Action::Restore);
        assert_eq!(menu.preferences.settings_options.touch_setup(), previous);
    }

    /// A preview must not hide the approval popup, and Back must answer the popup first.
    #[test]
    fn a_join_request_covers_the_layout_preview_until_answered() {
        let mut menu = touch_settings();
        activate(&mut menu, Action::Share);
        assert!(menu.view().touch_layout_preview().is_some());

        menu.push_join_request(7, "Alex".into(), Duration::ZERO);
        let view = menu.view();
        assert_eq!(view.join_request_prompt(), Some("Alex"));
        assert_eq!(view.touch_layout_preview(), None);
        assert_eq!(
            menu.focus_actions(),
            [
                MenuAction::JoinRequest(true),
                MenuAction::JoinRequest(false)
            ]
        );
        activate(&mut menu, Action::ClosePreview);
        menu.go_back_from_input();
        assert_eq!(menu.take_join_reply(), Some((7, false)));

        assert!(menu.view().touch_layout_preview().is_some());
        menu.go_back_from_input();
        assert_eq!(menu.view().touch_layout_preview(), None);
        assert_eq!(menu.screen(), MenuScreen::Settings);
    }

    /// The editor keeps its draft open beneath the popup but gives up input until it is answered.
    #[test]
    fn a_join_request_suspends_the_layout_editor() {
        let mut menu = touch_settings();
        menu.activate(MenuAction::EditTouchControls);
        assert!(menu.touch_editor_active());

        menu.push_join_request(7, "Alex".into(), Duration::ZERO);
        assert!(!menu.touch_editor_active());
        let view = menu.view();
        assert_eq!(view.join_request_prompt(), Some("Alex"));
        assert!(view.touch_editor_open && !view.touch_editor_uncovered());

        menu.activate(MenuAction::JoinRequest(true));
        assert_eq!(menu.take_join_reply(), Some((7, true)));
        assert!(menu.touch_editor_active() && menu.view().touch_editor_uncovered());
    }
}
