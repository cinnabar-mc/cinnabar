use super::*;

/// Creates synthetic hardware with a version string, without loading a driver.
fn adapter(vendor: u32, integrated: bool) -> Adapter {
    Adapter {
        name: "synthetic GPU".into(),
        vendor,
        device: 42,
        driver: "synthetic".into(),
        driver_info: "1.2.3".into(),
        driver_version: String::new(),
        integrated,
    }
}

#[test]
fn windows_defaults_to_dx12_then_vulkan() {
    assert_eq!(
        Platform::Windows.automatic_backends(),
        [Backend::Dx12, Backend::Vulkan]
    );
    assert_eq!(Platform::Linux.automatic_backends(), [Backend::Vulkan]);
    assert_eq!(
        Platform::Android.automatic_backends(),
        [Backend::Vulkan, Backend::Gl]
    );
    assert_eq!(Platform::Macos.automatic_backends(), [Backend::Metal]);
}

#[test]
fn precedence_respects_overrides_defaults_and_sentinel() {
    let defaults = Platform::Windows.automatic_backends();
    assert_eq!(candidates(defaults, defaults, None, None, &[]), defaults);
    assert_eq!(
        candidates(defaults, defaults, None, None, &[Backend::Dx12]),
        [Backend::Vulkan]
    );
    assert_eq!(
        candidates(
            defaults,
            defaults,
            None,
            Some(Backend::Vulkan),
            &[Backend::Vulkan]
        ),
        [Backend::Vulkan]
    );
    assert_eq!(
        candidates(
            defaults,
            defaults,
            Some(&[Backend::Dx12]),
            Some(Backend::Vulkan),
            &[Backend::Dx12]
        ),
        [Backend::Dx12]
    );
    assert!(candidates(defaults, defaults, None, None, defaults).is_empty());
    assert!(candidates(defaults, defaults, None, Some(Backend::Gl), &[]).is_empty());
    assert!(candidates(defaults, defaults, Some(&[]), None, &[]).is_empty());
}

#[test]
fn a_lone_supported_api_obeys_exclusions_before_the_bounded_retry() {
    for backend in Backend::ALL {
        assert_eq!(
            candidates(&[*backend], &[*backend], None, None, &[*backend]),
            []
        );
    }
}

