use super::*;
use launcher::graphics_backend::{AMD_PCI_VENDOR, INTEL_PCI_VENDOR, NVIDIA_PCI_VENDOR};
use std::sync::Arc;

/// Builds a candidate with no native resources so selection policy can be tested offline.
fn candidate(backend: Backend, kind: wgpu::DeviceType, vendor: u32) -> Candidate<()> {
    Candidate {
        backend,
        identity: Adapter {
            name: "test GPU".into(),
            vendor,
            device: 1,
            driver: "test".into(),
            driver_info: String::new(),
            driver_version: String::new(),
            integrated: kind == wgpu::DeviceType::IntegratedGpu,
        },
        device_type: kind,
        luid: None,
        driver_rule: None,
        preference: None,
        native: (),
    }
}

#[test]
fn every_probe_attributes_a_native_interruption_to_only_its_own_backend() {
    for &backend in Backend::ALL {
        let root = tempfile::tempdir().unwrap();
        let mut guard = StartupGuard::open(root.path()).unwrap();
        for &previous in Backend::ALL {
            probe_backend(&mut guard, previous, false, || {
                let pending = StartupGuard::pending(root.path()).unwrap().unwrap();
                assert_eq!(pending.backend, previous);
                assert_eq!(pending.stage, Stage::EnumeratingAdapters);
                Ok(())
            })
            .unwrap();
            assert!(StartupGuard::pending(root.path()).unwrap().is_none());
        }
        let interrupted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _: Result<()> = probe_backend(&mut guard, backend, false, || {
                assert_eq!(
                    StartupGuard::pending(root.path()).unwrap().unwrap().backend,
                    backend
                );
                panic!("simulated native interruption");
            });
        }));
        assert!(interrupted.is_err());
        drop(guard);
        let reopened = StartupGuard::open(root.path()).unwrap();
        assert_eq!(reopened.recovery.failed_backends(), [backend]);
    }
}

#[test]
fn device_rejections_continue_across_adapters_and_apis_until_success_or_exhaustion() {
    for success in [None, Some(0), Some(2)] {
        let root = tempfile::tempdir().unwrap();
        let mut guard = StartupGuard::open(root.path()).unwrap();
        let order = [Backend::Vulkan, Backend::Vulkan, Backend::Dx12];
        let adapters = order
            .map(|api| candidate(api, wgpu::DeviceType::DiscreteGpu, 0))
            .into();
        let mut calls = Vec::new();
        let result = try_candidates(adapters, &mut guard, false, |candidate| {
            let pending = StartupGuard::pending(root.path()).unwrap().unwrap();
            assert_eq!(pending.backend, candidate.backend);
            assert_eq!(pending.stage, Stage::CreatingDevice);
            calls.push(candidate.backend);
            if Some(calls.len() - 1) == success {
                Ok(candidate.backend)
            } else {
                bail!("candidate rejected")
            }
        });
        assert_eq!(
            calls,
            order[..success.map_or(order.len(), |index| index + 1)]
        );
        if let Some(success) = success {
            assert_eq!(result.unwrap(), order[success]);
            assert_eq!(
                StartupGuard::pending(root.path()).unwrap().unwrap().stage,
                Stage::FirstPresentation
            );
            guard.presented().unwrap();
        } else {
            assert!(result.is_err());
            assert!(StartupGuard::pending(root.path()).unwrap().is_none());
            assert!(guard.recovery.failed_backends().is_empty());
        }
    }
}

#[test]
fn discrete_vulkan_beats_integrated_or_software_dx12_and_dx12_breaks_ties_for_every_vendor() {
    for kind in [wgpu::DeviceType::IntegratedGpu, wgpu::DeviceType::Cpu] {
        let mut adapters = vec![
            candidate(Backend::Dx12, kind, 0),
            candidate(Backend::Vulkan, wgpu::DeviceType::DiscreteGpu, 0),
        ];
        rank(
            &mut adapters,
            Platform::Windows,
            wgpu::PowerPreference::HighPerformance,
        );
        assert_eq!(adapters[0].backend, Backend::Vulkan);
    }
    for vendor in [NVIDIA_PCI_VENDOR, AMD_PCI_VENDOR, INTEL_PCI_VENDOR] {
        let mut adapters = vec![
            candidate(Backend::Vulkan, wgpu::DeviceType::DiscreteGpu, vendor),
            candidate(Backend::Dx12, wgpu::DeviceType::DiscreteGpu, vendor),
        ];
        rank(
            &mut adapters,
            Platform::Windows,
            wgpu::PowerPreference::HighPerformance,
        );
        assert_eq!(adapters[0].backend, Backend::Dx12, "{vendor:#x}");
    }
    let mut adapters: Vec<_> = [
        wgpu::DeviceType::Cpu,
        wgpu::DeviceType::VirtualGpu,
        wgpu::DeviceType::IntegratedGpu,
        wgpu::DeviceType::DiscreteGpu,
    ]
    .into_iter()
    .map(|kind| candidate(Backend::Vulkan, kind, 0))
    .collect();
    rank(
        &mut adapters,
        Platform::Windows,
        wgpu::PowerPreference::HighPerformance,
    );
    assert_eq!(
        adapters.iter().map(|a| a.device_type).collect::<Vec<_>>(),
        [
            wgpu::DeviceType::DiscreteGpu,
            wgpu::DeviceType::IntegratedGpu,
            wgpu::DeviceType::VirtualGpu,
            wgpu::DeviceType::Cpu
        ]
    );
}

