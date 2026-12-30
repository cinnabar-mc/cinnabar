//! Natives for the setup activity, which runs the ownership gate and prepares carriers before the
//! game activity starts.
//!
//! `prepare` runs on the activity's worker thread and returns null when the game can start,
//! an empty string when the user quit, or the failure to show. Each call carries its attempt
//! number, which `cancel` names.

use std::{
    cell::RefCell,
    ffi::c_void,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError, atomic::Ordering},
};

use anyhow::{Context, Result, anyhow, bail};
use first_run::{GateHost, Outcome, Progress, Prompt};
use jni::{
    JNIEnv, JavaVM, NativeMethod,
    objects::{JObject, JString, JValue, JValueOwned},
    sys::{JNI_ERR, JNI_VERSION_1_6, jboolean, jfloat, jint, jlong, jstring},
};
use serde::Serialize;

use crate::cancellation::Cancellation;

static CANCELLATION: Cancellation = Cancellation::new();
/// A relaunched activity waits for an abandoned attempt to observe its cancellation.
static SETUP: Mutex<()> = Mutex::new(());

/// Registers the setup natives on the class the runtime manifest's application id names.
///
/// # Safety
/// Android passes its live VM while loading this library.
#[unsafe(no_mangle)]
#[expect(
    clippy::print_stderr,
    reason = "the library loads before any logging exists, so stderr is the only sink"
)]
pub unsafe extern "system" fn JNI_OnLoad(vm: *mut jni::sys::JavaVM, _: *mut c_void) -> jint {
    // SAFETY: Android passes its live VM while loading this library.
    let registered = unsafe { JavaVM::from_raw(vm) }.and_then(|vm| {
        let class = format!(
            "{}/BootstrapActivity",
            super::runtime().application_id.replace('.', "/")
        );
        let mut env = vm.get_env()?;
        env.register_native_methods(
            class,
            &[
                NativeMethod {
                    name: "prepare".into(),
                    sig: "(Ljava/lang/String;Ljava/lang/String;J)Ljava/lang/String;".into(),
                    fn_ptr: prepare as *mut c_void,
                },
                NativeMethod {
                    name: "cancel".into(),
                    sig: "(J)V".into(),
                    fn_ptr: cancel as *mut c_void,
                },
            ],
        )?;
        let game_class = format!(
            "{}/CinnabarActivity",
            super::runtime().application_id.replace('.', "/")
        );
        if let Err(error) = env.register_native_methods(
            game_class.as_str(),
            &[
                NativeMethod {
                    name: "nativeSetGyroAvailable".into(),
                    sig: "(Z)V".into(),
                    fn_ptr: gyro_available as *mut c_void,
                },
                NativeMethod {
                    name: "nativeIsGyroActive".into(),
                    sig: "()Z".into(),
                    fn_ptr: gyro_active as *mut c_void,
                },
                NativeMethod {
                    name: "nativeOnGyroSample".into(),
                    sig: "(FFFZFFFJI)V".into(),
                    fn_ptr: gyro_sample as *mut c_void,
                },
            ],
        ) {
            eprintln!("Cinnabar could not register optional motion natives: {error}");
            let _ = env.exception_clear();
        }
        // Physical keyboard and mouse ingress is optional: without it the game keeps touch input.
        if let Err(error) = env.register_native_methods(
            game_class,
            &[
                NativeMethod {
                    name: "nativeOnDeviceStateChange".into(),
                    sig: "(II)V".into(),
                    fn_ptr: on_device_state_change as *mut c_void,
                },
                NativeMethod {
                    name: "nativeOnMouseMotion".into(),
                    sig: "(FF)V".into(),
                    fn_ptr: on_mouse_motion as *mut c_void,
                },
                NativeMethod {
                    name: "nativeOnMouseButton".into(),
                    sig: "(IZI)V".into(),
                    fn_ptr: on_mouse_button as *mut c_void,
                },
                NativeMethod {
                    name: "nativeOnMouseScroll".into(),
                    sig: "(FF)V".into(),
                    fn_ptr: on_mouse_scroll as *mut c_void,
                },
                NativeMethod {
                    name: "nativeOnMouseCursor".into(),
                    sig: "(FF)V".into(),
                    fn_ptr: on_mouse_cursor as *mut c_void,
                },
                NativeMethod {
                    name: "nativeOnPointerCaptureChange".into(),
                    sig: "(Z)V".into(),
                    fn_ptr: on_pointer_capture_change as *mut c_void,
                },
            ],
        ) {
            eprintln!("Cinnabar could not register physical input natives: {error}");
            let _ = env.exception_clear();
        }
        Ok(())
    });
    match registered {
        Ok(()) => JNI_VERSION_1_6,
        Err(error) => {
            eprintln!("Android setup natives failed to register: {error}");
            JNI_ERR
        }
    }
}

