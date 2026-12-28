//! Attach winit's game window to the single application scene declared in the iOS bundle.

use std::{
    cell::RefCell,
    sync::atomic::{AtomicU64, Ordering},
};

use bevy::{
    ecs::system::NonSendMarker,
    prelude::{App, Changed, First, Query, With},
    window::{PrimaryWindow, RawHandleWrapper},
};
use objc2::{
    ClassType, MainThreadOnly, define_class,
    rc::{Retained, Weak},
    runtime::NSObjectProtocol,
};
use objc2_foundation::NSObject;
use objc2_ui_kit::{
    UICoordinateSpace, UIEdgeInsets, UIScene, UISceneConnectionOptions, UISceneDelegate,
    UISceneSession, UIView, UIWindow, UIWindowScene, UIWindowSceneDelegate,
};
use winit::raw_window_handle::RawWindowHandle;

// Even while active, odd after an actual background transition. A round trip is
// observable even when Bevy runs no frames between the two UIKit callbacks.
static SCENE_PHASE: AtomicU64 = AtomicU64::new(0);

/// The current background/foreground transition number for the application scene.
pub fn scene_phase() -> u64 {
    SCENE_PHASE.load(Ordering::Acquire)
}

thread_local! {
    // UIKit and winit can supply their halves in either order, including on reconnection.
    static SCENE: RefCell<Option<ConnectedScene>> = const { RefCell::new(None) };
    static WINDOW: RefCell<Weak<UIWindow>> = RefCell::default();
}

struct ConnectedScene {
    scene: Weak<UIWindowScene>,
    // A frame-created winit window can retain portrait insets after attachment in landscape.
    // UIKit gives a scene-created window the scene's current insets, even while hidden.
    layout_window: Retained<UIWindow>,
}

impl Drop for ConnectedScene {
    fn drop(&mut self) {
        self.layout_window.setWindowScene(None);
    }
}

define_class!(
    // SAFETY: UIKit constructs and calls the delegate on the main thread.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "CinnabarGameSceneDelegate"]
    struct GameSceneDelegate;

    // SAFETY: The superclass, NSObject, implements the protocol.
    unsafe impl NSObjectProtocol for GameSceneDelegate {}
    // SAFETY: Every method of the protocol is optional.
    unsafe impl UIWindowSceneDelegate for GameSceneDelegate {}
    // SAFETY: Each method below has the signature UIKit declares for its selector.
    unsafe impl UISceneDelegate for GameSceneDelegate {
        #[unsafe(method(scene:willConnectToSession:options:))]
        fn connect(
            &self,
            scene: &UIScene,
            _session: &UISceneSession,
            _options: &UISceneConnectionOptions,
        ) {
            if let Some(scene) = scene.downcast_ref::<UIWindowScene>() {
                SCENE.replace(Some(ConnectedScene {
                    scene: Weak::new(scene),
                    layout_window: UIWindow::initWithWindowScene(
                        UIWindow::alloc(self.mtm()),
                        scene,
                    ),
                }));
                attach_window();
            }
        }

        #[unsafe(method(sceneDidEnterBackground:))]
        fn entered_background(&self, _scene: &UIScene) {
            SCENE_PHASE.fetch_or(1, Ordering::Release);
        }

        #[unsafe(method(sceneDidBecomeActive:))]
        fn became_active(&self, _scene: &UIScene) {
            // UIKit serializes these delegate callbacks on the main thread.
            let phase = scene_phase();
            if phase % 2 == 1 {
                SCENE_PHASE.store(phase.wrapping_add(1), Ordering::Release);
            }
        }

        #[unsafe(method(sceneDidDisconnect:))]
        fn disconnect(&self, scene: &UIScene) {
            // UIKit may have detached the window already. A late disconnect from the
            // previous scene must leave the replacement alone.
            SCENE.with_borrow_mut(|current| {
                current.take_if(|connected| {
                    connected
                        .scene
                        .load()
                        .is_none_or(|s| std::ptr::eq(s.as_super(), scene))
                })
            });
        }
    }
);

/// Returns the obstructions for the game scene in UIKit points.
pub(crate) fn safe_area_insets() -> Option<UIEdgeInsets> {
    SCENE.with_borrow(|current| {
        let window = &current.as_ref()?.layout_window;
        window.windowScene()?;
        Some(window.safeAreaInsets())
    })
}

pub(crate) fn configure(app: &mut App) {
    // UIKit looks up the delegate by its Objective-C name during UIApplicationMain.
    GameSceneDelegate::class();
    app.add_systems(First, register_window);
}

fn register_window(
    windows: Query<&RawHandleWrapper, (With<PrimaryWindow>, Changed<RawHandleWrapper>)>,
    _main_thread: NonSendMarker,
) {
    for handle in &windows {
        if let RawWindowHandle::UiKit(handle) = handle.get_window_handle() {
            // SAFETY: the Bevy wrapper retains the winit UIView and this system runs on main.
            let view = unsafe { handle.ui_view.cast::<UIView>().as_ref() };
            if let Some(window) = view.window() {
                WINDOW.with_borrow_mut(|current| *current = Weak::new(&window));
                attach_window();
            }
        }
    }
}

fn attach_window() {
    let Some(scene) = SCENE.with_borrow(|current| current.as_ref()?.scene.load()) else {
        return;
    };
    let Some(window) = WINDOW.with_borrow(Weak::load) else {
        return;
    };
    window.setWindowScene(Some(&scene));
    // coordinateSpace also works on the minimum supported iOS version (17).
    #[allow(deprecated)]
    window.setFrame(scene.coordinateSpace().bounds());
    window.makeKeyAndVisible();
}