/// One GPU listed by both APIs with the driver version each reports.
fn gpu(kind: wgpu::DeviceType, vendor: u32, vulkan: &str, dx12: &str) -> [Candidate<()>; 2] {
    [(Backend::Vulkan, vulkan), (Backend::Dx12, dx12)].map(|(api, version)| {
        let mut gpu = candidate(api, kind, vendor);
        gpu.identity.driver_version = version.into();
        gpu
    })
}

/// Selects for Windows Auto from `hardware` and WARP, without an API that `crashed` earlier.
/// Returns the API and device type of the first adapter that `works`, the passes taken and the
/// startup line.
fn auto(
    crashed: Option<Backend>,
    hardware: impl Fn() -> Vec<Candidate<()>>,
    works: impl Fn(&Candidate<()>) -> bool,
) -> (Backend, wgpu::DeviceType, usize, String) {
    let root = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(root.path()).unwrap();
    if let Some(backend) = crashed {
        guard.recovery.recover(
            &candidate(backend, wgpu::DeviceType::DiscreteGpu, 0)
                .attempt(Stage::CreatingDevice, false),
        );
    }
    let allowed = Platform::Windows.automatic_backends();
    let mut passes = 0;
    let mut policy = AutoPolicy::default();
    let (backend, kind) = with_recovery(&mut guard, allowed, false, |guard| {
        passes += 1;
        let failed = guard.recovery.failed_backends();
        let order = launcher::graphics_backend::candidates(allowed, allowed, None, None, failed);
        policy.exclude(allowed, &order);
        let mut adapters = hardware();
        adapters.push(candidate(Backend::Dx12, wgpu::DeviceType::Cpu, 0x1414));
        adapters.retain(|a| order.contains(&a.backend));
        for adapter in &mut adapters {
            policy.apply(adapter, Platform::Windows, false);
        }
        rank(
            &mut adapters,
            Platform::Windows,
            wgpu::PowerPreference::HighPerformance,
        );
        try_candidates(adapters, guard, false, |a| {
            policy.trying(&a);
            if works(&a) {
                Ok((a.backend, a.device_type))
            } else {
                bail!("device rejected")
            }
        })
    })
    .unwrap();
    let line = summary(None, None, backend, None, &policy);
    (backend, kind, passes, line)
}

const USED: &str = "; used as a last resort despite its driver rule: test GPU ";
const SKIPPED: &str = "; skipped test GPU ";

const RX_570: u32 = 0x67df;
const DISCRETE: wgpu::DeviceType = wgpu::DeviceType::DiscreteGpu;
const INTEGRATED: wgpu::DeviceType = wgpu::DeviceType::IntegratedGpu;

/// One GPU with current drivers as Vulkan and DX12 list it.
fn listed(
    kind: wgpu::DeviceType,
    vendor: u32,
    device: u32,
    luid: Option<u64>,
) -> [Candidate<()>; 2] {
    let mut apis = gpu(kind, vendor, "999.0.0.0", "99.0.0.0");
    for api in &mut apis {
        api.identity.device = device;
        api.luid = luid;
    }
    if vendor == AMD_PCI_VENDOR {
        apis[0].identity.driver = "AMD proprietary driver".into();
    }
    apis
}

/// Windows Auto's order for `adapters`, as each API and LUID.
fn auto_order(
    mut adapters: Vec<Candidate<()>>,
    preference: wgpu::PowerPreference,
) -> Vec<(Backend, Option<u64>)> {
    for adapter in &mut adapters {
        AutoPolicy::default().apply(adapter, Platform::Windows, false);
    }
    rank(&mut adapters, Platform::Windows, preference);
    adapters.iter().map(|a| (a.backend, a.luid)).collect()
}

#[test]
fn windows_auto_starts_only_polaris_with_vulkan() {
    for (vendor, device, expected) in [
        (AMD_PCI_VENDOR, RX_570, Backend::Vulkan),
        (AMD_PCI_VENDOR, 0x6fdf, Backend::Vulkan),
        (AMD_PCI_VENDOR, 0x67ff, Backend::Vulkan),
        (AMD_PCI_VENDOR, 0x699f, Backend::Vulkan),
        (AMD_PCI_VENDOR, 0x687f, Backend::Dx12),
        (AMD_PCI_VENDOR, 0x73ff, Backend::Dx12),
        (NVIDIA_PCI_VENDOR, 0x2f04, Backend::Dx12),
        (INTEL_PCI_VENDOR, 0x56a0, Backend::Dx12),
        (0x5143, 0x0c36, Backend::Dx12),
    ] {
        let hardware = || Vec::from(listed(DISCRETE, vendor, device, Some(1)));
        let (backend, kind, passes, line) = auto(None, hardware, |_| true);
        assert_eq!(
            (backend, kind, passes),
            (expected, DISCRETE, 1),
            "{vendor:#x}:{device:#x}"
        );
        assert_eq!(
            line.contains("reason: preferred for this GPU: AMD Polaris"),
            expected == Backend::Vulkan,
            "{line}"
        );
    }
}

