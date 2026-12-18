use super::{MenuRuntime, input::fields::field_editor};
use launcher::menu::{
    MenuField, MenuScreen,
    settings_options::touch_layout::{
        MAX_TOUCH_CODE_BYTES, TouchCodeError, TouchLayoutAction as Action, TouchLayoutPreview,
        TouchLayoutView, TouchSetup,
    },
};
use std::sync::Arc;

const HAS_CLIPBOARD: bool = !cfg!(any(target_os = "ios", target_arch = "wasm32"));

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
    pub(super) fn activate_touch_layout(&mut self, action: Action) {
        if !self.touch_available || self.screen != MenuScreen::Settings || self.dialog.is_some() {
            return;
        }
        if self.touch_layout.preview.is_some()
            && !matches!(action, Action::Apply | Action::Copy | Action::ClosePreview)
        {
            return;
        }
        let changed = match action {
            Action::Select(profile) => {
                Arc::make_mut(&mut self.settings_options).switch_touch_profile(profile)
            }
            Action::Restore => Arc::make_mut(&mut self.settings_options).restore_touch_setup(),
            Action::EnterCode => false,
            Action::Share => {
                self.touch_layout.copied = false;
                self.touch_layout.preview = Some(TouchLayoutPreview::Share);
                false
            }
            Action::Paste if HAS_CLIPBOARD => {
                if let Some(code) = read_code().filter(|code| !code.trim().is_empty()) {
                    self.focus_field(MenuField::TouchLayoutCode);
                    self.select_all_text();
                    self.edit_text(code.trim());
                    self.activate_touch_layout(Action::PreviewCode);
                } else {
                    self.touch_layout.error = Some(TouchCodeError::Invalid);
                }
                false
            }
            Action::PreviewCode => {
                match TouchSetup::from_share_code(self.touch_layout.code.as_str()) {
                    Ok(setup) => {
                        self.field = None;
                        self.touch_layout.error = None;
                        self.touch_layout.preview = Some(TouchLayoutPreview::Import(setup));
                    }
                    Err(error) => self.touch_layout.error = Some(error),
                }
                false
            }
            Action::Copy
                if HAS_CLIPBOARD
                    && self.touch_layout.preview == Some(TouchLayoutPreview::Share) =>
            {
                self.touch_layout.copied =
                    copy_code(self.settings_options.touch_setup().share_code());
                false
            }
            Action::Apply => {
                if let Some(TouchLayoutPreview::Import(setup)) = self.touch_layout.preview.take() {
                    Arc::make_mut(&mut self.settings_options).apply_shared_touch_setup(setup)
                } else {
                    false
                }
            }
            Action::ClosePreview => {
                self.touch_layout.preview = None;
                self.touch_layout.copied = false;
                false
            }
            _ => false,
        };
        if changed {
            self.settings_dirty = true;
            self.settings_apply = true;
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

    #[test]
    fn shared_layout_requires_apply_and_can_be_restored() {
        let mut menu = MenuRuntime::new(true, 2, "Player".into());
        menu.touch_available = true;
        menu.activate(MenuAction::Navigate(MenuScreen::Settings));
        let previous = menu.settings_options.touch_setup();
        let mut source = launcher::menu::settings_options::SettingsOptions::default();
        source.switch_touch_profile(TouchProfile::Bridging);
        let activate =
            |menu: &mut MenuRuntime, action| menu.activate(MenuAction::TouchLayout(action));

        activate(&mut menu, Action::EnterCode);
        menu.edit_text(&source.touch_setup().share_code());
        activate(&mut menu, Action::PreviewCode);
        assert!(matches!(
            menu.view().touch_layout.preview,
            Some(TouchLayoutPreview::Import(_))
        ));
        assert_eq!(menu.settings_options.touch_setup(), previous);
        activate(&mut menu, Action::ClosePreview);
        assert_eq!(menu.settings_options.touch_setup(), previous);

        activate(&mut menu, Action::PreviewCode);
        activate(&mut menu, Action::Apply);
        assert_ne!(menu.settings_options.touch_setup(), previous);
        assert!(menu.settings_dirty && menu.settings_apply);
        activate(&mut menu, Action::Restore);
        assert_eq!(menu.settings_options.touch_setup(), previous);
    }
}