/// Publishes capability separately from foreground subscription.
extern "system" fn gyro_available(_: JNIEnv<'_>, _: JObject<'_>, available: jboolean) {
    cinnabar::platform_devices::ingress::set_platform_gyro_available(available != 0);
}
/// Reads the game loop's latest sensor demand.
extern "system" fn gyro_active(_: JNIEnv<'_>, _: JObject<'_>) -> jboolean {
    u8::from(cinnabar::platform_devices::ingress::platform_gyro_active())
}
/// Converts Android's monotonic interval to seconds without changing device axes.
extern "system" fn gyro_sample(
    _: JNIEnv<'_>,
    _: JObject<'_>,
    rx: jfloat,
    ry: jfloat,
    rz: jfloat,
    has_gravity: jboolean,
    gx: jfloat,
    gy: jfloat,
    gz: jfloat,
    dt: jlong,
    rotation: jint,
) {
    cinnabar::platform_devices::ingress::push_platform_gyro_reading(
        [rx, ry, rz],
        (has_gravity != 0).then_some([gx, gy, gz]),
        dt as f32 * 1e-9,
        rotation,
    );
}

/// Receives the activity's counts of connected physical mice and alphabetic keyboards.
extern "system" fn on_device_state_change(
    _: JNIEnv<'_>,
    _: JObject<'_>,
    mice: jint,
    keyboards: jint,
) {
    cinnabar::platform_devices::ingress::set_platform_physical_devices(
        mice.max(0) as u32,
        keyboards.max(0) as u32,
    );
}

/// Receives relative motion from a captured mouse.
extern "system" fn on_mouse_motion(_: JNIEnv<'_>, _: JObject<'_>, dx: jfloat, dy: jfloat) {
    cinnabar::platform_devices::ingress::accumulate_platform_mouse_motion(dx, dy);
}

/// Receives one Android `MotionEvent` button bit changing state, with the event's meta state.
extern "system" fn on_mouse_button(
    _: JNIEnv<'_>,
    _: JObject<'_>,
    button_mask: jint,
    pressed: jboolean,
    meta_state: jint,
) {
    cinnabar::platform_devices::ingress::push_platform_mouse_button(
        button_mask.max(0) as u32,
        pressed != 0,
        meta_state as u32,
    );
}

/// Receives vertical and horizontal mouse wheel steps.
extern "system" fn on_mouse_scroll(
    _: JNIEnv<'_>,
    _: JObject<'_>,
    vscroll: jfloat,
    hscroll: jfloat,
) {
    cinnabar::platform_devices::ingress::push_platform_mouse_scroll(vscroll, hscroll);
}

/// Receives an uncaptured mouse position in physical window pixels.
extern "system" fn on_mouse_cursor(_: JNIEnv<'_>, _: JObject<'_>, x: jfloat, y: jfloat) {
    cinnabar::platform_devices::ingress::push_platform_mouse_cursor(x, y);
}

/// Receives the decor view gaining or losing pointer capture.
extern "system" fn on_pointer_capture_change(_: JNIEnv<'_>, _: JObject<'_>, has_capture: jboolean) {
    cinnabar::platform_devices::ingress::set_platform_pointer_captured(has_capture != 0);
}