/// Comparing whole orders matters: a later place decides which GPU wins once an earlier one fails.
#[test]
fn preferring_vulkan_moves_only_a_winning_polaris_gpu() {
    let polaris_vulkan = (Backend::Vulkan, Some(1));
    for (kind, vendor, device) in [
        (INTEGRATED, INTEL_PCI_VENDOR, 0x4680),
        (INTEGRATED, AMD_PCI_VENDOR, 0x1638),
        (DISCRETE, NVIDIA_PCI_VENDOR, 0x2f04),
        (DISCRETE, AMD_PCI_VENDOR, 0x73ff),
    ] {
        for polaris_first in [true, false] {
            let hardware = || {
                let mut both = [
                    listed(DISCRETE, AMD_PCI_VENDOR, RX_570, Some(1)),
                    listed(kind, vendor, device, Some(2)),
                ];
                if !polaris_first {
                    both.reverse();
                }
                Vec::from_iter(both.into_iter().flatten())
            };
            for power in [
                wgpu::PowerPreference::None,
                wgpu::PowerPreference::LowPower,
                wgpu::PowerPreference::HighPerformance,
            ] {
                let mut unpreferred = hardware();
                rank(&mut unpreferred, Platform::Windows, power);
                let mut expected: Vec<_> =
                    unpreferred.iter().map(|a| (a.backend, a.luid)).collect();
                if expected[0] == (Backend::Dx12, Some(1)) {
                    expected.retain(|entry| *entry != polaris_vulkan);
                    expected.insert(0, polaris_vulkan);
                }
                assert_eq!(
                    auto_order(hardware(), power),
                    expected,
                    "{vendor:#x}:{device:#x} {power:?}"
                );
            }
        }
    }
}

#[test]
fn polaris_falls_back_to_its_own_dx12_when_vulkan_fails_or_has_crashed() {
    for (kind, vendor, device) in [
        (INTEGRATED, INTEL_PCI_VENDOR, 0x4680),
        (DISCRETE, NVIDIA_PCI_VENDOR, 0x2f04),
    ] {
        let hardware = || {
            Vec::from_iter(
                listed(DISCRETE, AMD_PCI_VENDOR, RX_570, Some(1))
                    .into_iter()
                    .chain(listed(kind, vendor, device, Some(2))),
            )
        };
        for (crashed, tries, history) in [
            (
                None,
                &[(Backend::Vulkan, Some(1)), (Backend::Dx12, Some(1))][..],
                "; could not start test GPU (Vulkan)",
            ),
            (
                Some(Backend::Vulkan),
                &[(Backend::Dx12, Some(1))][..],
                "; excluded Vulkan: it failed during an earlier launch",
            ),
        ] {
            let tried = std::cell::RefCell::new(Vec::new());
            let (backend, _, passes, line) = auto(crashed, hardware, |a| {
                tried.borrow_mut().push((a.backend, a.luid));
                a.backend != Backend::Vulkan
            });
            assert_eq!((backend, passes), (Backend::Dx12, 1));
            assert_eq!(tried.into_inner(), tries, "{vendor:#x} {crashed:?}");
            assert!(line.ends_with(history), "{line}");
            assert!(!line.contains("preferred"), "{line}");
        }
    }
}

/// PCI IDs name a model, so pairing by them could start another card of the same model.
#[test]
fn cards_without_luids_keep_the_platform_order() {
    use Backend::{Dx12, Vulkan};
    for (luids, expected) in [
        (&[None][..], vec![(Dx12, None), (Vulkan, None)]),
        (
            &[None, None][..],
            vec![(Dx12, None), (Dx12, None), (Vulkan, None), (Vulkan, None)],
        ),
        (
            &[Some(1), Some(2)][..],
            vec![
                (Vulkan, Some(1)),
                (Dx12, Some(1)),
                (Dx12, Some(2)),
                (Vulkan, Some(2)),
            ],
        ),
    ] {
        let cards = luids
            .iter()
            .flat_map(|luid| listed(DISCRETE, AMD_PCI_VENDOR, RX_570, *luid))
            .collect();
        let order = auto_order(cards, wgpu::PowerPreference::HighPerformance);
        assert_eq!(order, expected);
    }
}

/// Auto restores an excluded API once nothing else works, and the report must still say why.
#[test]
fn a_restored_api_reports_its_earlier_failure() {
    let hardware = || Vec::from(listed(DISCRETE, AMD_PCI_VENDOR, RX_570, Some(1)));
    let vulkan_works = |a: &Candidate<()>| a.backend == Backend::Vulkan;
    let (backend, _, passes, line) = auto(Some(Backend::Vulkan), hardware, vulkan_works);
    assert_eq!((backend, passes), (Backend::Vulkan, 2));
    assert!(
        line.ends_with("; retried Vulkan: it failed during an earlier launch"),
        "{line}"
    );
}

