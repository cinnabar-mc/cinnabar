//! Attach winit's game window to the single application scene declared in the iOS bundle.

use std::cell::RefCell;

use bevy::{
    ecs::system::NonSendMarker,
    prelude::*,
    window::{PrimaryWindow, RawHandleWrapper},
};
use objc2::{ClassType, MainThreadOnly, define_class, rc::Weak, runtime::NSObjectProtocol};
use objc2_foundation::NSObject;
use objc2_ui_kit::{
    UICoordinateSpace, UIScene, UISceneConnectionOptions, UISceneDelegate, UISceneSession, UIView,
    UIWindow, UIWindowScene, UIWindowSceneDelegate,
};
use winit::raw_window_handle::RawWindowHandle;

thread_local! {
    // UIKit and winit can supply their halves in either order, including on reconnection.
    static SCENE: RefCell<Weak<UIWindowScene>> = RefCell::default();
    static WINDOW: RefCell<Weak<UIWindow>> = RefCell::default();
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
                SCENE.with_borrow_mut(|current| *current = Weak::new(scene));
                attach_window();
            }
        }

        #[unsafe(method(sceneDidDisconnect:))]
        fn disconnect(&self, scene: &UIScene) {
            SCENE.with_borrow_mut(|current| {
                if current
                    .load()
                    .is_some_and(|s| std::ptr::eq(s.as_super(), scene))
                {
                    *current = Weak::default();
                }
            });
        }
    }
);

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
    let Some(scene) = SCENE.with_borrow(Weak::load) else {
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
