use super::*;
use serde_json::{Value, json};

/// Builds an original straight path whose duration is twelve seconds at sixteen blocks per second.
fn route() -> Route {
    Route {
        name: "flight".into(),
        start: [0., 80., 0.],
        end: [192., 80., 0.],
        yaw: -90.,
        pitch: 20.,
        vertical_fov: 70.,
        speed: 16.,
    }
}

/// Makes a loss-free trace with a stall that ends beyond the intended flight window.
fn trace_fixture() -> Value {
    let mut events = vec![json!({"name": "benchmark_path_start", "ts": 0, "ph": "X", "dur": 0})];
    for (i, seconds) in [0., 2., 3., 16., 17.].into_iter().enumerate() {
        events
            .push(json!({"name": "frame_start", "ts": seconds * 1e6, "frame_id": i+1, "ph": "i"}));
    }
    events
        .push(json!({"name": "main_frame", "ts": 2100000, "dur": 12000, "frame_id": 2, "ph": "X"}));
    events.push(json!({"name": "gpu_frame", "ts": 3100000, "cat": "gpu_readback", "ph": "C", "frame_id": null,
        "args": {"duration_ns": 1000000}}));
    json!({"truncated": false, "dropped_events": 0, "overwritten_events": 0, "traceEvents": events})
}

#[test]
fn measured_frames_keep_the_successor_interval_after_the_route_deadline() {
    let result = trace::reduce(&trace_fixture(), &[route()], 2.).unwrap();
    assert_eq!(result.frames[0].frames, 2);
    assert_eq!(result.frames[0].seconds, 14.);
    assert_eq!(result.frames[0].max_ms, 13000.);
    assert_eq!(result.phases[0]["overrun_seconds"], 2.);
    assert_eq!(
        result.phases[0]["cpu_stage_spans"]["main_frame"]["mean_ms"],
        12.
    );
    assert_eq!(result.phases[0]["gpu_origin_ids"], "unavailable");
    assert_eq!(
        result.phases[0]["gpu_received_samples"]["gpu_frame"]["samples"],
        1
    );
}

#[test]
fn lost_frames_overwritten_traces_and_unclosed_intervals_are_rejected() {
    let mut trace = trace_fixture();
    trace["dropped_events"] = json!(1);
    assert!(trace::reduce(&trace, &[route()], 2.).is_err());
    trace = trace_fixture();
    trace["traceEvents"][3]["frame_id"] = json!(99);
    assert!(trace::reduce(&trace, &[route()], 2.).is_err());
    trace = trace_fixture();
    trace["traceEvents"]
        .as_array_mut()
        .unwrap()
        .retain(|event| event["ts"].as_f64().unwrap() < 14e6);
    assert!(trace::reduce(&trace, &[route()], 2.).is_err());
}

/// Builds the required comparison envelope without fabricating a real hardware observation.
fn comparison_fixture() -> (Value, Value) {
    let hardware = json!({"os_version": "test OS", "cpu": {"name": "test CPU"}, "gpu": {
        "name": "test GPU", "backend": "test", "driver": "test driver"}});
    let conditions = json!({"scenario": "test scene", "render_distance": 12, "window": [1920,1080],
        "vsync": false, "offscreen": true, "repeats": 1, "warmup_s": 2, "power": "ac", "backend": "test"});
    let report = json!({"conditions": conditions, "hardware": hardware,
        "frames": [{"phase": "flight", "frames": 2}]});
    let manifest = json!({"comparison_key": {
        "machine_id": "test machine", "hardware": hardware, "scene": "scene hash", "server": "server hash",
        "cache": "cache hash", "semantics": "test semantics", "instrumentation": "test instrumentation",
        "server_placement": "same_machine", "conditions": conditions, "routes": [{"name": "flight"}],
        "settings": {"camera": {"viewport": [1920,1080], "projection": "test projection"},
            "video": {"native_video_options": "test video"}}
    }});
    (report, manifest)
}