#[test]
fn settings_and_the_environment_override_the_polaris_preference() {
    use Backend::{Dx12, Gl, Vulkan};
    let windows = Platform::Windows;
    for (environment, video, expected) in [
        (None, None, vec![Vulkan, Dx12]),
        (None, Some(Dx12), vec![Dx12]),
        (None, Some(Vulkan), vec![Vulkan]),
        (None, Some(Gl), vec![Gl]),
        (Some(&[Dx12][..]), Some(Vulkan), vec![Dx12]),
        (Some(&[Vulkan][..]), Some(Dx12), vec![Vulkan]),
        // Several requested APIs keep the platform's order.
        (Some(&[Vulkan, Dx12][..]), None, vec![Dx12, Vulkan]),
    ] {
        let order = launcher::graphics_backend::candidates(
            windows.automatic_backends(),
            windows.backends(),
            environment,
            video,
            &[],
        );
        let mut adapters = Vec::from(listed(DISCRETE, AMD_PCI_VENDOR, RX_570, Some(1)));
        adapters.push(candidate(Gl, DISCRETE, AMD_PCI_VENDOR));
        adapters.retain(|a| order.contains(&a.backend));
        let explicit = environment.is_some() || video.is_some();
        for adapter in &mut adapters {
            AutoPolicy::default().apply(adapter, windows, explicit);
        }
        rank(
            &mut adapters,
            windows,
            wgpu::PowerPreference::HighPerformance,
        );
        let ranked: Vec<_> = adapters.iter().map(|a| a.backend).collect();
        assert_eq!(ranked, expected, "{environment:?} {video:?}");
    }
}

#[test]
fn auto_prefers_unflagged_intel_apis_then_flagged_hardware_then_software() {
    let integrated = wgpu::DeviceType::IntegratedGpu;
    for (vulkan, dx12, expected, used, skipped) in [
        ("101.3430", "31.0.101.3430", Backend::Dx12, None, None),
        (
            "101.3429",
            "31.0.101.3429",
            Backend::Vulkan,
            None,
            Some("(Dx12)"),
        ),
        (
            "100.9126",
            "32.0.100.9126",
            Backend::Dx12,
            None,
            Some("(Vulkan)"),
        ),
        (
            "101.2111",
            "30.0.101.2111",
            Backend::Dx12,
            Some("(Dx12)"),
            Some("(Vulkan)"),
        ),
    ] {
        let hardware = || Vec::from(gpu(integrated, INTEL_PCI_VENDOR, vulkan, dx12));
        let (backend, kind, passes, line) = auto(None, hardware, |_| true);
        assert_eq!((backend, kind, passes), (expected, integrated, 1), "{dx12}");
        for (prefix, api) in [(USED, used), (SKIPPED, skipped)] {
            assert_eq!(
                line.matches(prefix).count(),
                usize::from(api.is_some()),
                "{line}"
            );
            assert!(
                api.is_none_or(|api| line.contains(&format!("{prefix}{api}: "))),
                "{line}"
            );
        }
    }
    let (backend, kind, passes, _) = auto(None, Vec::new, |_| true);
    assert_eq!(
        (backend, kind, passes),
        (Backend::Dx12, wgpu::DeviceType::Cpu, 1)
    );
}

#[test]
fn intel_without_vulkan_after_a_crash_uses_flagged_dx12_instead_of_software() {
    let integrated = wgpu::DeviceType::IntegratedGpu;
    let hardware = || {
        Vec::from(gpu(
            integrated,
            INTEL_PCI_VENDOR,
            "101.2145",
            "31.0.101.2145",
        ))
    };
    let (backend, kind, passes, line) = auto(Some(Backend::Vulkan), hardware, |_| true);
    assert_eq!((backend, kind, passes), (Backend::Dx12, integrated, 1));
    assert!(
        line.contains(&format!("{USED}(Dx12): Intel drivers older than")),
        "{line}"
    );
    assert!(!line.contains("; skipped"), "{line}");
}

/// A second pass would clear the DX12 exclusion and start the crashing API again.
#[test]
fn old_nvidia_falls_back_to_flagged_vulkan_after_a_dx12_crash() {
    let discrete = wgpu::DeviceType::DiscreteGpu;
    let hardware = || Vec::from(gpu(discrete, NVIDIA_PCI_VENDOR, "429.99", "26.21.14.2999"));
    let (backend, kind, passes, line) = auto(None, hardware, |_| true);
    assert_eq!((backend, kind, passes), (Backend::Dx12, discrete, 1));
    assert!(line.contains(&format!("{SKIPPED}(Vulkan): ")), "{line}");
    let (backend, kind, passes, line) = auto(Some(Backend::Dx12), hardware, |_| true);
    assert_eq!((backend, kind, passes), (Backend::Vulkan, discrete, 1));
    assert!(
        line.contains(&format!("{USED}(Vulkan): NVIDIA drivers older than")),
        "{line}"
    );
    assert!(!line.contains("; skipped"), "{line}");
}

