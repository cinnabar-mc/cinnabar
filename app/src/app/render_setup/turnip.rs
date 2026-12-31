//! Loads the Turnip driver packaged in the APK through libadrenotools, which gives this process its
//! own Vulkan loader with a replacement driver and needs no root.

use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use ash::vk;
use bevy::render::settings::WgpuSettings;
use wgpu::hal::{api::Vulkan, vulkan};

use super::device::instance_flags;

/// Names shared with `packaging/android/build-adrenotools.sh`.
const DRIVER: &str = "libvulkan_turnip.so";
const TOOLS: &str = "libadrenotools.so";
/// `ADRENOTOOLS_DRIVER_CUSTOM`.
const CUSTOM_DRIVER: c_int = 1 << 0;

/// `adrenotools_open_libvulkan` from `adrenotools/driver.h`.
type OpenLibvulkan = unsafe extern "C" fn(
    dlopen_mode: c_int,
    feature_flags: c_int,
    tmp_lib_dir: *const c_char,
    hook_lib_dir: *const c_char,
    custom_driver_dir: *const c_char,
    custom_driver_name: *const c_char,
    file_redirect_dir: *const c_char,
    user_mapping_handle: *mut *mut c_void,
) -> *mut c_void;

/// The APK's native-library directory, the only place Android lets these libraries load from.
fn library_dir() -> Result<PathBuf> {
    let layout = launcher::install_layout::InstallLayout::discover()?;
    let directory = layout
        .core_executable
        .parent()
        .context("the core library has no directory")?;
    Ok(directory.to_owned())
}

/// Whether this APK ships both the driver and its loader.
pub(super) fn packaged() -> bool {
    library_dir().is_ok_and(|directory| packaged_in(&directory))
}

fn packaged_in(directory: &Path) -> bool {
    [DRIVER, TOOLS]
        .iter()
        .all(|library| directory.join(library).is_file())
}

/// Creates a Vulkan instance on Turnip, or fails when Android loaded any other driver.
pub(super) fn instance(settings: &WgpuSettings) -> Result<wgpu::Instance> {
    /// The hooks live for the whole process, so later probes reuse the first result.
    static LOADER: OnceLock<Result<vk::PFN_vkGetInstanceProcAddr, String>> = OnceLock::new();
    let get_instance_proc_addr = LOADER
        .get_or_init(|| {
            library_dir()
                .and_then(|directory| load(&directory))
                .map_err(|error| format!("{error:#}"))
        })
        .as_ref()
        .map_err(|error| anyhow!("load Turnip: {error}"))?;
    // SAFETY: The entry point belongs to a Vulkan loader that is never unloaded.
    let entry = unsafe {
        ash::Entry::from_static_fn(ash::StaticFn {
            get_instance_proc_addr: *get_instance_proc_addr,
        })
    };
    create(entry, settings)
}