#[test]
fn comparison_rejects_unknown_conditions_changed_routes_and_missing_phases() {
    let (a, am) = comparison_fixture();
    assert!(report::compatible(&a, &am, &a, &am).is_ok());
    for pointer in [
        "/comparison_key/machine_id",
        "/comparison_key/hardware/gpu/driver",
    ] {
        let mut bad = am.clone();
        *bad.pointer_mut(pointer).unwrap() = Value::Null;
        assert!(report::compatible(&a, &bad, &a, &bad).is_err());
    }
    let mut changed = am.clone();
    changed["comparison_key"]["routes"][0]["speed"] = json!(32);
    assert!(report::compatible(&a, &am, &a, &changed).is_err());
    let mut missing = a.clone();
    missing["frames"] = json!([]);
    assert!(report::compatible(&a, &am, &missing, &am).is_err());
    let mut resized = a.clone();
    resized["conditions"]["window"] = json!([1280, 720]);
    assert!(report::compatible(&a, &am, &resized, &am).is_err());
}

#[test]
fn routes_have_constant_speed_after_settling_and_reject_bad_inputs() {
    let mut route = route();
    let path = route.path(2.).unwrap();
    assert_eq!(path.duration(), 14.);
    assert_eq!(path.sample(2.).unwrap().position[0], 0.);
    assert_eq!(path.sample(8.).unwrap().position[0], 96.);
    route.speed = 0.;
    assert!(route.path(2.).is_err());
}

#[test]
fn readiness_square_fits_the_server_delivery_circle() {
    for radius in 1..=64_u32 {
        let square = plan::resident_square_radius(radius);
        assert!(2 * square * square <= radius * radius);
        assert!(2 * (square + 1) * (square + 1) > radius * radius);
    }
    assert_eq!(plan::resident_square_radius(12), 8);
}

#[test]
fn effective_radius_compares_numeric_values_across_wire_representations() {
    let plan = Plan {
        binary: "client".into(),
        server_binary: "server".into(),
        frozen_world: "world".into(),
        user_template: "user".into(),
        machine_id: "test".into(),
        power: "ac".into(),
        window: [1920, 1080],
        render_distance: 12,
        warmup_s: 2.,
        routes: vec![route()],
        scene: None,
        matrix: None,
    };
    let mut state = json!({
        "window": {"physical": plan.window, "hidden": true},
        "video": {"render_scale_percent": 100, "render_distance": 12, "render_distance_blocks": 192},
        "pacing": {"uncapped": true, "display_sync": false}, "gpu": {"name": "test"},
        "render_distance_blocks": 192.0,
    });
    assert!(run::validate_effective(&state, &plan).is_ok());
    state["render_distance_blocks"] = json!(128.0);
    assert!(run::validate_effective(&state, &plan).is_err());
    state["render_distance_blocks"] = Value::Null;
    state["video"]["render_distance_blocks"] = Value::Null;
    assert!(run::validate_effective(&state, &plan).is_err());
}

#[test]
fn disposable_profiles_pin_native_resolution_without_replacing_a_choice() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("config/settings.json");
    let pinned = || {
        run::pin_native_resolution(root.path()).unwrap();
        files::read::<Value>(&path).unwrap()
    };
    assert_eq!(pinned(), json!({"values": {"render_resolution": 100}}));
    let mut template = json!({"schema": 3, "values": {"render_distance": 12}});
    std::fs::write(&path, template.to_string()).unwrap();
    template["values"]["render_resolution"] = json!(100);
    assert_eq!(pinned(), template);
    template["values"]["render_resolution"] = json!(50);
    std::fs::write(&path, template.to_string()).unwrap();
    assert_eq!(pinned(), template);
}

#[test]
fn memory_includes_descendants_without_charging_unrelated_processes() {
    assert_eq!(
        observe::family_rss("10 1 100\n11 10 200\n12 11 300\n13 1 999\n", 10).unwrap(),
        600 * 1024
    );
    assert!(observe::family_rss("11 10 200", 10).is_err());
}

