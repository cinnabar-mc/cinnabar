use super::*;
use render_model::{UiPublication, UiRebuildCauses};

fn ms(millis: f64) -> Duration {
    Duration::from_secs_f64(millis / 1e3)
}

fn times(median: f64) -> Option<Percentiles> {
    Some(Percentiles {
        median: ms(median),
        p99: ms(median * 2.0),
    })
}

fn adapter(name: &str, driver: &str) -> Adapter {
    Adapter {
        name: name.into(),
        backend: "Dx12".into(),
        kind: "DiscreteGpu".into(),
        driver: driver.into(),
        ..Adapter::default()
    }
}

fn spread(frames: usize, median: f64) -> Option<FrameTimes> {
    Some(FrameTimes {
        frames,
        mean: ms(median * 1.25),
        times: times(median)?,
    })
}

fn row(name: &str, depth: usize, mean: Duration) -> StageRow {
    StageRow {
        name: name.into(),
        depth,
        mean,
    }
}

/// Thirteen builds, two of them for two causes at once, with more causes than the report lists.
fn ui_publications() -> UiPublicationCounts {
    let mut counts = UiPublicationCounts::default();
    let mut both = UiRebuildCauses::from(UiRebuildCause::UiRuntime);
    both.insert(UiRebuildCause::PlayerState);
    for (publication, frames) in [
        (UiPublication::Built(both), 2),
        (UiPublication::Built(UiRebuildCause::PlayerState.into()), 7),
        (UiPublication::Built(UiRebuildCause::AnimClock.into()), 1),
        (UiPublication::Built(UiRebuildCause::AnimFade.into()), 2),
        (UiPublication::Built(UiRebuildCause::Viewport.into()), 1),
        (UiPublication::Repeated, 40),
        (UiPublication::PoseOnly, 3),
    ] {
        for _ in 0..frames {
            counts.record(publication);
        }
    }
    counts
}

fn frame_map(frame: f64, main: f64) -> FrameMap {
    FrameMap {
        main_non_tick: spread(2_000, main),
        main_tick: spread(1_000, main * 2.0),
        tick_stages: vec![("actor_preparation".into(), Duration::from_micros(851))],
        between_updates: spread(3_000, (frame - main).max(0.0)),
        lanes: vec![
            LaneStages {
                name: "Main".into(),
                stages: vec![
                    row("main_update", 0, ms(3.0)),
                    row("actor_publication", 1, ms(2.0)),
                    row("actor_animation", 2, ms(1.5)),
                    row("audio", 1, Duration::from_nanos(400)),
                    row("main_first", 0, ms(0.25)),
                ],
                unattributed: Some(ms(0.5)),
            },
            LaneStages {
                name: "Between updates".into(),
                stages: Vec::new(),
                unattributed: Some(Duration::ZERO),
            },
            LaneStages {
                name: "Overlapping".into(),
                stages: Vec::new(),
                unattributed: None,
            },
        ],
    }
}

/// A 144 Hz uncapped machine whose medians are `[frame, main, render, gpu]` milliseconds.
fn report([frame, main, render, gpu]: [f64; 4]) -> PerformanceReport {
    let nvidia = adapter("NVIDIA GeForce RTX 4070", "32.0.15.6094");
    PerformanceReport {
        build: Build {
            product: "Cinnabar".into(),
            version: "1.2.3".into(),
            commit: "0123456789ab".into(),
            profile: "release".into(),
            os: "Windows build 22631.4460 (23H2)".into(),
            arch: "x86_64".into(),
        },
        hardware: Hardware {
            cpu: Some("Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz".into()),
            threads: Some(8),
            memory_bytes: Some(16 << 30),
            power: Some("AC".into()),
            adapters: vec![
                nvidia.clone(),
                adapter("Intel(R) UHD Graphics 630", "31.0.101.333"),
            ],
            chosen: Some(nvidia),
            selection: Some("Renderer API: requested Auto; using Dx12; reason: first".into()),
            video_memory_bytes: Some(12 << 30),
        },
        display: Display {
            refresh_hz: Some(144.0),
            resolution: Some([2560, 1440]),
            window_mode: "Windowed".into(),
            present_mode: "Immediate".into(),
            frame_latency: Some(2),
            vrr: "not detected (setting Off)".into(),
            frame_cap: None,
            held_at_refresh: false,
        },
        settings: Settings {
            in_world: true,
            requested_render_distance: Some(24),
            granted_render_distance: Some(12),
            requested_msaa: Some(8),
            actual_msaa: Some(4),
            render_scale_percent: Some(100),
            dynamic_render_scale_maximum: None,
            active_mods: 3,
            renderer: "Vanilla".into(),
            terrain: Some("MultiDrawIndirect, Gpu culling".into()),
        },
        recent: Some(Recent {
            menus_only: false,
            menus: None,
            covered: Duration::from_secs(60),
            average_fps: 1e3 / frame,
            one_percent_low_fps: 500.0 / frame,
            frame: times(frame).unwrap(),
            main: times(main),
            render: times(render),
            gpu: times(gpu),
            slowest_stages: vec![("world_stream".into(), ms(2.5))],
            gpu_passes: vec![("opaque".into(), ms(1.25))],
            ui_publications: ui_publications(),
            fast_replay: ReplayCounts::default(),
            raw_hal: ReplayCounts::default(),
            slow_frames: 31,
            hitches: 7,
            hard_hitches: 2,
            hard_hitch_means: Some(HardHitchMeans {
                main: ms(48.0),
                between_updates: ms(6.5),
                surface_wait: ms(4.25),
                slowest_stages: vec![
                    ("ui_publication".into(), ms(31.0)),
                    ("world_stream".into(), ms(9.25)),
                    ("audio".into(), Duration::from_nanos(400)),
                ],
                stages_after_main: vec![
                    ("render_tail".into(), ms(5.0)),
                    ("render_present".into(), ms(3.5)),
                    ("render_submit".into(), ms(1.0)),
                    ("render_device_poll".into(), ms(0.5)),
                ],
            }),
            frame_map: frame_map(frame, main),
        }),
    }
}

