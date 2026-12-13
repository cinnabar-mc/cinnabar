//! Hands the session's frame-rate limit to a platform host that chooses the display's refresh rate.

use std::sync::OnceLock;

#[cfg(any(target_os = "android", test))]
use {
    crate::present_mode::PresentModeRuntime,
    bevy::prelude::{Local, Res},
    client_shell::menu::MenuRuntime,
    render_api::FrameRateLimit,
};

static FRAME_RATE_LIMIT_DRIVER: OnceLock<fn(f32)> = OnceLock::new();

/// Registers the host function told each new frame-rate limit in hertz; `0` means unlimited,
/// which the host assumes until told otherwise.
pub fn set_frame_rate_limit_driver(driver: fn(f32)) {
    let _ = FRAME_RATE_LIMIT_DRIVER.set(driver);
}

/// Tells the host when the limit in force changes. A slider drag counts as one change, made on
/// release, because each request can switch the display's mode and drop frames.
#[cfg(any(target_os = "android", test))]
pub(crate) fn forward_frame_rate_limit(
    presentation: Res<PresentModeRuntime>,
    menu: Res<MenuRuntime>,
    mut sent: Local<FrameRateLimit>,
) {
    let limit = presentation.limit();
    if *sent == limit || menu.settings_slider_held() {
        return;
    }
    *sent = limit;
    if let Some(driver) = FRAME_RATE_LIMIT_DRIVER.get() {
        driver(match limit {
            FrameRateLimit::Unlimited => 0.0,
            FrameRateLimit::Fixed(fps) => f32::from(fps.get()),
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use bevy::prelude::{App, Update};
    use client_shell::menu::test_support::hold_settings_slider;

    use super::*;

    static RECEIVED: Mutex<Vec<f32>> = Mutex::new(Vec::new());

    #[test]
    fn the_host_hears_each_settled_limit_once_and_zero_for_unlimited() {
        set_frame_rate_limit_driver(|hertz| RECEIVED.lock().unwrap().push(hertz));
        let mut app = App::new();
        app.insert_resource(MenuRuntime::new(false, 2, "Tester".into()))
            .add_systems(Update, forward_frame_rate_limit);
        for (cap, dragging) in [
            (None, false),
            (Some(60), false),
            (Some(60), false),
            (Some(70), true),
            (Some(80), true),
            (Some(90), false),
            (None, false),
        ] {
            hold_settings_slider(&mut app.world_mut().resource_mut::<MenuRuntime>(), dragging);
            app.insert_resource(
                PresentModeRuntime::from_startup(true, false, false, false)
                    .with_launch_frame_cap(cap),
            );
            app.update();
        }
        assert_eq!(*RECEIVED.lock().unwrap(), [60.0, 90.0, 0.0]);
    }
}
