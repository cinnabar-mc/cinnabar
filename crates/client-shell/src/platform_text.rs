//! Platform keyboard requests, window obstruction geometry and display refresh.

use std::collections::HashSet;

use bevy::{ecs::system::NonSendMarker, prelude::*, winit::WINIT_WINDOWS};
#[cfg(any(target_os = "android", test))]
use ui::DpiScale;
#[cfg(any(target_os = "android", target_os = "ios", test))]
use ui::SafeArea;

/// Explicit editor activations, including retaps after the OS dismissed its keyboard.
#[derive(Resource, Default)]
pub struct KeyboardRequests(HashSet<Entity>);

impl KeyboardRequests {
    /// Requests a platform show even when text input was already enabled.
    pub fn show(&mut self, window: Entity) {
        self.0.insert(window);
    }

    /// Whether this frame requested a keyboard for the given window.
    #[cfg(test)]
    pub(crate) fn requested(&self, window: Entity) -> bool {
        self.0.contains(&window)
    }
}

/// Delivers activation requests independently of Bevy's cached enabled flag.
pub(crate) fn show_keyboard_requests(
    mut requests: ResMut<KeyboardRequests>,
    windows: Query<&Window>,
    _main_thread: NonSendMarker,
) {
    for entity in requests.0.drain() {
        if windows
            .get(entity)
            .is_ok_and(|window| window.focused && window.ime_enabled)
        {
            WINIT_WINDOWS.with_borrow(|native| {
                if let Some(window) = native.get_window(entity) {
                    window.set_ime_allowed(true);
                }
            });
        }
    }
}

/// Publishes the primary view's safe area on UIKit's main thread before layout.
#[cfg(target_os = "ios")]
pub(crate) fn update_safe_area(
    windows: Query<(&Window, &bevy::window::RawHandleWrapper), With<bevy::window::PrimaryWindow>>,
    presentation: Option<ResMut<crate::ui_resources::UiPresentationResource>>,
    _main_thread: NonSendMarker,
) {
    use winit::raw_window_handle::RawWindowHandle;
    let Some(mut presentation) = presentation else {
        return;
    };
    let safe = windows
        .single()
        .ok()
        .and_then(|(window, handle)| {
            let RawWindowHandle::UiKit(native) = handle.get_window_handle() else {
                return None;
            };
            // SAFETY: the primary window owns this view, accessed on UIKit's main thread.
            let view = unsafe { native.ui_view.cast::<objc2_ui_kit::UIView>().as_ref() };
            let bounds = view.bounds();
            if bounds.is_empty() || view.window().is_none() {
                return None;
            }
            // The game view can be attached before the scene delegate connects.
            let view_edges = view.safeAreaInsets();
            let edges = crate::ios_scene::safe_area_insets().unwrap_or(view_edges);
            let guide = view.keyboardLayoutGuide();
            if guide.usesBottomSafeArea() {
                guide.setUsesBottomSafeArea(false);
            }
            let frame = guide.layoutFrame();
            // A floating keyboard leaves the bottom of the game accessible.
            let overlap = bounds.max().y - frame.min().y.max(bounds.min().y);
            let keyboard = if !frame.is_empty()
                && frame.max().y >= bounds.max().y - 1.0
                && overlap > view_edges.bottom
            {
                overlap
            } else {
                0.0
            };
            Some(ios_logical_safe_area(
                [edges.left, edges.top, edges.right, edges.bottom],
                keyboard,
                [
                    window.width() / bounds.size.width as f32,
                    window.height() / bounds.size.height as f32,
                ],
            ))
        })
        .unwrap_or(SafeArea::ZERO);
    crate::ui_resources::update(&mut presentation, |view| view.set_safe_area(safe));
}

/// Converts UIView points into the logical coordinates used for menu drawing and hit tests.
#[cfg(any(target_os = "ios", test))]
fn ios_logical_safe_area(
    [left, top, right, bottom]: [f64; 4],
    keyboard: f64,
    [x, y]: [f32; 2],
) -> SafeArea {
    SafeArea::new(
        left as f32 * x,
        top as f32 * y,
        right as f32 * x,
        bottom.max(keyboard) as f32 * y,
    )
    .unwrap_or(SafeArea::ZERO)
}

/// The touch driving the UI pointer, as delivered to screens this frame.
#[derive(Resource, Default)]
pub struct PointerGesture {
    /// A press or queued event is still to be delivered, which can outlast the finger when a whole
    /// tap arrives in one batch.
    pub busy: bool,
    /// The finger lifted without ever leaving the tap radius.
    pub tapped: bool,
}

/// Whether every touch gesture is over: a keyboard moving the layout must not shift one.
#[cfg(any(target_os = "android", target_os = "ios"))]
pub(crate) fn no_touch_held(
    touches: Option<Res<Touches>>,
    pointer: Option<Res<PointerGesture>>,
) -> bool {
    touches.is_none_or(|touches| touches.iter().next().is_none())
        && pointer.is_none_or(|pointer| !pointer.busy)
}

/// Publishes the window's cutouts and keyboard before UI layout.
#[cfg(target_os = "android")]
pub(crate) fn update_safe_area(
    windows: Query<&Window, With<bevy::window::PrimaryWindow>>,
    presentation: Option<ResMut<crate::ui_resources::UiPresentationResource>>,
) {
    if let Some(mut presentation) = presentation
        && let Ok(window) = windows.single()
        && let Ok(dpi) = DpiScale::new(window.scale_factor())
    {
        static WARNING: std::sync::Once = std::sync::Once::new();
        let safe = insets_or_warn_once(
            android::safe_area_insets_pixels(),
            dpi,
            &WARNING,
            |error| {
                warn!(
                    "CinnabarActivity.safeAreaInsetsPixels() failed; UI obstruction avoidance is unavailable: {error}"
                );
            },
        );
        crate::ui_resources::update(&mut presentation, |view| view.set_safe_area(safe));
    }
}