#[test]
fn flagged_adapters_that_fail_are_reported_neither_used_nor_skipped() {
    let software = wgpu::DeviceType::Cpu;
    let integrated = wgpu::DeviceType::IntegratedGpu;
    let hardware = || {
        Vec::from(gpu(
            integrated,
            INTEL_PCI_VENDOR,
            "101.2111",
            "30.0.101.2111",
        ))
    };
    let (backend, kind, passes, line) = auto(None, hardware, |a| a.device_type == software);
    assert_eq!((backend, kind, passes), (Backend::Dx12, software, 1));
    assert!(
        !line.contains("driver rule") && !line.contains("; skipped"),
        "{line}"
    );
}

#[test]
fn flagged_discrete_hardware_ranks_between_other_hardware_and_software() {
    let mut adapters = [
        wgpu::DeviceType::Cpu,
        wgpu::DeviceType::DiscreteGpu,
        wgpu::DeviceType::Other,
    ]
    .map(|kind| candidate(Backend::Vulkan, kind, 0));
    adapters[1].driver_rule = Some("flagged".into());
    rank(
        &mut adapters,
        Platform::Windows,
        wgpu::PowerPreference::HighPerformance,
    );
    assert_eq!(
        adapters.map(|a| a.device_type),
        [
            wgpu::DeviceType::Other,
            wgpu::DeviceType::DiscreteGpu,
            wgpu::DeviceType::Cpu
        ]
    );
}

#[test]
fn explicit_apis_bypass_driver_rules() {
    let integrated = wgpu::DeviceType::IntegratedGpu;
    for explicit in [false, true] {
        let [intel_vulkan, intel_dx12] =
            gpu(integrated, INTEL_PCI_VENDOR, "101.2111", "30.0.101.2111");
        let [nvidia_vulkan, _] = gpu(
            wgpu::DeviceType::DiscreteGpu,
            NVIDIA_PCI_VENDOR,
            "429.99",
            "26.21.14.2999",
        );
        for mut old in [intel_vulkan, intel_dx12, nvidia_vulkan] {
            AutoPolicy::default().apply(&mut old, Platform::Windows, explicit);
            assert_eq!(old.driver_rule.is_none(), explicit);
        }
    }
}

#[test]
fn a_name_restricts_every_api_without_unnamed_fallback() {
    for backend in [Backend::Vulkan, Backend::Dx12] {
        let a = candidate(backend, wgpu::DeviceType::DiscreteGpu, 0);
        assert!(matches_request(&a, Some("TEST gpu"), false));
        assert!(!matches_request(&a, Some("missing"), false));
        assert!(!matches_request(&a, None, true));
    }
}

/// Checks that unused native objects are destroyed under their own API's sentinel.
struct DropCheck {
    root: std::path::PathBuf,
    backend: Backend,
    _token: Arc<()>,
}

impl Drop for DropCheck {
    /// Observes the active sentinel at the same point native resource destructors would run.
    fn drop(&mut self) {
        assert_eq!(
            StartupGuard::pending(&self.root).unwrap().unwrap().backend,
            self.backend
        );
    }
}

/// Builds a candidate that owns `native`, so a test can observe its release.
fn owning<T>(backend: Backend, native: T) -> Candidate<T> {
    let fixture = candidate(backend, wgpu::DeviceType::DiscreteGpu, 0);
    Candidate {
        backend,
        identity: fixture.identity,
        device_type: fixture.device_type,
        luid: None,
        driver_rule: None,
        preference: None,
        native,
    }
}

#[test]
fn unused_candidates_are_dropped_under_their_own_api_except_dx12_after_dx12() {
    use Backend::{Dx12, Vulkan};
    for (order, expected) in [
        (vec![Dx12, Dx12, Vulkan], vec![true, false, true]),
        (vec![Vulkan, Dx12], vec![true, true]),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut guard = StartupGuard::open(root.path()).unwrap();
        let (adapters, tokens): (Vec<_>, Vec<_>) = order
            .iter()
            .map(|&backend| {
                let token = Arc::new(());
                let native = DropCheck {
                    root: root.path().to_owned(),
                    backend,
                    _token: Arc::clone(&token),
                };
                (owning(backend, native), token)
            })
            .unzip();
        let selected = try_candidates(adapters, &mut guard, false, |a| Ok(a.backend)).unwrap();
        assert_eq!(selected, order[0]);
        let released: Vec<_> = tokens.iter().map(|t| Arc::strong_count(t) == 1).collect();
        assert_eq!(released, expected, "{order:?}");
        let pending = StartupGuard::pending(root.path()).unwrap().unwrap();
        assert_eq!(pending.backend, selected);
        assert_eq!(pending.stage, Stage::FirstPresentation);
    }
}