#[test]
fn driver_rules_match_numeric_inclusive_ranges_and_exact_hardware() {
    let rule: blocklist::Rule = serde_json::from_str(r#"{"platform":"windows","vendor":32902,"device":42,"driver_contains":"synthetic","min_version":[1,2,3],"max_version":[1,10],"backend":"vulkan","reason":"Synthetic regression fixture"}"#).unwrap();
    let mut gpu = adapter(INTEL_PCI_VENDOR, true);
    for version in ["1.2.3", "1.9.99", "1.10.0", "Mesa 1.3.0"] {
        gpu.driver_info = version.into();
        assert!(rule.matches(Platform::Windows, &gpu), "{version}");
    }
    for version in ["1.2.2", "1.10.1", "unknown"] {
        gpu.driver_info = version.into();
        assert!(!rule.matches(Platform::Windows, &gpu), "{version}");
    }
    gpu.driver_info = "1.3.0".into();
    assert!(!rule.matches(Platform::Android, &gpu));
    gpu.device += 1;
    assert!(!rule.matches(Platform::Windows, &gpu));
    gpu.device -= 1;
    gpu.vendor += 1;
    assert!(!rule.matches(Platform::Windows, &gpu));
}

#[test]
fn shipped_rules_are_valid_and_only_avoid_supported_apis() {
    for rule in blocklist::rules() {
        assert!(rule.platform.backends().contains(&rule.backend));
        assert!(!rule.reason.trim().is_empty());
        for version in [&rule.min_version, &rule.max_version, &rule.below_version]
            .into_iter()
            .flatten()
        {
            assert!(!version.is_empty());
        }
    }
    for backend in Backend::ALL {
        assert_eq!(Backend::parse(backend.name()), Some(*backend));
    }
    assert_eq!(Backend::parse("vulkan,dx12"), None);
}

#[test]
fn older_intel_windows_vulkan_rule_ends_at_the_known_working_driver() {
    let mut gpu = adapter(INTEL_PCI_VENDOR, true);
    gpu.driver_version = "101.2114".into();
    let matches = |gpu: &Adapter| {
        blocklist::rules()
            .iter()
            .any(|rule| rule.backend == Backend::Vulkan && rule.matches(Platform::Windows, gpu))
    };
    assert!(matches(&gpu));
    gpu.driver_version = "101.2115".into();
    assert!(!matches(&gpu));
    gpu.driver_version = "101.2114".into();
    gpu.integrated = false;
    assert!(!matches(&gpu));
}

/// The shipped rejection for a Windows adapter reporting `version`.
fn rejected(backend: Backend, vendor: u32, version: &str) -> bool {
    let mut gpu = adapter(vendor, true);
    gpu.driver = version.into();
    gpu.driver_info = String::new();
    gpu.driver_version = version.into();
    let integrated = blocklist::rejection(Platform::Windows, backend, &gpu);
    gpu.integrated = false;
    if (backend, vendor) != (Backend::Vulkan, INTEL_PCI_VENDOR) {
        assert_eq!(
            integrated,
            blocklist::rejection(Platform::Windows, backend, &gpu)
        );
    }
    assert!(blocklist::rejection(Platform::Linux, backend, &gpu).is_none());
    integrated.is_some()
}

#[test]
fn intel_dx12_needs_driver_31_0_101_3430() {
    for (version, expected) in [
        ("23.20.16.4905", true),
        ("30.0.101.2111", true),
        ("31.0.100.9999", true),
        ("31.0.101.3429", true),
        ("31.0.101.3430", false),
        ("31.0.101.3431", false),
        ("31.0.101.5590", false),
        ("32.0.100.1", false),
    ] {
        assert_eq!(
            rejected(Backend::Dx12, INTEL_PCI_VENDOR, version),
            expected,
            "{version}"
        );
        for vendor in [NVIDIA_PCI_VENDOR, AMD_PCI_VENDOR, 0x1414] {
            assert!(!rejected(Backend::Dx12, vendor, version), "{version}");
        }
    }
}

#[test]
fn nvidia_vulkan_needs_driver_430() {
    for (version, expected) in [
        ("391.35", true),
        ("429.99", true),
        ("430.00", false),
        ("430.64", false),
        ("566.36", false),
    ] {
        assert_eq!(
            rejected(Backend::Vulkan, NVIDIA_PCI_VENDOR, version),
            expected,
            "{version}"
        );
        assert!(!rejected(Backend::Dx12, NVIDIA_PCI_VENDOR, version));
        assert!(
            !rejected(Backend::Vulkan, AMD_PCI_VENDOR, version),
            "{version}"
        );
    }
}

/// A version nobody can read must not cost a working GPU its API.
#[test]
fn unreadable_driver_versions_are_never_rejected() {
    for version in [
        "",
        "unknown",
        "0.0.0.0",
        "31",
        "31.0.101",
        "31.0.101.",
        "31.0.x.3429",
        "31.0.101.99999999999",
    ] {
        assert!(
            !rejected(Backend::Dx12, INTEL_PCI_VENDOR, version),
            "{version}"
        );
    }
    for version in ["", "unknown", "0.00", "429", "429."] {
        assert!(
            !rejected(Backend::Vulkan, NVIDIA_PCI_VENDOR, version),
            "{version}"
        );
    }
}

/// A driver that reports no version packs it as zero, which every shipped rule must ignore.
#[test]
fn zero_packed_vulkan_versions_are_never_rejected() {
    for vendor in [AMD_PCI_VENDOR, INTEL_PCI_VENDOR, NVIDIA_PCI_VENDOR] {
        let version = windows_vulkan_driver_version(vendor, 0);
        assert!(!rejected(Backend::Vulkan, vendor, &version), "{version}");
    }
}

#[test]
fn windows_vulkan_versions_decode_by_vendor() {
    for (vendor, packed, expected) in [
        (INTEL_PCI_VENDOR, (101 << 14) | 2114, "101.2114"),
        (NVIDIA_PCI_VENDOR, (429 << 22) | (6 << 14), "429.06"),
        (NVIDIA_PCI_VENDOR, (430 << 22) | (64 << 14), "430.64"),
        (AMD_PCI_VENDOR, 8_388_910, "2.0.302"),
        (AMD_PCI_VENDOR, (2 << 22) | (1 << 12) | 353, "2.1.353"),
        (0x5143, 8_388_910, "8388910"),
    ] {
        assert_eq!(windows_vulkan_driver_version(vendor, packed), expected);
    }
}

/// An AMD package reports `31.0.x` through DXGI and `2.0.x` through Vulkan, so a Vulkan rule must
/// compare the decoded Vulkan version and not the package version in the driver text.
#[test]
fn amd_vulkan_rules_compare_the_decoded_vulkan_version() {
    let rule: blocklist::Rule = serde_json::from_str(
        r#"{"platform":"windows","vendor":4098,"below_version":[2,0,300],"backend":"vulkan","reason":"Synthetic regression fixture"}"#,
    )
    .unwrap();
    for (patch, expected) in [(299, true), (300, false), (353, false)] {
        let mut gpu = adapter(AMD_PCI_VENDOR, false);
        gpu.driver_info = "1.3.1 (AMD proprietary shader compiler)".into();
        gpu.driver_version = windows_vulkan_driver_version(AMD_PCI_VENDOR, (2 << 22) | patch);
        assert_eq!(rule.matches(Platform::Windows, &gpu), expected, "{patch}");
    }
}

#[test]
fn android_recovers_with_gles_after_vulkan_fails() {
    let android = Platform::Android.automatic_backends();
    assert_eq!(
        candidates(android, android, None, None, &[Backend::Vulkan]),
        [Backend::Gl]
    );
}

#[test]
fn gl_overrides_follow_platform_support_and_only_android_tries_gl_automatically() {
    for platform in [
        Platform::Windows,
        Platform::Linux,
        Platform::Android,
        Platform::Macos,
        Platform::Ios,
    ] {
        let supported = platform.backends();
        let defaults = platform.automatic_backends();
        let expected = match platform {
            Platform::Windows | Platform::Android => &[Backend::Gl][..],
            _ => &[],
        };
        assert_eq!(
            defaults.contains(&Backend::Gl),
            platform == Platform::Android
        );
        assert_eq!(candidates(defaults, supported, None, None, &[]), defaults);
        assert_eq!(
            candidates(defaults, supported, None, Some(Backend::Gl), &[]),
            expected
        );
        assert_eq!(
            candidates(defaults, supported, Some(&[Backend::Gl]), None, &[]),
            expected
        );
    }
}