/// Opens a Vulkan loader whose driver is the packaged one and returns its entry point.
fn load(directory: &Path) -> Result<vk::PFN_vkGetInstanceProcAddr> {
    let tools = CString::new(directory.join(TOOLS).as_os_str().as_bytes())?;
    // SAFETY: The path is a valid C string, and the library is deliberately never closed.
    let tools = unsafe { libc::dlopen(tools.as_ptr(), libc::RTLD_NOW) };
    ensure!(!tools.is_null(), "{TOOLS}: {}", loader_error());
    let open = symbol(tools, c"adrenotools_open_libvulkan")?;
    // SAFETY: The signature matches the header of the revision packaged with this client.
    let open = unsafe { std::mem::transmute::<*mut c_void, OpenLibvulkan>(open) };
    let hooks = CString::new(directory.as_os_str().as_bytes())?;
    // adrenotools appends the driver's name directly, so its directory needs the separator.
    let drivers = CString::new([directory.as_os_str().as_bytes(), b"/"].concat())?;
    let driver = CString::new(DRIVER)?;
    // SAFETY: Every argument is null, where the header allows it, or a string that outlives the
    // call; adrenotools copies what its hooks keep.
    let vulkan = unsafe {
        open(
            libc::RTLD_NOW,
            CUSTOM_DRIVER,
            std::ptr::null(),
            hooks.as_ptr(),
            drivers.as_ptr(),
            driver.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    ensure!(
        !vulkan.is_null(),
        "adrenotools could not open Vulkan (Android 9 or later is required)"
    );
    let entry = symbol(vulkan, c"vkGetInstanceProcAddr")?;
    // SAFETY: The Vulkan specification fixes this symbol's signature.
    Ok(unsafe { std::mem::transmute::<*mut c_void, vk::PFN_vkGetInstanceProcAddr>(entry) })
}

/// Looks up `name` in an open library.
fn symbol(library: *mut c_void, name: &CStr) -> Result<*mut c_void> {
    // SAFETY: The library is open and the name is a valid C string.
    let address = unsafe { libc::dlsym(library, name.as_ptr()) };
    ensure!(!address.is_null(), "{name:?} is missing");
    Ok(address)
}

/// The dynamic loader's explanation of its last failure on this thread.
fn loader_error() -> String {
    // SAFETY: dlerror returns null or a string that stays valid until this thread's next call.
    let error = unsafe { libc::dlerror() };
    if error.is_null() {
        return "unknown loader error".into();
    }
    // SAFETY: Checked non-null above and copied before another loader call.
    unsafe { CStr::from_ptr(error) }
        .to_string_lossy()
        .into_owned()
}

/// Creates the instance as wgpu does for the system loader, then checks which driver answered.
fn create(entry: ash::Entry, settings: &WgpuSettings) -> Result<wgpu::Instance> {
    let flags = instance_flags(settings.instance_flags, cfg!(debug_assertions));
    // SAFETY: The entry points come from a live Vulkan loader.
    let version = unsafe { entry.try_enumerate_instance_version() }
        .context("read the Vulkan version")?
        .unwrap_or(vk::API_VERSION_1_0);
    ensure!(
        version >= vk::API_VERSION_1_1,
        "Turnip needs a Vulkan 1.1 loader"
    );
    let extensions = vulkan::Instance::desired_extensions(&entry, version, flags)
        .context("choose Vulkan extensions")?;
    let names: Vec<_> = extensions.iter().map(|name| name.as_ptr()).collect();
    // wgpu-hal supports Vulkan up to 1.3.
    let application = vk::ApplicationInfo::default()
        .application_name(c"cinnabar")
        .engine_name(c"wgpu-hal")
        .api_version(vk::API_VERSION_1_3);
    let info = vk::InstanceCreateInfo::default()
        .application_info(&application)
        .enabled_extension_names(&names);
    // SAFETY: The create info borrows live values and names only extensions the loader listed.
    let raw = unsafe { entry.create_instance(&info, None) }.context("create a Vulkan instance")?;
    if let Err(error) = require_turnip(&raw) {
        // SAFETY: Nothing else holds the instance yet.
        unsafe { raw.destroy_instance(None) };
        return Err(error);
    }
    // SAFETY: The instance was created from this entry with exactly these extensions and version,
    // and wgpu takes ownership of it.
    let instance = unsafe {
        vulkan::Instance::from_raw(
            entry,
            raw,
            version,
            sdk_version(),
            None,
            extensions,
            flags,
            settings.instance_memory_budget_thresholds,
            false,
            wgpu::wgt::VulkanSwapchainKind::Native,
            None,
            None,
        )
    }
    .context("adopt the Turnip instance")?;
    // SAFETY: wgpu owns the valid instance created above.
    Ok(unsafe { wgpu::Instance::from_hal::<Vulkan>(instance) })
}

/// Rejects an instance on another driver: adrenotools falls back to the device's own silently.
fn require_turnip(instance: &ash::Instance) -> Result<()> {
    // SAFETY: The instance is live.
    let devices =
        unsafe { instance.enumerate_physical_devices() }.context("list Turnip's devices")?;
    ensure!(!devices.is_empty(), "Turnip found no supported GPU");
    for device in devices {
        // SAFETY: The device belongs to this live instance.
        let version = unsafe { instance.get_physical_device_properties(device) }.api_version;
        let mut driver = vk::PhysicalDeviceDriverProperties::default();
        if version >= vk::API_VERSION_1_2 {
            let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut driver);
            // SAFETY: Vulkan 1.2 devices support this query and the chained structure.
            unsafe { instance.get_physical_device_properties2(device, &mut properties) };
        }
        if driver.driver_id != vk::DriverId::MESA_TURNIP {
            bail!("Android loaded another Vulkan driver instead of Turnip");
        }
    }
    Ok(())
}

/// Android's API level, which selects wgpu's workarounds for old system images.
#[cfg(target_os = "android")]
fn sdk_version() -> u32 {
    let mut value = [0u8; libc::PROP_VALUE_MAX as usize];
    // SAFETY: The buffer has the size Android requires for any property value.
    unsafe {
        libc::__system_property_get(c"ro.build.version.sdk".as_ptr(), value.as_mut_ptr().cast());
    }
    CStr::from_bytes_until_nul(&value)
        .ok()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse().ok())
        .unwrap_or_default()
}

#[cfg(not(target_os = "android"))]
fn sdk_version() -> u32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_offers_turnip_only_with_its_driver_and_loader() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!packaged_in(dir.path()));
        std::fs::write(dir.path().join(DRIVER), b"").unwrap();
        assert!(!packaged_in(dir.path()));
        std::fs::write(dir.path().join(TOOLS), b"").unwrap();
        assert!(packaged_in(dir.path()));
    }

    #[test]
    fn a_broken_loader_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(TOOLS), b"not a library").unwrap();
        let error = load(dir.path()).unwrap_err();
        assert!(error.to_string().starts_with(TOOLS), "{error:#}");
    }

    /// The host's own Vulkan driver is never Turnip, so it stands in for a silent fallback.
    #[test]
    fn another_driver_is_rejected() {
        // SAFETY: Loading the host's Vulkan library runs only its initializers.
        let Ok(entry) = (unsafe { ash::Entry::load() }) else {
            eprintln!("missing fixture: host Vulkan loader");
            return;
        };
        assert!(create(entry, &WgpuSettings::default()).is_err());
    }
}
