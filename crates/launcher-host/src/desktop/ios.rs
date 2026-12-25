//! UIKit URL handoff. iOS apps cannot start another process, so the shared `open` tool fallback
//! never reaches a browser there.

use block2::RcBlock;
use dispatch2::run_on_main;
use objc2::runtime::Bool;
use objc2_foundation::{NSDictionary, NSString, NSURL};
use objc2_ui_kit::UIApplication;
use std::sync::mpsc;

/// Asks UIKit on the main thread to open `url` and sends whether an app accepted it to `sender`,
/// dropping it unsent when `url` is not one UIKit can parse. A caller waiting for that answer must
/// not be on the main thread, which completes the request.
pub(super) fn request_open(url: &str, sender: mpsc::Sender<bool>) {
    run_on_main(|mtm| {
        let Some(target) = NSURL::URLWithString(&NSString::from_str(url)) else {
            tracing::warn!("UIKit rejected the URL {url}");
            return;
        };
        let handler = RcBlock::new(move |opened: Bool| {
            let _ = sender.send(opened.as_bool());
        });
        // SAFETY: This runs on the main thread with an empty options dictionary.
        unsafe {
            UIApplication::sharedApplication(mtm).openURL_options_completionHandler(
                &target,
                &NSDictionary::new(),
                Some(&handler),
            );
        }
    });
}
