//! Clipboard adapters for menu fields and shared text editing.

use bevy::prelude::Resource;
use client_ui::ui_runtime::PlatformClipboard;
use std::sync::{Arc, Mutex};
use ui::ChatClipboard;

type ClipboardWriter = Box<dyn FnMut(String) -> bool + Send + Sync>;

/// Clipboard access for text editing and performance reports.
#[derive(Resource)]
pub struct MenuClipboard {
    reader: Box<dyn FnMut(usize) -> Option<String> + Send + Sync>,
    writer_override: Option<Arc<Mutex<ClipboardWriter>>>,
}

impl MenuClipboard {
    /// Uses the supplied bounded reader, and a writer that returns whether the text was copied.
    pub fn with_access(
        reader: impl FnMut(usize) -> Option<String> + Send + Sync + 'static,
        writer: impl FnMut(String) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            reader: Box::new(reader),
            writer_override: Some(Arc::new(Mutex::new(Box::new(writer)))),
        }
    }

    /// A write-only clipboard for the detached copy worker. On iOS the worker stays
    /// busy until UIKit finishes, so at most one mod copy awaits the main queue.
    pub fn background() -> Self {
        Self {
            reader: Box::new(|_| None),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            writer_override: Some(Arc::new(Mutex::new(Box::new(|text| {
                PlatformClipboard.write_text_in_background(text).is_ok()
            })))),
            #[cfg(target_os = "ios")]
            writer_override: Some(Arc::new(Mutex::new(Box::new(|text| {
                dispatch2::run_on_main(|main| copy_ios_text(main, &text))
            })))),
            #[cfg(target_os = "android")]
            writer_override: None,
        }
    }

    /// Uses the independent platform connection for reports, preserving injected writers.
    pub fn report_writer(&self) -> Self {
        if let Some(writer) = &self.writer_override {
            return Self {
                reader: Box::new(|_| None),
                writer_override: Some(Arc::clone(writer)),
            };
        }
        Self::background()
    }

    /// Passes the byte limit to the reader without changing the returned text.
    pub(super) fn read_text_bounded(&mut self, maximum_bytes: usize) -> Option<String> {
        (self.reader)(maximum_bytes)
    }

    /// Copies the full text and returns whether the clipboard accepted it.
    #[must_use]
    pub fn write_text(&mut self, text: String) -> bool {
        match &mut self.writer_override {
            Some(write) => write.lock().is_ok_and(|mut write| write(text)),
            None => PlatformClipboard.write_text(text).is_ok(),
        }
    }

    /// Copies a redacted report even on phones without a text editing clipboard.
    #[must_use]
    pub fn write_performance_report(&mut self, text: String) -> bool {
        self.write_plain_text("Performance report", text)
    }

    /// Copies plain text through the platform writer, including mobile pasteboards.
    pub fn write_plain_text(&mut self, _label: &str, text: String) -> bool {
        #[cfg(target_os = "android")]
        if self.writer_override.is_none() {
            return copy_android_text(_label, &text);
        }
        #[cfg(target_os = "ios")]
        if self.writer_override.is_none() {
            return objc2::MainThreadMarker::new().is_some_and(|main| copy_ios_text(main, &text));
        }
        self.write_text(text)
    }
}

impl Default for MenuClipboard {
    /// Uses the host clipboard and treats read failures as unavailable text.
    fn default() -> Self {
        let mut reader = PlatformClipboard;
        Self {
            reader: Box::new(move |maximum_bytes| {
                reader
                    .read_text_bounded(maximum_bytes)
                    .ok()
                    .flatten()
                    .map(|text| text.to_string())
            }),
            writer_override: None,
        }
    }
}

/// Uses the activity's clipboard without reading the previous selection.
#[cfg(target_os = "android")]
pub(in crate::menu) fn copy_android_text(label: &str, text: &str) -> bool {
    use crate::mobile_input::android::with_activity;
    use jni::objects::JValue;
    with_activity(|env, activity| {
        let label = env.new_string(label)?;
        let text = env.new_string(text)?;
        env.call_method(
            activity,
            "copyPlainText",
            "(Ljava/lang/String;Ljava/lang/String;)Z",
            &[JValue::Object(&label), JValue::Object(&text)],
        )?
        .z()
    })
    .unwrap_or(false)
}

/// Writes without requesting access to the previous pasteboard contents.
#[cfg(target_os = "ios")]
fn copy_ios_text(_main: objc2::MainThreadMarker, text: &str) -> bool {
    use objc2_foundation::NSString;
    use objc2_ui_kit::UIPasteboard;

    let board = UIPasteboard::generalPasteboard();
    // SAFETY: Both report and mod copies use the main thread for this non-atomic
    // setter. UIKit copies the string before the temporary is released.
    unsafe { board.setString(Some(&NSString::from_str(text))) };
    true
}

impl ChatClipboard for MenuClipboard {
    type Error = std::convert::Infallible;

    /// Rejects reader results that exceed the editor's byte limit.
    fn read_text_bounded(
        &mut self,
        maximum_bytes: usize,
    ) -> Result<Option<std::sync::Arc<str>>, Self::Error> {
        Ok(self
            .read_text_bounded(maximum_bytes)
            .filter(|text| text.len() <= maximum_bytes)
            .map(std::sync::Arc::from))
    }
}
