//! Machine facts for player-shared performance reports; each is `None` when the OS keeps it.

/// The processor's marketing name.
#[must_use]
pub fn cpu_name() -> Option<String> {
    #[cfg(windows)]
    let name = registry_text(
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "ProcessorNameString",
    );
    #[cfg(target_os = "macos")]
    let name = sysctl_text(c"machdep.cpu.brand_string");
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let name = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|info| cpuinfo_model(&info));
    #[cfg(not(any(
        windows,
        target_os = "macos",
        target_os = "linux",
        target_os = "android"
    )))]
    let name = None;
    name.map(|name: String| name.trim().to_owned())
        .filter(|name| !name.is_empty())
}

/// The operating system and its version, falling back to the bare platform name.
#[must_use]
pub fn os_version() -> String {
    #[cfg(windows)]
    let version = {
        const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        // `ProductName` still says Windows 10 on Windows 11; the build number tells them apart.
        registry_text(KEY, "CurrentBuildNumber").map(|build| {
            match registry_text(KEY, "DisplayVersion") {
                Some(release) => format!("Windows build {build} ({release})"),
                None => format!("Windows build {build}"),
            }
        })
    };
    #[cfg(target_os = "macos")]
    let version = sysctl_text(c"kern.osproductversion").map(|version| format!("macOS {version}"));
    #[cfg(target_os = "linux")]
    let version = std::fs::read_to_string("/etc/os-release")
        .ok()
        .and_then(|release| os_release_name(&release));
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    let version = None;
    version.unwrap_or_else(|| std::env::consts::OS.to_owned())
}

/// Whether the machine runs on external power, on platforms that report it cheaply.
#[must_use]
pub fn on_external_power() -> Option<bool> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: `status` is a writable SYSTEM_POWER_STATUS.
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            return None;
        }
        // 255 means unknown.
        match status.ACLineStatus {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    #[cfg(target_os = "linux")]
    {
        let supplies = std::fs::read_dir("/sys/class/power_supply").ok()?;
        external_power(supplies.flatten().filter_map(|supply| {
            let read = |name| std::fs::read_to_string(supply.path().join(name)).ok();
            Some(PowerSupply {
                kind: read("type")?,
                scope: read("scope"),
                online: read("online"),
            })
        }))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// One `/sys/class/power_supply` entry; batteries usually have no `online` file.
#[cfg(any(target_os = "linux", test))]
struct PowerSupply {
    kind: String,
    /// `Device` marks a peripheral's own supply, such as a wireless mouse battery.
    scope: Option<String>,
    online: Option<String>,
}

/// Whether a charger is online; `None` when none is and the machine has no battery to run on.
#[cfg(any(target_os = "linux", test))]
fn external_power(supplies: impl Iterator<Item = PowerSupply>) -> Option<bool> {
    let mut battery = false;
    for supply in supplies {
        if supply
            .scope
            .as_deref()
            .is_some_and(|scope| scope.trim() == "Device")
        {
            continue;
        }
        match supply.kind.trim() {
            "Mains" | "USB"
                if supply
                    .online
                    .as_deref()
                    .is_some_and(|online| online.trim() != "0") =>
            {
                return Some(true);
            }
            "Battery" => battery = true,
            _ => {}
        }
    }
    battery.then_some(false)
}

#[cfg(any(target_os = "linux", target_os = "android", test))]
fn cpuinfo_model(info: &str) -> Option<String> {
    info.lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(key, _)| matches!(key.trim(), "model name" | "Hardware"))
        .map(|(_, value)| value.trim().to_owned())
}

#[cfg(any(target_os = "linux", test))]
fn os_release_name(release: &str) -> Option<String> {
    release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))
        .map(|name| name.trim_matches('"').to_owned())
}

/// Reads a short string from `HKEY_LOCAL_MACHINE`.
#[cfg(windows)]
pub(crate) fn registry_text(key: &str, name: &str) -> Option<String> {
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
    };
    let wide = |text: &str| text.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (key, name) = (wide(key), wide(name));
    let mut value = [0u16; 128];
    let mut bytes = std::mem::size_of_val(&value) as u32;
    // SAFETY: key and name are NUL-terminated, and `bytes` is `value`'s size in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    let len = value
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(value.len());
    (status == ERROR_SUCCESS).then(|| String::from_utf16_lossy(&value[..len]))
}

/// Reads a short string-valued kernel property.
#[cfg(target_os = "macos")]
fn sysctl_text(name: &std::ffi::CStr) -> Option<String> {
    let mut value = [0u8; 128];
    let mut length = value.len();
    // SAFETY: the name is NUL-terminated and `value` has the `length` the kernel may write.
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0)
        .then(|| std::ffi::CStr::from_bytes_until_nul(&value).ok())
        .flatten()
        .map(|text| text.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_files_name_the_processor_and_distribution() {
        assert_eq!(
            cpuinfo_model("processor\t: 0\nmodel name\t: AMD Ryzen 7\n").as_deref(),
            Some("AMD Ryzen 7")
        );
        assert_eq!(cpuinfo_model("processor : 0\n"), None);
        assert_eq!(
            os_release_name("NAME=\"Arch\"\nPRETTY_NAME=\"Arch Linux\"\n").as_deref(),
            Some("Arch Linux")
        );
    }

    fn supply(kind: &str, online: Option<&str>) -> PowerSupply {
        PowerSupply {
            kind: format!("{kind}\n"),
            scope: None,
            online: online.map(|online| format!("{online}\n")),
        }
    }

    #[test]
    fn any_online_charger_is_external_power() {
        let power = |supplies: Vec<PowerSupply>| external_power(supplies.into_iter());
        assert_eq!(
            power(vec![
                supply("Battery", None),
                supply("Mains", Some("0")),
                supply("USB", Some("1")),
            ]),
            Some(true)
        );
        assert_eq!(
            power(vec![supply("Mains", Some("0")), supply("Battery", None)]),
            Some(false)
        );
        assert_eq!(power(Vec::new()), None);
    }

    /// A desktop's idle USB-C port and wireless mouse are not a laptop running on battery.
    #[test]
    fn a_desktop_without_its_own_battery_reports_no_power_source() {
        let mouse = PowerSupply {
            scope: Some("Device\n".to_owned()),
            ..supply("Battery", Some("1"))
        };
        let usb = || supply("USB", Some("0"));
        assert_eq!(external_power([usb()].into_iter()), None);
        assert_eq!(external_power([usb(), mouse].into_iter()), None);
    }

    #[test]
    fn the_os_is_always_named() {
        assert!(!os_version().is_empty());
    }
}