/// A reused PID would otherwise charge the client for processes older than it.
#[test]
fn windows_memory_skips_processes_older_than_their_listed_parent() {
    let process = |started, resident, private| observe::Process {
        started,
        resident,
        private,
    };
    let processes = std::collections::BTreeMap::<u32, _>::from([
        (10, process(50, 100, 80)),
        (11, process(60, 20, 10)),
        (12, process(60, 3, 2)),
        (20, process(40, 5000, 5000)),
        (21, process(70, 7000, 7000)),
        (30, process(90, 9000, 9000)),
    ]);
    // 20 names a dead parent whose PID the client now has, 21 is its child, 13 has exited.
    let parents = [
        (12, 11),
        (11, 10),
        (10, 1),
        (20, 10),
        (21, 20),
        (30, 1),
        (13, 10),
    ];
    let read = |pid: u32| processes.get(&pid).copied();
    assert_eq!(
        observe::owned_memory(&parents, 10, read),
        Ok(observe::Memory {
            resident: 123,
            private: Some(92),
        })
    );
    assert!(observe::owned_memory(&parents, 13, read).is_err());
    assert!(observe::owned_memory(&parents[..2], 10, read).is_err());
    assert!(observe::owned_memory(&parents, 10, |_| Some(process(50, 0, 0))).is_err());
}

#[test]
fn private_bytes_are_reported_only_where_they_were_sampled() {
    let metrics = |memory, samples| {
        let mut metrics = std::collections::BTreeMap::new();
        let summary = observe::memory_summary(memory, samples, 0);
        report::add_memory(&mut metrics, &summary).unwrap();
        metrics.into_keys().collect::<Vec<_>>()
    };
    let memory = |private| observe::Memory {
        resident: 1 << 20,
        private,
    };
    assert_eq!(metrics(memory(None), 1), ["memory.rss_peak_mb"]);
    assert_eq!(
        metrics(memory(Some(1 << 20)), 1),
        ["memory.private_peak_mb", "memory.rss_peak_mb"]
    );
    assert!(metrics(observe::Memory::default(), 0).is_empty());
}

#[test]
fn frozen_world_copy_is_stable_and_never_changes_the_source() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("fixture"), b"original fixture").unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    let hash = files::copy_tree(&source, &first).unwrap();
    assert_eq!(hash, files::copy_tree(&source, &second).unwrap());
    std::fs::write(first.join("fixture"), b"changed copy").unwrap();
    assert_eq!(
        std::fs::read(source.join("fixture")).unwrap(),
        b"original fixture"
    );
}

/// Decodes the Windows matrix from the documentation's axes.
fn windows_matrix() -> matrix::Matrix {
    serde_json::from_value(json!({
        "backends": ["dx12", "vulkan"], "culling": ["gpu", "cpu"],
        "dx12_compilers": ["dxc", "fxc"], "repeats": 3
    }))
    .unwrap()
}