extern "system" fn prepare<'local>(
    mut env: JNIEnv<'local>,
    activity: JObject<'local>,
    files_dir: JString<'local>,
    native_library_dir: JString<'local>,
    attempt: jlong,
) -> jstring {
    let _serial = SETUP.lock().unwrap_or_else(PoisonError::into_inner);
    let outcome = if CANCELLATION.begin(attempt as u64) {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            setup(&mut env, &activity, &files_dir, &native_library_dir)
        }))
        .unwrap_or_else(|_| Err(anyhow!("setup panicked")))
    } else {
        Ok(Outcome::Quit)
    };
    clear_exception(&mut env);
    let reply = match outcome {
        Ok(Outcome::Quit) => String::new(),
        Ok(Outcome::NotNeeded | Outcome::Prepared) => return std::ptr::null_mut(),
        Err(error) => format!("{error:#}"),
    };
    env.new_string(reply)
        .map_or(std::ptr::null_mut(), JString::into_raw)
}

extern "system" fn cancel(_env: JNIEnv<'_>, _activity: JObject<'_>, attempt: jlong) {
    CANCELLATION.cancel(attempt as u64);
}

fn setup(
    env: &mut JNIEnv<'_>,
    activity: &JObject<'_>,
    files_dir: &JString<'_>,
    native_library_dir: &JString<'_>,
) -> Result<Outcome> {
    let files_dir = PathBuf::from(String::from(env.get_string(files_dir)?));
    let native_library_dir = PathBuf::from(String::from(env.get_string(native_library_dir)?));
    let layout = super::layout(&files_dir, &native_library_dir);
    launcher::install_layout::configure_android(layout.clone())?;
    cinnabar::lifecycle::start_logging();
    launcher_host::ownership::android::use_context(env, activity)
        .context("read the app context")?;
    // Before every download, local world and join.
    let mut gate = Gate {
        env: &mut *env,
        activity,
    };
    if !first_run::verify_with_host(&layout, CANCELLATION.flag(), &mut gate) {
        return Ok(Outcome::Quit);
    }
    export_platform_trust(env, activity, &layout.user_data_root)?;
    // The kit arrives as APK assets, but Android executes only native-library files.
    let compiler = assets::carriers::kit_compiler(&layout.prep_kit());
    fs::create_dir_all(
        compiler
            .parent()
            .context("kit compiler path has no parent")?,
    )?;
    let _ = fs::remove_file(&compiler);
    symlink(
        native_library_dir.join(&super::runtime().compiler_library),
        &compiler,
    )
    .context("link the asset compiler into the prep kit")?;
    let env = RefCell::new(env);
    let outcome = first_run::prepare_headless(
        &layout.with_prepared_assets(),
        CANCELLATION.flag(),
        |title, body| {
            call_activity(
                &mut env.borrow_mut(),
                activity,
                ("requestConsent", "(Ljava/lang/String;Ljava/lang/String;)Z"),
                &[title, body],
                |value| value.z(),
            )
            .unwrap_or(false)
        },
        |update| show_json(&mut env.borrow_mut(), activity, "showProgress", update),
    )?;
    // The game activity's UI thread waits for the game thread until its event loop starts, so
    // the carriers load here, behind the startup screen, to keep that wait short.
    if outcome != Outcome::Quit && !CANCELLATION.flag().load(Ordering::Acquire) {
        cinnabar::lifecycle::preload(outcome == Outcome::Prepared);
    }
    Ok(outcome)
}

/// The setup activity's screens for the ownership gate.
struct Gate<'a, 'env, 'obj> {
    env: &'a mut JNIEnv<'env>,
    activity: &'a JObject<'obj>,
}