#[test]
fn unused_dx12_candidates_outlive_dx12_startup_when_another_apis_cleanup_fails() {
    let root = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(root.path()).unwrap();
    let token = Arc::new(());
    let adapters = [Backend::Dx12, Backend::Vulkan, Backend::Dx12]
        .map(|backend| owning(backend, Arc::clone(&token)))
        .into();
    let selected = try_candidates(adapters, &mut guard, false, |_| {
        for entry in std::fs::read_dir(root.path())? {
            let path = entry?.path();
            if path.extension() == Some("json".as_ref()) {
                std::fs::remove_file(&path)?;
                std::fs::create_dir(&path)?;
            }
        }
        Ok(())
    });
    assert!(selected.is_err());
    assert_eq!(Arc::strong_count(&token), 2, "only the unused DX12 stays");
}

#[test]
fn unclassified_gl_hardware_ranks_ahead_of_software_vulkan() {
    for preference in [
        wgpu::PowerPreference::None,
        wgpu::PowerPreference::LowPower,
        wgpu::PowerPreference::HighPerformance,
    ] {
        let mut adapters = vec![
            candidate(Backend::Vulkan, wgpu::DeviceType::Cpu, 0),
            candidate(Backend::Gl, wgpu::DeviceType::Other, 0),
        ];
        rank(&mut adapters, Platform::Linux, preference);
        assert_eq!(adapters[0].backend, Backend::Gl);
    }
}

#[test]
fn low_power_prefers_integrated_hardware_over_discrete_hardware() {
    for (preference, preferred) in [
        (wgpu::PowerPreference::LowPower, Backend::Vulkan),
        (wgpu::PowerPreference::HighPerformance, Backend::Dx12),
        (wgpu::PowerPreference::None, Backend::Dx12),
    ] {
        let mut adapters = vec![
            candidate(Backend::Dx12, wgpu::DeviceType::DiscreteGpu, 0),
            candidate(Backend::Vulkan, wgpu::DeviceType::IntegratedGpu, 0),
        ];
        rank(&mut adapters, Platform::Windows, preference);
        assert_eq!(adapters[0].backend, preferred);
    }
}

#[test]
fn excluded_vulkan_retries_once_when_gl_has_no_usable_adapter_or_device() {
    let allowed = [Backend::Vulkan, Backend::Gl];
    for gl_has_adapter in [false, true] {
        for vulkan_works in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut guard = StartupGuard::open(root.path()).unwrap();
            guard.recovery.recover(
                &candidate(Backend::Vulkan, wgpu::DeviceType::DiscreteGpu, 0)
                    .attempt(Stage::CreatingDevice, false),
            );
            let mut passes = Vec::new();
            let result = with_recovery(&mut guard, &allowed, false, |guard| {
                let order = launcher::graphics_backend::candidates(
                    &allowed,
                    &allowed,
                    None,
                    None,
                    guard.recovery.failed_backends(),
                );
                passes.push(order.clone());
                let mut adapters = Vec::new();
                for backend in order {
                    adapters.extend(probe_backend(guard, backend, false, || {
                        Ok(if backend == Backend::Gl && !gl_has_adapter {
                            Vec::new()
                        } else {
                            vec![candidate(backend, wgpu::DeviceType::DiscreteGpu, 0)]
                        })
                    })?);
                }
                try_candidates(adapters, guard, false, |adapter| {
                    if adapter.backend == Backend::Vulkan && vulkan_works {
                        Ok(adapter.backend)
                    } else {
                        bail!("device rejected")
                    }
                })
            });
            assert_eq!(passes, [vec![Backend::Gl], allowed.to_vec()]);
            if vulkan_works {
                assert_eq!(result.unwrap(), Backend::Vulkan);
            } else {
                assert!(result.is_err());
            }
        }
    }
}

#[test]
fn android_leaves_gles_unprobed_while_vulkan_works() {
    use Backend::{Dx12, Gl, Vulkan};
    let android = Platform::Android;
    for (platform, order, working, expected) in [
        (android, vec![Vulkan, Gl], Some(Vulkan), vec![vec![Vulkan]]),
        (
            android,
            vec![Vulkan, Gl],
            Some(Gl),
            vec![vec![Vulkan], vec![Gl]],
        ),
        (
            android,
            vec![Vulkan, Gl],
            None,
            vec![vec![Vulkan], vec![Gl]],
        ),
        (android, vec![], None, vec![vec![]]),
        (
            Platform::Windows,
            vec![Dx12, Vulkan],
            Some(Vulkan),
            vec![vec![Dx12, Vulkan]],
        ),
    ] {
        let mut probed = Vec::new();
        let result = try_apis(platform, &order, |apis| {
            probed.push(apis.to_vec());
            working
                .filter(|api| apis.contains(api))
                .context("no usable adapter")
        });
        assert_eq!(probed, expected, "{platform:?} {working:?}");
        assert_eq!(result.ok(), working);
    }
}