/// The activity display's current refresh rate, which winit does not report on Android; other
/// platforms return `None`.
pub fn display_refresh_millihertz() -> Option<u32> {
    #[cfg(target_os = "android")]
    {
        crate::mobile_input::android::with_activity(|env, activity| {
            env.call_method(activity, "displayRefreshMillihertz", "()I", &[])?
                .i()
        })
        .inspect_err(|error| warn_once!("Android display refresh rate is unavailable: {error}"))
        .ok()
        .and_then(|millihertz| u32::try_from(millihertz).ok())
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}

/// Preserves valid geometry and reports a failed read only once before falling back to zero.
#[cfg(any(target_os = "android", test))]
fn insets_or_warn_once<E>(
    result: Result<[i32; 4], E>,
    dpi: DpiScale,
    warning: &std::sync::Once,
    report: impl FnOnce(E),
) -> SafeArea {
    match result {
        Ok(pixels) => {
            let [left, top, right, bottom] = pixels.map(|pixels| pixels.max(0) as f32);
            SafeArea::from_physical(left, top, right, bottom, dpi).unwrap_or(SafeArea::ZERO)
        }
        Err(error) => {
            warning.call_once(|| report(error));
            SafeArea::ZERO
        }
    }
}

#[cfg(target_os = "android")]
mod android {
    /// Reads geometry published by the activity's UI thread without resizing the render surface.
    pub(super) fn safe_area_insets_pixels() -> jni::errors::Result<[i32; 4]> {
        let app = bevy::android::ANDROID_APP
            .get()
            .ok_or(jni::errors::Error::NullPtr(
                "Android activity is unavailable",
            ))?;
        // SAFETY: Bevy keeps the VM and this activity's global reference alive for the native loop.
        let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast())? };
        let mut env = vm.attach_current_thread()?;
        // SAFETY: As above, the global reference outlives this borrow.
        let activity = unsafe { jni::objects::JObject::from_raw(app.activity_as_ptr().cast()) };
        let result = env.with_local_frame(1, |env| -> jni::errors::Result<[i32; 4]> {
            let array = jni::objects::JIntArray::from(
                env.call_method(&activity, "safeAreaInsetsPixels", "()[I", &[])?
                    .l()?,
            );
            let mut pixels = [0; 4];
            env.get_int_array_region(&array, 0, &mut pixels)?;
            Ok(pixels)
        });
        if result.is_err() && env.exception_check()? {
            env.exception_clear()?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ios_view_insets_follow_each_axis_into_menu_coordinates() {
        let safe = ios_logical_safe_area([50.0, 4.0, 12.0, 21.0], 0.0, [0.5, 2.0]);
        assert_eq!(
            [safe.left(), safe.top(), safe.right(), safe.bottom()],
            [25.0, 8.0, 6.0, 42.0]
        );
    }

    #[test]
    fn docked_keyboard_and_home_indicator_share_the_bottom_edge() {
        for (keyboard, expected) in [(240.0, 120.0), (12.0, 10.0), (0.0, 10.0)] {
            let safe = ios_logical_safe_area([44.0, 0.0, 44.0, 20.0], keyboard, [0.5, 0.5]);
            assert_eq!(
                [safe.left(), safe.bottom(), safe.right()],
                [22.0, expected, 22.0]
            );
        }
    }

    #[test]
    fn cutout_insets_follow_rotation_and_window_dpi() {
        let warning = std::sync::Once::new();
        let dpi = DpiScale::new(2.0).unwrap();
        for (pixels, expected) in [
            ([96, 24, 0, 12], [48.0, 12.0, 0.0, 6.0]),
            ([0, 24, 96, 360], [0.0, 12.0, 48.0, 180.0]),
            ([0, 24, 96, 12], [0.0, 12.0, 48.0, 6.0]),
            ([0; 4], [0.0; 4]),
        ] {
            let safe = insets_or_warn_once(Ok::<_, ()>(pixels), dpi, &warning, |_| {
                panic!("valid window geometry")
            });
            assert_eq!(
                [safe.left(), safe.top(), safe.right(), safe.bottom()],
                expected
            );
        }
    }

    #[test]
    fn failed_obstruction_reads_warn_once_and_allow_later_geometry() {
        let warning = std::sync::Once::new();
        let dpi = DpiScale::new(1.0).unwrap();
        let mut errors = Vec::new();
        for (result, expected) in [
            (Ok([96, 0, 0, 280]), [96.0, 0.0, 0.0, 280.0]),
            (Err("missing activity method"), [0.0; 4]),
            (Err("missing activity method"), [0.0; 4]),
            (Ok([0, 0, 96, 360]), [0.0, 0.0, 96.0, 360.0]),
            (Ok([0; 4]), [0.0; 4]),
        ] {
            let safe = insets_or_warn_once(result, dpi, &warning, |error| errors.push(error));
            assert_eq!(
                [safe.left(), safe.top(), safe.right(), safe.bottom()],
                expected,
            );
        }
        assert_eq!(errors, ["missing activity method"]);
    }
}