#[test]
fn every_section_reaches_the_text() {
    let text = report([20.0, 18.0, 5.0, 6.0]).text(None);
    for expected in [
        "Cinnabar performance report",
        "[Build & OS]\nVersion: 1.2.3 | commit 0123456789ab | release\n",
        "OS: Windows build 22631.4460 (23H2) | x86_64",
        "[Hardware]\nCPU: Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz | threads 8\nRAM: 16.0 GiB\nPower: AC\n",
        "- NVIDIA GeForce RTX 4070 | Dx12 | DiscreteGpu | driver 32.0.15.6094\n",
        "- Intel(R) UHD Graphics 630 | Dx12 | DiscreteGpu | driver 31.0.101.333\n",
        "GPU used: NVIDIA GeForce RTX 4070 | Dx12 |",
        "Renderer API: requested Auto; using Dx12; reason: first\n",
        "VRAM: 12.0 GiB\nSoftware adapter: no\n",
        "[Display]\nRefresh rate: 144.00 Hz | window 2560x1440 | Windowed\n",
        "Present mode: Immediate | frame latency 2 | VRR: not detected (setting Off)\nFrame cap: none\n",
        "[Settings]\nScene: in a world\nRender distance: 24 requested | 12 granted\n",
        "MSAA: 8x requested | 4x actual\nRender scale: 100%\nRenderer: Vanilla\nActive mods: 3\n",
        "Terrain: MultiDrawIndirect, Gpu culling\n",
        "[Last 60 seconds]\nFPS: 50 average | 25 1% low | 60 s measured\n",
        "Frame: 20.00 ms median | 40.00 ms p99\nMain thread: 18.00 ms median",
        "Render thread: 5.00 ms median",
        "GPU: 6.00 ms median | 12.00 ms p99\n",
        "Slowest stages (mean per frame): world_stream 2.50 ms\n",
        "GPU passes (last timed frame): opaque 1.25 ms\n",
        "HUD publication: 13 built / 40 repeated / 3 pose-only \
         (top rebuild causes: player_state 9, animation 3, ui_runtime 2; \
         animation by: anim_fade 2, anim_clock 1)\n\
         Slow frames: 31 | hitches 7 | hard hitches 2\n\
         Hard hitch time (mean per hard hitch): main 48.00 ms | between updates 6.50 ms | surface wait 4.25 ms\n\
         Slowest stages before main ended (mean per hard hitch): ui_publication 31.00 ms, world_stream 9.25 ms\n\
         Stages after main ended (mean per hard hitch): render_tail 5.00 ms, render_present 3.50 ms, render_submit 1.00 ms, render_device_poll 0.50 ms\n",
        "[Bottleneck]\nCPU-bound\n",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in:\n{text}");
    }
    assert!(!text.contains(PLACEHOLDER), "{text}");
}