#[test]
fn working_fallback_and_explicit_selection_do_not_reset_exclusions() {
    for explicit in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let mut guard = StartupGuard::open(root.path()).unwrap();
        guard.recovery.recover(
            &candidate(Backend::Vulkan, wgpu::DeviceType::DiscreteGpu, 0)
                .attempt(Stage::CreatingDevice, false),
        );
        let mut calls = 0;
        let result = with_recovery(
            &mut guard,
            &[Backend::Vulkan, Backend::Gl],
            explicit,
            |_| {
                calls += 1;
                if explicit {
                    bail!("explicit API failed")
                }
                Ok(Backend::Gl)
            },
        );
        assert_eq!(calls, 1);
        assert_eq!(result.is_err(), explicit);
        assert_eq!(guard.recovery.failed_backends(), [Backend::Vulkan]);
    }
}

#[test]
fn failed_video_choice_falls_back_to_auto_without_that_api_and_reports_why() {
    for auto_succeeds in [false, true] {
        let saved = Some(Backend::Dx12);
        let mut attempts = Vec::new();
        let result = with_video_fallback(
            false,
            saved,
            None,
            Platform::Windows.automatic_backends(),
            |video, excluded| {
                attempts.push((video, excluded.to_vec()));
                if video.is_none() && auto_succeeds {
                    Ok(Backend::Vulkan)
                } else {
                    bail!("device rejected")
                }
            },
        );
        assert_eq!(
            attempts,
            [(saved, vec![]), (None, vec![Backend::Dx12])],
            "Auto must not retry the API that just failed"
        );
        match result {
            Ok((chosen, fallback)) => {
                assert!(auto_succeeds);
                assert_eq!(chosen, Backend::Vulkan);
                let fallback = fallback.expect("a replaced Video choice is reported");
                assert_eq!(fallback.requested, Backend::Dx12);
                assert!(fallback.reason.contains("device rejected"));
            }
            Err(error) => {
                assert!(!auto_succeeds);
                assert!(format!("{error:#}").contains("Dx12"));
            }
        }
    }
}

#[test]
fn video_choice_that_crashed_an_earlier_startup_goes_straight_to_auto() {
    let mut attempts = Vec::new();
    let (chosen, fallback) = with_video_fallback(
        false,
        Some(Backend::Dx12),
        Some(Backend::Dx12),
        Platform::Windows.automatic_backends(),
        |video, excluded| {
            attempts.push((video, excluded.to_vec()));
            Ok(Backend::Vulkan)
        },
    )
    .unwrap();
    assert_eq!(attempts, [(None, vec![Backend::Dx12])]);
    assert_eq!(chosen, Backend::Vulkan);
    assert_eq!(fallback.unwrap().requested, Backend::Dx12);
    // A different API's crash does not stop the saved choice.
    let (chosen, fallback) = with_video_fallback(
        false,
        Some(Backend::Dx12),
        Some(Backend::Vulkan),
        Platform::Windows.automatic_backends(),
        |video, _| Ok(video),
    )
    .unwrap();
    assert_eq!((chosen, fallback), (Some(Backend::Dx12), None));
}

/// A GPU that only runs the crashed choice must not be locked out of the menu that changes it.
#[test]
fn crashed_video_choice_is_retried_when_auto_finds_no_renderer() {
    for retry_succeeds in [true, false] {
        let mut attempts = Vec::new();
        let result = with_video_fallback(
            false,
            Some(Backend::Gl),
            Some(Backend::Gl),
            Platform::Windows.automatic_backends(),
            |video, excluded| {
                attempts.push((video, excluded.to_vec()));
                match video {
                    Some(api) if retry_succeeds => Ok(api),
                    Some(_) => bail!("OpenGL rejected"),
                    None => bail!("no DX12 or Vulkan driver"),
                }
            },
        );
        assert_eq!(
            attempts,
            [(None, vec![Backend::Gl]), (Some(Backend::Gl), vec![])]
        );
        match result {
            Ok(selected) => assert_eq!(selected, (Backend::Gl, None)),
            Err(error) => {
                assert!(!retry_succeeds);
                let error = format!("{error:#}");
                assert!(
                    error.contains("no DX12 or Vulkan driver") && error.contains("OpenGL rejected")
                );
            }
        }
    }
}

#[test]
fn a_single_automatic_api_is_retried_even_after_it_crashed() {
    for platform in [Platform::Macos, Platform::Ios, Platform::Linux] {
        let only = platform.automatic_backends()[0];
        for (crashed, succeeds) in [(Some(only), true), (Some(only), false), (None, false)] {
            let mut attempts = Vec::new();
            let result = with_video_fallback(
                false,
                Some(only),
                crashed,
                platform.automatic_backends(),
                |video, excluded| {
                    attempts.push((video, excluded.to_vec()));
                    if succeeds {
                        Ok(())
                    } else {
                        bail!("device rejected")
                    }
                },
            );
            assert_eq!(attempts, [(Some(only), vec![])], "{platform:?}");
            assert_eq!(result.is_ok(), succeeds);
            if let Ok(((), fallback)) = result {
                assert!(fallback.is_none());
            }
        }
    }
}