impl GateHost for Gate<'_, '_, '_> {
    fn progress(&mut self, update: &Progress) {
        show_json(self.env, self.activity, "showProgress", update);
    }

    fn show(&mut self, prompt: &Prompt) {
        show_json(self.env, self.activity, "showGate", prompt);
    }

    fn choose(&mut self, prompt: &Prompt) -> Option<usize> {
        let message = serde_json::to_string(prompt).ok()?;
        let index = call_activity(
            self.env,
            self.activity,
            ("chooseGate", "(Ljava/lang/String;)I"),
            &[&message],
            |value| value.i(),
        )
        .ok()?;
        usize::try_from(index).ok()
    }
}

/// Passes `value` as JSON to the activity's one-string `void` method `name`, ignoring failures.
fn show_json(env: &mut JNIEnv<'_>, activity: &JObject<'_>, name: &str, value: &impl Serialize) {
    let Ok(message) = serde_json::to_string(value) else {
        return;
    };
    let _ = call_activity(
        env,
        activity,
        (name, "(Ljava/lang/String;)V"),
        &[&message],
        |_| Ok(()),
    );
}

/// Refreshes the server's platform trust, refusing setup if stale trust cannot be invalidated.
fn export_platform_trust(env: &mut JNIEnv<'_>, activity: &JObject<'_>, root: &Path) -> Result<()> {
    let pem = platform_trust_pem(env, activity);
    let available = launcher_host::local_worlds::refresh_android_server_trust(
        root,
        pem.as_deref().ok().map(str::as_bytes),
    )
    .context("Cannot refresh or clear local server certificate trust")?;
    if !available {
        log_warning(
            env,
            "Platform trust export failed; local worlds may lose online services",
        );
    }
    Ok(())
}

/// Returns the activity's `platformTrustPem` export, clearing any exception it threw; a thrown,
/// null or empty export is an error.
fn platform_trust_pem(env: &mut JNIEnv<'_>, activity: &JObject<'_>) -> Result<String> {
    let result = env.with_local_frame(4, |env| -> Result<String> {
        let pem = env
            .call_method(activity, "platformTrustPem", "()Ljava/lang/String;", &[])?
            .l()?;
        if pem.is_null() {
            bail!("platform trust export returned null");
        }
        Ok(String::from(env.get_string(&JString::from(pem))?))
    });
    if result.is_err() {
        clear_exception(env);
    }
    let pem = result?;
    if pem.is_empty() {
        bail!("platform trust export is empty");
    }
    Ok(pem)
}

/// Logs `message` at warning priority under the product's tag, discarding any logging failure.
fn log_warning(env: &mut JNIEnv<'_>, message: &str) {
    let logged = env.with_local_frame(4, |env| -> jni::errors::Result<()> {
        let tag = env.new_string(launcher::PRODUCT_NAME)?;
        let message = env.new_string(message)?;
        env.call_static_method(
            "android/util/Log",
            "w",
            "(Ljava/lang/String;Ljava/lang/String;)I",
            &[JValue::Object(&tag), JValue::Object(&message)],
        )?;
        Ok(())
    });
    if logged.is_err() {
        clear_exception(env);
    }
}

/// Calls an activity method with string arguments in its own local frame, returning what `read`
/// takes from its result.
fn call_activity<T>(
    env: &mut JNIEnv<'_>,
    activity: &JObject<'_>,
    (name, signature): (&str, &str),
    args: &[&str],
    read: impl FnOnce(JValueOwned<'_>) -> jni::errors::Result<T>,
) -> Result<T> {
    let result = env.with_local_frame(4, |env| -> Result<T> {
        let strings = args
            .iter()
            .map(|arg| env.new_string(*arg).map(JObject::from))
            .collect::<jni::errors::Result<Vec<_>>>()?;
        let values: Vec<JValue<'_, '_>> = strings.iter().map(JValue::Object).collect();
        Ok(read(env.call_method(activity, name, signature, &values)?)?)
    });
    if result.is_err() {
        clear_exception(env);
    }
    result
}

/// A pending Java exception would make every later JNI call on this thread fail.
fn clear_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
}
