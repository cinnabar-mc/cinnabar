//! Main-queue Core Motion driver for the application's single UIKit scene.
use block2::RcBlock;
use cinnabar::platform_devices::ingress;
use objc2::{
    Encode, Encoding, MainThreadMarker, class, msg_send, rc::Retained, runtime::AnyObject,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};
use objc2_ui_kit::{
    UIApplication, UIInterfaceOrientation, UISceneActivationState, UISceneDidActivateNotification,
    UISceneWillDeactivateNotification, UIWindowScene,
};
use std::{cell::Cell, ptr::NonNull};

/// Both CMRotationRate and CMAcceleration are anonymous C triples of doubles.
#[repr(C)]
#[derive(Clone, Copy)]
struct Triple(f64, f64, f64);
// SAFETY: the layout and encoding match the two Core Motion struct return types.
unsafe impl Encode for Triple {
    const ENCODING: Encoding =
        Encoding::Struct("?", &[Encoding::Double, Encoding::Double, Encoding::Double]);
}
thread_local! {
    static MANAGER: Retained<AnyObject> = {
        // SAFETY: CoreMotion is linked and new returns an owned CMMotionManager.
        unsafe { msg_send![class!(CMMotionManager), new] }
    };
}

/// Registers process-lifetime observers on the main queue, including immediate suspension.
pub(crate) fn install() {
    MANAGER.with(|manager| {
        // SAFETY: this selector returns BOOL on CMMotionManager.
        let available: bool = unsafe { msg_send![&**manager, isDeviceMotionAvailable] };
        ingress::set_platform_gyro_available(available);
    });
    if !ingress::platform_gyro_available() {
        return;
    }
    let center = NSNotificationCenter::defaultCenter();
    let queue = NSOperationQueue::mainQueue();
    // SAFETY: UIKit exports both notification names for the supported OS versions.
    let notifications = unsafe {
        [
            (UISceneDidActivateNotification, true),
            (UISceneWillDeactivateNotification, false),
        ]
    };
    for (name, foreground) in notifications {
        let block = RcBlock::new(move |_: NonNull<NSNotification>| refresh(foreground));
        // SAFETY: the center copies this block and invokes it only on the main queue.
        let _observer = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                Some(&queue),
                &block,
            )
        };
    }
    ingress::set_gyro_driver(request_refresh);
}

/// Bevy may publish demand from a worker, while UIKit and the manager belong to the main queue.
fn request_refresh() {
    let block = RcBlock::new(|| refresh(true));
    // SAFETY: the block captures no thread-local values and the queue copies it.
    unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) }
}

/// Starts one callback stream per active interval and drops its timestamp on suspension.
fn refresh(foreground: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let scene = UIApplication::sharedApplication(mtm)
        .connectedScenes()
        .iter()
        .filter_map(|s| s.downcast::<UIWindowScene>().ok())
        .find(|s| s.activationState() == UISceneActivationState::ForegroundActive);
    MANAGER.with(|manager| {
        let manager = &**manager;
        let Some(scene) = scene.filter(|_| foreground && ingress::platform_gyro_active()) else {
            // SAFETY: stop is idempotent and takes no arguments.
            unsafe {
                let _: () = msg_send![manager, stopDeviceMotionUpdates];
            }
            return;
        };
        // SAFETY: the property returns BOOL and is read on the manager's queue.
        let running: bool = unsafe { msg_send![manager, isDeviceMotionActive] };
        if running {
            return;
        }
        let last = Cell::new(None::<f64>);
        let callback = RcBlock::new(move |motion: *mut AnyObject, _error: *mut AnyObject| {
            if motion.is_null()
                || !ingress::platform_gyro_active()
                || scene.activationState() != UISceneActivationState::ForegroundActive
            {
                return;
            }
            // SAFETY: Core Motion supplies a live CMDeviceMotion for the duration of the block.
            let (timestamp, rate, gravity): (f64, Triple, Triple) = unsafe {
                (
                    msg_send![motion, timestamp],
                    msg_send![motion, rotationRate],
                    msg_send![motion, gravity],
                )
            };
            let Some(previous) = last.replace(Some(timestamp)) else {
                return;
            };
            // The interface turns opposite to UIDeviceOrientation. This API also supports iOS 17.
            #[allow(deprecated)]
            let orientation = match scene.interfaceOrientation() {
                UIInterfaceOrientation::LandscapeRight => 1,
                UIInterfaceOrientation::LandscapeLeft => 3,
                UIInterfaceOrientation::PortraitUpsideDown => 2,
                _ => 0,
            };
            // Core Motion reports down, whereas rest acceleration on Android points up.
            ingress::push_platform_gyro_reading(
                [rate.0, rate.1, rate.2].map(|v| v as f32),
                Some([gravity.0, gravity.1, gravity.2].map(|v| -v as f32)),
                (timestamp - previous) as f32,
                orientation,
            );
        });
        let queue = NSOperationQueue::mainQueue();
        // SAFETY: the manager copies this two-object block and delivers serially on the main queue.
        unsafe {
            let _: () = msg_send![manager, setDeviceMotionUpdateInterval: 0.01_f64];
            let _: () =
                msg_send![manager, startDeviceMotionUpdatesToQueue: &*queue, withHandler: &*callback];
        }
    });
}
