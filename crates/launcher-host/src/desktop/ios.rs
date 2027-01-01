//! UIKit URL handoff and the Files picker. iOS apps cannot start another process, so the shared
//! `open` tool and dialog fallbacks never reach anything there.

use block2::RcBlock;
use dispatch2::run_on_main;
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, ffi, msg_send,
    rc::Retained,
    runtime::{Bool, NSObjectProtocol, ProtocolObject},
};
use objc2_foundation::{NSArray, NSDictionary, NSObject, NSString, NSURL};
use objc2_ui_kit::{
    UIApplication, UIDocumentPickerDelegate, UIDocumentPickerViewController, UIWindowScene,
};
use objc2_uniform_type_identifiers::UTTypeItem;
use std::{path::PathBuf, sync::mpsc};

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

define_class!(
    // SAFETY: UIKit calls the delegate on the main thread, and NSObject has no subclassing rules.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "CinnabarFilePickerDelegate"]
    #[ivars = mpsc::Sender<Vec<PathBuf>>]
    struct FilePickerDelegate;

    // SAFETY: The superclass, NSObject, implements the protocol.
    unsafe impl NSObjectProtocol for FilePickerDelegate {}
    // SAFETY: Each method below has the signature UIKit declares for its selector.
    unsafe impl UIDocumentPickerDelegate for FilePickerDelegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn picked(&self, _picker: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            let paths = urls.iter().filter_map(|url| url.to_file_path()).collect();
            let _ = self.ivars().send(paths);
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn cancelled(&self, _picker: &UIDocumentPickerViewController) {
            let _ = self.ivars().send(Vec::new());
        }
    }
);

/// Shows the Files picker over the game. Returns private copies of the chosen files, empty on
/// cancellation, or `None` when it can't be shown; blocks only the calling worker.
pub(super) fn pick_files(multiple: bool) -> Option<Vec<PathBuf>> {
    let (chosen, received) = mpsc::channel();
    run_on_main(move |mtm| show_picker(mtm, multiple, chosen))
        .then(|| received.recv().unwrap_or_default())
}

fn show_picker(mtm: MainThreadMarker, multiple: bool, chosen: mpsc::Sender<Vec<PathBuf>>) -> bool {
    let Some(mut top) = UIApplication::sharedApplication(mtm)
        .connectedScenes()
        .iter()
        .filter_map(|scene| scene.downcast::<UIWindowScene>().ok())
        .find_map(|scene| scene.keyWindow())
        .and_then(|window| window.rootViewController())
    else {
        return false;
    };
    while let Some(presented) = top.presentedViewController() {
        top = presented;
    }
    // iOS has no type for most of the extensions we import and would gray those files out, so it
    // offers every file and the caller checks the names.
    // SAFETY: UTTypeItem is a constant that the framework initializes when it loads.
    let types = NSArray::from_slice(&[unsafe { UTTypeItem }]);
    let picker = UIDocumentPickerViewController::initForOpeningContentTypes_asCopy(
        UIDocumentPickerViewController::alloc(mtm),
        &types,
        true,
    );
    picker.setAllowsMultipleSelection(multiple);
    picker.setShouldShowFileExtensions(true);
    let delegate = FilePickerDelegate::alloc(mtm).set_ivars(chosen);
    // SAFETY: NSObject's init has this signature.
    let delegate: Retained<FilePickerDelegate> = unsafe { msg_send![super(delegate), init] };
    picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    static OWNER: u8 = 0;
    // The picker holds its delegate weakly. Owned by the picker, it also ends the caller's wait
    // when iOS removes the picker without telling anyone.
    // SAFETY: Both objects are alive, and the key is a static that nothing else uses.
    unsafe {
        ffi::objc_setAssociatedObject(
            Retained::as_ptr(&picker).cast_mut().cast(),
            (&raw const OWNER).cast(),
            Retained::as_ptr(&delegate).cast_mut().cast(),
            ffi::OBJC_ASSOCIATION_RETAIN_NONATOMIC,
        );
    }
    top.presentViewController_animated_completion(&picker, true, None);
    true
}