#[test]
fn environment_is_strict_and_successful_video_choices_do_not_retry() {
    for (environment, video, succeeds) in [
        (true, Some(Backend::Dx12), false),
        (true, None, false),
        (false, None, false),
        (false, Some(Backend::Dx12), true),
    ] {
        // The environment ignores a crashed Video choice.
        for crashed in [None, video.filter(|_| environment)] {
            let mut attempts = Vec::new();
            let result = with_video_fallback(
                environment,
                video,
                crashed,
                Platform::Windows.automatic_backends(),
                |choice, excluded| {
                    attempts.push((choice, excluded.to_vec()));
                    if succeeds {
                        Ok(())
                    } else {
                        bail!("device rejected")
                    }
                },
            );
            assert_eq!(attempts, [(video, vec![])]);
            assert_eq!(result.is_ok(), succeeds);
            if let Ok(((), fallback)) = result {
                assert!(fallback.is_none());
            }
        }
    }
}

#[test]
fn startup_summary_names_the_request_the_api_in_use_and_the_reason() {
    let fallback = VideoFallback {
        requested: Backend::Dx12,
        reason: "device rejected".into(),
    };
    let none = AutoPolicy::default();
    let line = summary(
        None,
        Some(Backend::Dx12),
        Backend::Vulkan,
        Some(&fallback),
        &none,
    );
    for expected in [
        "Dx12 from the Video setting",
        "using Vulkan",
        "device rejected",
    ] {
        assert!(line.contains(expected), "{line}");
    }
    assert!(
        summary(Some(&[Backend::Dx12]), None, Backend::Dx12, None, &none).contains("WGPU_BACKEND")
    );
    assert!(summary(None, None, Backend::Vulkan, None, &none).contains("requested Auto"));
    let mut policy = AutoPolicy::default();
    for _ in 0..2 {
        policy.unusable("test GPU (Dx12): GPU lacks VERTEX_STORAGE");
    }
    let line = summary(None, None, Backend::Vulkan, None, &policy);
    assert_eq!(
        line.matches("; cannot use test GPU (Dx12): GPU lacks VERTEX_STORAGE")
            .count(),
        1,
        "{line}"
    );
}

/// Settings must explain the driver in use, not a rule that another GPU or a translation layer over
/// the same GPU matched.
#[test]
fn settings_learn_only_the_driver_rules_of_adapters_the_launch_can_use() {
    const POLARIS: u32 = 0x67df;
    let adapter = |backend, vendor, device, driver: &str, version: &str| {
        let mut candidate = candidate(backend, wgpu::DeviceType::DiscreteGpu, vendor);
        candidate.identity.device = device;
        candidate.identity.driver = driver.into();
        candidate.identity.driver_version = version.into();
        candidate
    };
    let nvidia = |backend, driver, version| adapter(backend, NVIDIA_PCI_VENDOR, 1, driver, version);
    let describe = |active, selected: &Candidate<()>, others: &[Candidate<()>]| {
        let mut probed = ProbedAdapters::default();
        probed.add(selected);
        others.iter().for_each(|other| probed.add(other));
        let mut state = RendererState::new(active, None, 0, false);
        probed.describe(Platform::Windows, &selected.identity, &mut state);
        state
    };
    let dx12 = nvidia(Backend::Dx12, "32.0.15.9186", "32.0.15.9186");
    let old = nvidia(Backend::Vulkan, "NVIDIA", "425.31");
    let current = nvidia(Backend::Vulkan, "NVIDIA", "591.86");
    let layered = [
        nvidia(Backend::Vulkan, "NVIDIA", "591.86"),
        nvidia(Backend::Vulkan, "Dozen", "101.00"),
    ];
    let vulkan_rule = |state: RendererState| state.driver_rule(Backend::Vulkan);

    let alone = describe(Backend::Dx12, &dx12, std::slice::from_ref(&old));
    assert!(vulkan_rule(alone).is_some());
    assert_eq!(alone.driver_rule(Backend::Dx12), None);
    let other_gpu = adapter(Backend::Vulkan, NVIDIA_PCI_VENDOR, 2, "NVIDIA", "425.31");
    assert_eq!(
        vulkan_rule(describe(
            Backend::Dx12,
            &dx12,
            std::slice::from_ref(&other_gpu)
        )),
        None
    );
    for (active, selected) in [(Backend::Vulkan, &current), (Backend::Dx12, &dx12)] {
        assert_eq!(
            vulkan_rule(describe(active, selected, &layered)),
            None,
            "{active:?}"
        );
    }
    assert!(
        vulkan_rule(describe(
            Backend::Vulkan,
            &old,
            std::slice::from_ref(&current)
        ))
        .is_some()
    );

    let polaris = |backend| {
        adapter(
            backend,
            AMD_PCI_VENDOR,
            POLARIS,
            "AMD proprietary driver",
            "2.0.353",
        )
    };
    let state = describe(
        Backend::Dx12,
        &polaris(Backend::Dx12),
        &[polaris(Backend::Vulkan)],
    );
    assert_eq!(vulkan_rule(state), None);
    assert_eq!(state.preferred, Some(Backend::Vulkan));
}
