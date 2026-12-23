use super::*;
use launcher::graphics_backend::{INTEL_PCI_VENDOR, NVIDIA_PCI_VENDOR};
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
    for vendor in [NVIDIA_PCI_VENDOR, 0x1002, INTEL_PCI_VENDOR] {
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

/// One integrated Intel GPU listed by both APIs with the version each reports.
fn intel(vulkan: &str, dx12: &str) -> Vec<Candidate<()>> {
    [(Backend::Vulkan, vulkan), (Backend::Dx12, dx12)]
        .map(|(api, version)| {
            let mut gpu = candidate(api, wgpu::DeviceType::IntegratedGpu, INTEL_PCI_VENDOR);
            gpu.identity.driver_version = version.into();
            gpu
        })
        .into()
}

#[test]
fn auto_moves_old_intel_drivers_to_vulkan_then_software_in_one_pass() {
    for (vulkan, dx12, expected, skips) in [
        ("101.3430", "31.0.101.3430", (Backend::Dx12, false), 0),
        ("101.3429", "31.0.101.3429", (Backend::Vulkan, false), 1),
        ("101.2111", "30.0.101.2111", (Backend::Dx12, true), 2),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut guard = StartupGuard::open(root.path()).unwrap();
        let mut passes = 0;
        let mut skipped = Vec::new();
        let allowed = Platform::Windows.automatic_backends();
        let selected = with_recovery(&mut guard, allowed, false, |guard| {
            passes += 1;
            let mut adapters = intel(vulkan, dx12);
            adapters.push(candidate(Backend::Dx12, wgpu::DeviceType::Cpu, 0x1414));
            adapters.retain(|a| {
                let skip = driver_skip(a, Platform::Windows, false);
                skipped.extend(skip.clone());
                skip.is_none()
            });
            rank(
                &mut adapters,
                Platform::Windows,
                wgpu::PowerPreference::HighPerformance,
            );
            try_candidates(adapters, guard, false, |a| {
                Ok((a.backend, a.device_type == wgpu::DeviceType::Cpu))
            })
        })
        .unwrap();
        assert_eq!(selected, expected, "{dx12}");
        assert_eq!((passes, skipped.len()), (1, skips), "{dx12}");
        let line = summary(None, None, selected.0, None, &skipped);
        assert_eq!(line.matches("; skipped test GPU (").count(), skips);
        assert_eq!(line.contains("(Dx12): Intel drivers older"), skips > 0);
    }
}

#[test]
fn explicit_apis_bypass_driver_rules() {
    let old_intel = intel("101.2111", "30.0.101.2111");
    let mut old_nvidia = candidate(
        Backend::Vulkan,
        wgpu::DeviceType::DiscreteGpu,
        NVIDIA_PCI_VENDOR,
    );
    old_nvidia.identity.driver_version = "429.99".into();
    for gpu in old_intel.iter().chain([&old_nvidia]) {
        assert!(driver_skip(gpu, Platform::Windows, false).is_some());
        assert!(driver_skip(gpu, Platform::Windows, true).is_none());
    }
}

#[test]
fn blocklisted_vulkan_is_removed_before_trying_working_dx12() {
    let root = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(root.path()).unwrap();
    let mut adapters = intel("100.9126", "32.0.100.9126");
    assert!(
        adapters
            .iter()
            .all(|a| driver_skip(a, Platform::Windows, true).is_none())
    );
    adapters.retain(|a| driver_skip(a, Platform::Windows, false).is_none());
    assert_eq!(adapters.len(), 1);
    let selected = try_candidates(adapters, &mut guard, false, |a| Ok(a.backend)).unwrap();
    assert_eq!(selected, Backend::Dx12);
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
    let line = summary(
        None,
        Some(Backend::Dx12),
        Backend::Vulkan,
        Some(&fallback),
        &[],
    );
    for expected in [
        "Dx12 from the Video setting",
        "using Vulkan",
        "device rejected",
    ] {
        assert!(line.contains(expected), "{line}");
    }
    assert!(
        summary(Some(&[Backend::Dx12]), None, Backend::Dx12, None, &[]).contains("WGPU_BACKEND")
    );
    assert!(summary(None, None, Backend::Vulkan, None, &[]).contains("requested Auto"));
}