#[test]
fn windows_matrix_crosses_compilers_with_dx12_only_and_pins_every_override() {
    let cells = windows_matrix().cells("windows").unwrap();
    let names: Vec<_> = cells.iter().map(matrix::Renderer::name).collect();
    assert_eq!(
        names,
        [
            "dx12-gpu-cull-dxc",
            "dx12-gpu-cull-fxc",
            "dx12-cpu-cull-dxc",
            "dx12-cpu-cull-fxc",
            "vulkan-gpu-cull",
            "vulkan-cpu-cull",
        ]
    );
    let env = |index: usize| {
        cells[index]
            .env()
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let expected = |entries: &[(&str, &str)]| {
        entries
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    assert_eq!(
        env(0),
        expected(&[
            ("WGPU_BACKEND", "dx12"),
            ("WGPU_DX12_COMPILER", "dxc"),
            (render_api::CPU_CULLING_ENV, "0"),
        ])
    );
    assert_eq!(
        env(5),
        expected(&[
            ("WGPU_BACKEND", "vulkan"),
            (render_api::CPU_CULLING_ENV, "1"),
        ])
    );
}

#[test]
fn matrices_reject_unsupported_backends_empty_axes_and_repeated_cells() {
    assert!(windows_matrix().cells("linux").is_err());
    assert!(windows_matrix().cells("macos").is_err());
    let cells = |value: Value, os: &str| {
        serde_json::from_value::<matrix::Matrix>(value)
            .unwrap()
            .cells(os)
    };
    assert_eq!(
        cells(json!({"backends": ["vulkan"]}), "linux")
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        cells(json!({"backends": ["metal"]}), "macos")
            .unwrap()
            .len(),
        1
    );
    for bad in [
        json!({"backends": []}),
        json!({"backends": ["vulkan"], "culling": []}),
        json!({"backends": ["vulkan"], "repeats": 0}),
        json!({"backends": ["vulkan", "vulkan"]}),
    ] {
        assert!(cells(bad.clone(), "windows").is_err(), "{bad}");
    }
}

#[test]
fn plans_without_a_matrix_still_decode() {
    let mut plan = json!({
        "binary": "bin/cinnabar", "server_binary": "bin/server", "frozen_world": "world",
        "user_template": "user", "machine_id": "test", "power": "ac", "window": [1920, 1080],
        "render_distance": 12, "warmup_s": 2, "routes": [route()],
    });
    assert!(
        serde_json::from_value::<Plan>(plan.clone())
            .unwrap()
            .matrix
            .is_none()
    );
    plan["matrix"] = json!({"backends": ["dx12"]});
    assert!(
        serde_json::from_value::<Plan>(plan)
            .unwrap()
            .matrix
            .is_some()
    );
}

/// Decodes a plan that names only the FFA scene, with `extra` fields added.
fn ffa_plan(extra: Value) -> Result<Plan, String> {
    let mut plan = json!({
        "binary": "bin/cinnabar", "server_binary": "bin/server", "frozen_world": "world",
        "user_template": "user", "machine_id": "test", "power": "ac", "window": [1920, 1080],
        "render_distance": 12, "warmup_s": 2, "scene": "ffa_crowd",
    });
    plan.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let mut plan: Plan = serde_json::from_value(plan).map_err(|e| e.to_string())?;
    plan.resolve_scene()?;
    Ok(plan)
}

#[test]
fn the_ffa_scene_supplies_its_route_and_rejects_others() {
    let plan = ffa_plan(json!({})).unwrap();
    assert_eq!(plan.routes.len(), 1);
    assert_eq!(plan.routes[0].name, Scene::FfaCrowd.name());
    assert_eq!(json!(Scene::FfaCrowd), json!(Scene::FfaCrowd.name()));
    assert_eq!(
        plan.routes[0].path(plan.warmup_s).unwrap().duration(),
        plan.warmup_s + 12.
    );
    assert!(ffa_plan(json!({"matrix": {"backends": ["vulkan"]}})).is_ok());
    assert!(ffa_plan(json!({"routes": [route()]})).is_err());
    assert!(ffa_plan(json!({"scene": "unknown"})).is_err());
}

#[test]
fn the_ffa_scene_stages_a_crowd_the_ready_wait_can_reach() {
    let stage = Scene::FfaCrowd.stage().unwrap();
    assert_eq!(
        stage.commands(),
        [
            "/tp -120.5 64 41.5",
            "/hudfixture",
            "/actorburst 48 ffa at -100 63 40",
        ]
    );
    let developer_control::protocol::Condition::Entity { matches, radius } = stage.ready() else {
        panic!("readiness must wait for a staged player");
    };
    assert_eq!(matches, "Fixture 048");
    let radius = radius.unwrap();
    let from_center =
        |point: [f32; 3]| (point[0] - stage.center[0]).hypot(point[2] - stage.center[2]);
    // The server keeps the crowd within 16 blocks of its center.
    assert!(from_center(stage.park) + 16. < radius);
    assert!(from_center([0.; 3]) - 16. > radius);

    let args = scene::server_args(Some(Scene::FfaCrowd));
    assert!(args.contains(&"-actor-burst".into()) && args.contains(&"adventure".into()));
    let args = scene::server_args(None);
    assert!(!args.contains(&"-actor-burst".into()) && args.contains(&"creative".into()));
}

#[test]
fn ffa_reports_name_the_scene_and_compare_only_with_the_same_staging() {
    let plan = ffa_plan(json!({})).unwrap();
    let output = tempfile::tempdir().unwrap();
    files::write(&output.path().join("stages.json"), &trace_fixture()).unwrap();
    let state = json!({
        "title_ms": 900., "world_ms": 2500., "build_profile": "release",
        "gpu": {"name": "test GPU", "backend": "test", "driver": "test driver"},
        "camera": {"viewport": [1920, 1080], "projection": "test projection"},
        "video": {"native_video_options": "test video"},
    });
    report::write(
        output.path(),
        &plan,
        None,
        &state,
        std::slice::from_ref(&state),
        json!({"os_version": "test OS", "cpu": {"name": "test CPU"}}),
        json!({}),
        trace::reduce(&trace_fixture(), &plan.routes, plan.warmup_s).unwrap(),
        json!({"binary": "client", "server": "server", "scene": "world", "cache": "user"}),
    )
    .unwrap();
    let read = |name: &str| files::read::<Value>(&output.path().join(name)).unwrap();
    let (report, manifest) = (read("report.json"), read("manifest.json"));
    assert_eq!(report["conditions"]["scenario"], "ffa_crowd:world");
    assert_eq!(report["frames"][0]["phase"], "ffa_crowd");
    assert!(report["metrics"]["fps.ffa_crowd.low_1pct_fps"].is_object());
    assert!(report::compatible(&report, &manifest, &report, &manifest).is_ok());

    let mut smaller = manifest.clone();
    smaller["comparison_key"]["staged_scene"]["players"] = json!(8);
    assert!(report::compatible(&report, &manifest, &report, &smaller).is_err());
}

/// A fallback would otherwise file one renderer's frames under another's name.
#[test]
fn cells_fail_when_the_client_used_another_backend_compiler_or_culling_path() {
    let cells = windows_matrix().cells("windows").unwrap();
    let (dxc, cpu, vulkan) = (cells[0], cells[2], cells[4]);
    assert!(
        dxc.check_backend(&json!({"gpu": {"backend": "Dx12"}}))
            .is_ok()
    );
    assert!(
        dxc.check_backend(&json!({"gpu": {"backend": "Vulkan"}}))
            .is_err()
    );
    assert!(dxc.check_backend(&json!({})).is_err());

    let line = |compiler: &str| format!("{} {compiler}\r\n", render_api::DX12_COMPILER_LOG);
    assert!(dxc.check_compiler(&line("dxc")).is_ok());
    assert!(dxc.check_compiler(&(line("dxc") + &line("fxc"))).is_err());
    assert!(dxc.check_compiler("").is_err());
    assert!(vulkan.check_compiler("").is_ok());

    let gpu_culled = [json!({"gpu_received_samples": {"gpu_cull_early": {}}})];
    let untimed = [json!({"gpu_received_samples": {"gpu_frame": {}}})];
    assert_eq!(dxc.check_culling(&gpu_culled), Ok(true));
    assert_eq!(dxc.check_culling(&untimed), Ok(false));
    assert_eq!(cpu.check_culling(&untimed), Ok(false));
    assert!(cpu.check_culling(&gpu_culled).is_err());
}

#[test]
fn matrix_cells_compare_across_renderers_but_not_across_gpus_or_builds() {
    let run = |renderer: Value, backend: &str, driver: &str| {
        let (mut report, mut manifest) = comparison_fixture();
        for conditions in [
            &mut report["conditions"],
            &mut manifest["comparison_key"]["conditions"],
        ] {
            conditions["backend"] = json!(backend);
        }
        for hardware in [
            &mut report["hardware"],
            &mut manifest["comparison_key"]["hardware"],
        ] {
            hardware["gpu"]["backend"] = json!(backend);
            hardware["gpu"]["driver"] = json!(driver);
        }
        manifest["comparison_key"]["renderer"] = renderer;
        manifest["hashes"] = json!({"binary": "client hash"});
        (report, manifest)
    };
    let (a, am) = run(json!({"backend": "dx12"}), "Dx12", "32.0.15");
    let (b, bm) = run(json!({"backend": "vulkan"}), "Vulkan", "NVIDIA");
    assert!(report::compatible(&a, &am, &b, &bm).is_ok());

    let mut rebuilt = bm.clone();
    rebuilt["hashes"]["binary"] = json!("other client");
    assert!(report::compatible(&a, &am, &b, &rebuilt).is_err());

    let (mut other, mut other_manifest) = (b.clone(), bm.clone());
    other["hardware"]["gpu"]["name"] = json!("integrated GPU");
    other_manifest["comparison_key"]["hardware"]["gpu"]["name"] = json!("integrated GPU");
    assert!(report::compatible(&a, &am, &other, &other_manifest).is_err());

    // Without a declared renderer, a backend change is still an uncontrolled difference.
    let (c, cm) = run(Value::Null, "Dx12", "32.0.15");
    let (d, dm) = run(Value::Null, "Vulkan", "NVIDIA");
    assert!(report::compatible(&c, &cm, &d, &dm).is_err());
}

#[test]
fn windows_paths_lose_only_their_verbatim_prefix() {
    for (path, expected) in [
        (r"\\?\C:\bench\bin", r"C:\bench\bin"),
        (r"\\?\UNC\host\share\bin", r"\\host\share\bin"),
        (r"\\?\Volume{guid}\bin", r"\\?\Volume{guid}\bin"),
        ("/tmp/bench", "/tmp/bench"),
    ] {
        let path = files::without_verbatim_prefix(path.into());
        assert_eq!(path.to_str(), Some(expected));
    }
}

#[test]
fn plan_executables_gain_the_platform_suffix_only_when_needed() {
    let root = tempfile::tempdir().unwrap();
    let base = root.path();
    std::fs::write(base.join("cinnabar.exe"), b"client").unwrap();
    let resolve = |name: &str, suffix| files::executable(base, Path::new(name), suffix);
    assert_eq!(resolve("cinnabar", ".exe"), base.join("cinnabar.exe"));
    assert_eq!(resolve("cinnabar.exe", ".exe"), base.join("cinnabar.exe"));
    assert_eq!(resolve("cinnabar", ""), base.join("cinnabar"));
    assert_eq!(resolve("missing", ".exe"), base.join("missing"));
}

#[test]
fn windows_host_identity_requires_every_field() {
    let host = json!({"cpu": " Test CPU ", "ram_bytes": 17_179_869_184_u64,
        "version": "10.0.22631", "revision": 4602});
    assert_eq!(
        observe::windows_host(&host.to_string()).unwrap(),
        (
            "Test CPU".to_owned(),
            17_179_869_184,
            "Windows 10.0.22631.4602".to_owned()
        )
    );
    for field in ["cpu", "ram_bytes", "version", "revision"] {
        let mut missing = host.clone();
        missing[field] = Value::Null;
        assert!(
            observe::windows_host(&missing.to_string()).is_err(),
            "{field}"
        );
    }
}

/// Exercises each platform's native probes, including the Windows calls no fixture reaches.
#[test]
fn host_probes_read_this_machine_and_process() {
    let hardware = observe::hardware().unwrap();
    assert!(hardware["ram_mb"].as_f64().unwrap() > 0.);
    assert!(!hardware["os_version"].as_str().unwrap().is_empty());
    let memory = observe::sample_family(std::process::id()).unwrap();
    assert!(memory.resident > 0);
    assert_eq!(memory.private.is_some_and(|bytes| bytes > 0), cfg!(windows));
}