/// Overlapping Metal pass times can total far more than the frame, so the line must say so.
#[test]
fn gpu_passes_are_marked_overlapping_only_on_metal() {
    let mut report = report([32.0, 6.0, 5.0, 31.0]);
    report.recent.as_mut().unwrap().gpu_passes = vec![
        ("gpu_ui".into(), ms(29.81)),
        ("gpu_opaque".into(), ms(19.93)),
    ];
    for (metal, heading) in [
        (true, "GPU passes (last timed frame, overlapping on Metal)"),
        (false, "GPU passes (last timed frame)"),
    ] {
        report.hardware.chosen.as_mut().unwrap().metal = metal;
        let text = report.text(None);
        let expected = format!("\n{heading}: gpu_ui 29.81 ms, gpu_opaque 19.93 ms\n");
        assert!(text.contains(&expected), "missing {expected:?} in:\n{text}");
    }
}

/// The map ends the report, with nested stages indented and unnamed time always shown.
#[test]
fn the_frame_map_lists_each_lane_under_the_limiting_one() {
    let text = report([20.0, 18.0, 5.0, 6.0]).text(None);
    let expected = "\n\n[Critical-path frame map]\n\
        MAIN-BOUND | main 18.00 ms | between updates 2.00 ms | render 5.00 ms | GPU 6.00 ms (medians)\n\
        Main (non-tick): 18.00 ms median / 36.00 ms p99 / 22.50 ms mean (2000 frames) | \
        Main (tick): 36.00 ms median / 72.00 ms p99 / 45.00 ms mean (1000 frames)\n\
        Tick stages (mean per tick): actor_preparation 0.851 ms\n\
        Between updates (frame - main): 2.00 ms median / 4.00 ms p99 / 2.50 ms mean (3000 frames)\n\
        Main stages (mean per frame)\n\
        - main_update 3.00 ms\n\
        \x20 - actor_publication 2.00 ms\n\
        \x20   - actor_animation 1.50 ms\n\
        - main_first 0.25 ms\n\
        - unattributed 0.50 ms\n\
        Between updates stages (mean per frame)\n\
        - unattributed 0.00 ms\n";
    assert!(text.ends_with(expected), "missing {expected:?} in:\n{text}");
}

#[test]
fn the_longest_lane_limits_the_frame() {
    for (medians, expected) in [
        ([20.0, 18.0, 5.0, 6.0], LimitingLane::Main),
        ([20.0, 4.0, 17.0, 6.0], LimitingLane::Render),
        ([20.0, 4.0, 5.0, 19.0], LimitingLane::Gpu),
        ([20.0, 4.0, 5.0, 6.0], LimitingLane::Wait),
    ] {
        let report = report(medians);
        assert_eq!(report.limiting_lane(), Some(expected), "{medians:?}");
        assert!(
            report
                .text(None)
                .contains(&format!("\n{} | ", expected.label()))
        );
    }
    let mut capped = report([16.7, 15.0, 5.0, 6.0]);
    capped.display.frame_cap = Some(ms(1e3 / 60.0));
    assert_eq!(capped.limiting_lane(), Some(LimitingLane::Wait));
    assert_eq!(PerformanceReport::default().limiting_lane(), None);
}

#[test]
fn a_report_without_hard_hitches_omits_their_breakdown() {
    let mut report = report([20.0, 18.0, 5.0, 6.0]);
    let recent = report.recent.as_mut().unwrap();
    recent.hard_hitches = 0;
    recent.hard_hitch_means = None;
    let text = report.text(None);
    assert!(text.contains("hard hitches 0\n\n[Bottleneck]\n"), "{text}");
}

/// Capped menu frames once hid gameplay's own rate, so the report never mixes the two.
#[test]
fn menu_frames_are_listed_apart_or_named_when_alone() {
    const ALONE: &str = "No gameplay measured; these are menu and loading frames\n";
    let mut report = report([3.0, 2.8, 1.0, 0.9]);
    assert!(!report.text(None).contains("enus and loading"));
    let recent = report.recent.as_mut().unwrap();
    recent.menus = Some(MenuFrames {
        covered: ms(3_600.0),
        average_fps: 165.0,
        one_percent_low_fps: 98.0,
        frame: times(6.06).unwrap(),
    });
    let text = report.text(None);
    assert!(
        text.contains(
            "Menus and loading (left out above): 165 FPS average | 98 1% low | \
             frame 6.06 ms median | 12.12 ms p99 | 3.6 s measured\n"
        ),
        "{text}"
    );
    assert!(!text.contains(ALONE), "{text}");
    let recent = report.recent.as_mut().unwrap();
    recent.menus = None;
    recent.menus_only = true;
    let text = report.text(None);
    assert!(
        text.contains(&format!("[Last 60 seconds]\n{ALONE}FPS: ")),
        "{text}"
    );
}

#[test]
fn replay_rates_follow_hud_publication_and_rank_misses_per_path() {
    let mut report = report([20.0, 18.0, 5.0, 6.0]);
    let recent = report.recent.as_mut().unwrap();
    recent.raw_hal = ReplayCounts {
        hits: 72,
        misses: vec![("ui_unsupported", 18)],
    };
    assert!(!report.text(None).contains("Fast replay:"));
    report.recent.as_mut().unwrap().fast_replay = ReplayCounts {
        hits: 90,
        misses: vec![
            ("input_event", 1),
            ("streaming", 2),
            ("tick_due", 4),
            ("hud_unsettled", 3),
        ],
    };
    let text = report.text(None);
    let mut lines = text
        .lines()
        .skip_while(|line| !line.starts_with("HUD publication:"));
    assert_eq!(
        lines.nth(1),
        Some(
            "Fast replay: 90/100 hit (90.0%) (top misses: tick_due 4, hud_unsettled 3, streaming 2) | raw HAL: 72/90 hit (80.0%) (top misses: ui_unsupported 18)"
        )
    );
    let recent = report.recent.as_mut().unwrap();
    recent.raw_hal = ReplayCounts::default();
    recent.fast_replay.misses.clear();
    assert!(
        report
            .text(None)
            .lines()
            .any(|line| line == "Fast replay: 90/90 hit (100.0%)")
    );
}

#[test]
fn hud_publication_is_listed_only_for_published_frames() {
    let line = |counts: UiPublicationCounts| {
        let mut report = report([20.0, 18.0, 5.0, 6.0]);
        report.recent.as_mut().unwrap().ui_publications = counts;
        let text = report.text(None);
        text.lines()
            .find(|line| line.starts_with("HUD publication"))
            .map(str::to_owned)
    };
    assert_eq!(line(UiPublicationCounts::default()), None);
    let mut idle = UiPublicationCounts::default();
    idle.record(UiPublication::Repeated);
    assert_eq!(
        line(idle).as_deref(),
        Some("HUD publication: 0 built / 1 repeated / 0 pose-only")
    );
}

#[test]
fn a_dynamic_render_scale_names_its_maximum() {
    let mut report = report([20.0, 18.0, 5.0, 6.0]);
    report.settings.render_scale_percent = Some(75);
    report.settings.dynamic_render_scale_maximum = Some(100);
    let text = report.text(None);
    assert!(
        text.contains("Render scale: 75% | dynamic, up to 100%\n"),
        "{text}"
    );
}

#[test]
fn the_longest_processor_names_the_bottleneck() {
    for (medians, expected) in [
        ([20.0, 18.0, 5.0, 6.0], Bottleneck::CpuBound),
        ([20.0, 4.0, 17.0, 6.0], Bottleneck::CpuBound),
        ([20.0, 4.0, 5.0, 19.0], Bottleneck::GpuBound),
        ([20.0, 4.0, 5.0, 6.0], Bottleneck::Unclear),
    ] {
        assert_eq!(report(medians).bottleneck(), Some(expected), "{medians:?}");
    }
}

#[test]
fn unmeasured_gpu_time_is_not_blamed_on_the_cpu() {
    let mut report = report([20.0, 4.0, 5.0, 0.0]);
    report.recent.as_mut().unwrap().gpu = None;
    assert_eq!(report.bottleneck(), Some(Bottleneck::Unclear));
    assert!(report.text(None).contains("GPU: not measured\n"));
}

#[test]
fn holding_the_cap_is_capped_and_missing_it_is_not() {
    let mut report = report([16.7, 15.0, 5.0, 6.0]);
    report.display.frame_cap = Some(ms(1e3 / 60.0));
    assert_eq!(report.bottleneck(), Some(Bottleneck::FrameCapped));
    assert!(report.text(None).contains("Frame cap: 60 FPS\n"));
    // Missing the cap, or gameplay far faster than the cap of the menu it was reported from.
    for median in [24.0, 5.0] {
        report.recent.as_mut().unwrap().frame.median = ms(median);
        assert_eq!(report.bottleneck(), Some(Bottleneck::CpuBound), "{median}");
    }
}

/// A driver cap at the refresh rate would otherwise read as unclear.
#[test]
fn a_driver_refresh_cap_is_named_unless_the_client_caps_frames_itself() {
    let mut report = report([6.03, 3.32, 1.08, 0.88]);
    report.display.refresh_hz = Some(165.0);
    assert_eq!(report.bottleneck(), Some(Bottleneck::Unclear));
    report.display.held_at_refresh = true;
    assert_eq!(report.limiting_lane(), Some(LimitingLane::Wait));
    let text = report.text(None);
    assert!(
        text.contains(
            "[Bottleneck]\nDisplay/driver-capped (held at display refresh with V-Sync off; \
             check GPU driver Vertical Sync or G-SYNC settings)\n"
        ),
        "{text}"
    );
    report.display.frame_cap = Some(ms(1e3 / 165.0));
    assert_eq!(report.bottleneck(), Some(Bottleneck::FrameCapped));
}

#[test]
fn a_software_adapter_outranks_every_other_verdict() {
    let mut report = report([20.0, 4.0, 5.0, 19.0]);
    report.display.frame_cap = Some(ms(20.0));
    report.hardware.chosen.as_mut().unwrap().software = true;
    assert_eq!(report.bottleneck(), Some(Bottleneck::SoftwareRendering));
    assert!(report.text(None).contains("Software adapter: yes\n"));
}

#[test]
fn a_steady_rate_above_the_refresh_is_healthy() {
    let mut report = report([4.0, 3.5, 2.0, 3.0]);
    report.recent.as_mut().unwrap().one_percent_low_fps = 130.0;
    assert_eq!(report.bottleneck(), Some(Bottleneck::Healthy));
    report.recent.as_mut().unwrap().one_percent_low_fps = 40.0;
    assert_eq!(report.bottleneck(), Some(Bottleneck::CpuBound));
}

#[test]
fn missing_facts_print_without_a_verdict() {
    let text = PerformanceReport::default().text(None);
    assert!(text.contains("CPU: not reported | threads not reported\nRAM: not reported\n"));
    assert!(text.contains("GPUs found:\n- not reported\nGPU used: not reported\n"));
    assert!(text.contains("[Bottleneck]\nNot enough data\n"));
}

/// Free-form renderer and driver text can carry anything the player's machine put in it.
#[test]
fn private_text_never_reaches_the_report() {
    let mut report = report([20.0, 18.0, 5.0, 6.0]);
    report.hardware.selection = Some(
        "reason: C:\\Users\\Alice Smith\\AppData\\dxc.dll missing\n\
         D:\\Profiles\\alice\\cache; play.example.net:19132; 203.0.113.7; \
         gamertag=\"Private Player\"; xuid 2535400000000000; alice@example.invalid"
            .into(),
    );
    report.settings.renderer = "shader pack Private Player".into();
    report.hardware.adapters[0].driver_info = "/home/alice/mesa".into();
    let text = report.text(Some("D:\\Profiles\\alice\\"));
    for private in [
        "Alice",
        "alice",
        "example.net",
        "19132",
        "203.0.113.7",
        "Private Player",
        "2535400000000000",
    ] {
        assert!(!text.contains(private), "leaked {private:?} in:\n{text}");
    }
    assert!(text.contains(PLACEHOLDER));
    assert!(text.contains("driver 32.0.15.6094"), "{text}");
}

/// An all-digit device ID after a colon would be redacted as a host's port.
#[test]
fn pci_ids_survive_redaction_and_are_left_out_when_unreported() {
    let mut report = report([20.0, 18.0, 5.0, 6.0]);
    for (pci, expected) in [
        (
            [0x1002, 0x7340],
            "| DiscreteGpu | PCI 0x1002/0x7340 | driver",
        ),
        (
            [0x1002, 0x67df],
            "| DiscreteGpu | PCI 0x1002/0x67df | driver",
        ),
        ([0, 0], "| DiscreteGpu | driver"),
    ] {
        report.hardware.chosen.as_mut().unwrap().pci = pci;
        let text = report.text(None);
        let used = text.lines().find(|line| line.starts_with("GPU used: "));
        assert!(used.is_some_and(|line| line.contains(expected)), "{text}");
    }
}

/// Text escaped past the redaction limit is withheld instead of copied raw.
#[test]
fn unredactable_lines_are_withheld() {
    let mut value = "play.example.net".to_owned();
    for _ in 0..=crash_report::redact::MAX_ESCAPE_DEPTH + 1 {
        value = serde_json::to_string(&value).unwrap();
    }
    let mut report = report([20.0, 18.0, 5.0, 6.0]);
    report.hardware.selection = Some(value);
    let text = report.text(None);
    assert!(!text.contains("example"), "{text}");
    assert!(text.contains("[Bottleneck]\nCPU-bound\n"));
}
