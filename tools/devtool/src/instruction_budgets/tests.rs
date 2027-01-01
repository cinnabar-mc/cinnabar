use super::{
    budget_files::{Budget, load, package_of, refresh, write},
    policy::{Row, Status, accepted_reason, compare, enforce, report},
    *,
};

const MESH: &str = "meshing::it budgets::instruction_budget_mesh";
const SCENE: &str = "render-model scene::instruction_budget_scene";
const RECORD: Update = Update {
    record: true,
    ratchet: false,
};
const RATCHET: Update = Update {
    record: false,
    ratchet: true,
};

/// A budget with a recorded count, or a pending one.
fn budget(instructions: Option<u64>) -> Budget {
    Budget {
        instructions,
        ..Budget::default()
    }
}

fn counters(entries: &[(&str, u64)]) -> BTreeMap<String, u64> {
    entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), *value))
        .collect()
}

/// Files each budget under its own package.
fn budgets(entries: &[(&str, Budget)]) -> Budgets {
    let mut budgets = Budgets::new();
    for (id, budget) in entries {
        budgets
            .entry(package_of(id).to_owned())
            .or_default()
            .insert((*id).to_owned(), budget.clone());
    }
    budgets
}

/// Counts from a CI run with the budgeted profile.
fn counts(entries: &[(&str, u64)]) -> Counts {
    Counts {
        toolchain: "rustc 1.0.0".into(),
        profile: PERF_PROFILE.into(),
        ci: true,
        tests: entries
            .iter()
            .map(|(id, instructions)| {
                let measurement = Measurement {
                    instructions: *instructions,
                    counters: BTreeMap::new(),
                };
                ((*id).to_owned(), measurement)
            })
            .collect(),
    }
}

/// Judges one test's instruction count against its budget and optional merge-base count.
fn judge(budget: Budget, base: Option<u64>, measured: u64, accepted: bool) -> Row {
    let base = base.map(|base| counts(&[(MESH, base)]));
    let mut rows = compare(
        &budgets(&[(MESH, budget)]),
        &counts(&[(MESH, measured)]),
        base.as_ref(),
        accepted,
    );
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

fn args(line: &str) -> Vec<String> {
    line.split_whitespace().map(str::to_owned).collect()
}

#[test]
fn improvements_pass_and_are_reported() {
    for base in [None, Some(100_000)] {
        let row = judge(budget(Some(100_000)), base, 87_700, false);
        assert_eq!(row.status, Status::Improved);
        assert!(!row.status.fails());
        assert_eq!(row.label(), "IMPROVED (-12.3%)");
        assert!(report(&[row], &[]).contains("IMPROVED (-12.3%)"));
    }
}

#[test]
fn increases_over_the_merge_base_fail_past_the_tolerance() {
    let within = judge(budget(Some(100_000)), Some(100_000), 101_000, false);
    assert_eq!(within.status, Status::Within);
    let over = judge(budget(Some(100_000)), Some(100_000), 101_001, false);
    assert_eq!(over.status, Status::OverBase);
    assert!(over.status.fails());
}

/// Two small increases that only fail together must not fail the second pull request.
#[test]
fn drift_already_on_the_merge_base_is_not_blamed_on_the_change() {
    let row = judge(budget(Some(100_000)), Some(100_600), 101_200, false);
    assert_eq!(row.status, Status::Within);
}

#[test]
fn drift_past_the_ceiling_fails_even_when_the_change_is_small_or_accepted() {
    let at = judge(budget(Some(100_000)), Some(102_500), 103_000, false);
    assert_eq!(at.status, Status::Within);
    for accepted in [false, true] {
        let over = judge(budget(Some(100_000)), Some(102_900), 103_001, accepted);
        assert_eq!(over.status, Status::OverCeiling);
        assert!(over.status.fails());
    }
    let without_base = judge(budget(Some(100_000)), None, 103_001, false);
    assert_eq!(without_base.status, Status::OverCeiling);
}

/// A merge base already past the ceiling must not block changes that leave it alone or improve it.
#[test]
fn drift_past_the_ceiling_on_the_merge_base_does_not_fail_unchanged_or_improved_counts() {
    let judged = |base, measured| judge(budget(Some(100_000)), base, measured, false);
    let improved = judged(Some(106_000), 103_500);
    assert_eq!(improved.status, Status::Improved);
    assert!(!improved.status.fails());
    assert_eq!(improved.label(), "IMPROVED (-2.4%)");
    let unchanged = judged(Some(106_000), 106_000);
    assert_eq!(unchanged.status, Status::Within);
    assert!(!unchanged.status.fails());

    assert_eq!(judged(Some(106_000), 106_001).status, Status::OverCeiling);
    assert_eq!(judged(None, 106_000).status, Status::OverCeiling);
}

#[test]
fn a_test_can_widen_its_tolerance_but_never_narrow_it() {
    let with_tolerance = |tolerance_percent| Budget {
        tolerance_percent: Some(tolerance_percent),
        ..budget(Some(100_000))
    };
    let noisy = |measured| judge(with_tolerance(5.0), Some(100_000), measured, false).status;
    assert_eq!(noisy(105_000), Status::Within);
    assert_eq!(noisy(105_001), Status::OverCeiling);
    let strict = judge(with_tolerance(0.1), Some(100_000), 100_900, false);
    assert_eq!(strict.status, Status::Within);
}

#[test]
fn a_stated_reason_accepts_an_increase_over_the_merge_base() {
    let row = judge(budget(Some(103_000)), Some(100_000), 103_000, true);
    assert_eq!(row.status, Status::Accepted);
    assert!(!row.status.fails());

    assert_eq!(
        accepted_reason("Adds rain.\n\n  perf-accepted: rain needs a second pass \n"),
        Some("rain needs a second pass")
    );
    assert_eq!(accepted_reason("perf-accepted:"), None);
    assert_eq!(accepted_reason("perf-accepted: <reason>"), None);
    assert_eq!(accepted_reason("Use a `perf-accepted: x` line."), None);
}

#[test]
fn pending_budgets_pass_until_recorded_but_still_compare_with_the_merge_base() {
    let pending = judge(budget(None), None, 500, false);
    assert_eq!(pending.status, Status::Pending);
    assert!(!pending.status.fails());
    assert!(report(&[pending], &[]).contains("--record"));
    assert_eq!(
        judge(budget(None), Some(100_000), 110_000, false).status,
        Status::OverBase
    );

    let improved = judge(budget(None), Some(100_000), 90_000, false);
    assert_eq!(improved.label(), "IMPROVED (-10.0%)");
    assert!(
        report(&[improved], &[]).contains("--record"),
        "the budget is still pending"
    );
}

/// The check's exit follows recorded budgets; a pending one only reports, whatever it measured.
#[test]
fn enforcement_passes_kept_and_pending_budgets_and_fails_exceeded_ones() {
    let measured = counts(&[(MESH, 103_000), (SCENE, 900)]);
    let rows = |mesh| {
        let committed = budgets(&[(MESH, budget(mesh)), (SCENE, budget(None))]);
        compare(&committed, &measured, None, false)
    };
    assert!(enforce(&rows(Some(100_000))).is_ok());
    assert!(enforce(&rows(None)).is_ok());

    let exceeded = enforce(&rows(Some(99_000))).unwrap_err().to_string();
    assert!(
        exceeded.contains(&format!(
            "{MESH} instructions: over ceiling; measured 103000, budget 99000 (+4.04%), \
             no merge base"
        )),
        "{exceeded}"
    );
    assert!(!exceeded.contains(SCENE), "{exceeded}");
}

/// A count over its ceiling can sit close to the merge base, so both changes must show.
#[test]
fn failures_show_the_change_from_the_merge_base_and_the_budget() {
    let row = judge(budget(Some(100_000)), Some(103_500), 104_000, false);
    let failure = enforce(std::slice::from_ref(&row)).unwrap_err().to_string();
    assert!(
        failure.contains("measured 104000, budget 100000 (+4.00%), merge base 103500 (+0.48%)"),
        "{failure}"
    );
    let table = report(&[row], &[]);
    assert!(
        table.contains("| 103500 | 100000 | 104000 | +0.48% | +4.00% | **over ceiling** |"),
        "{table}"
    );
}

#[test]
fn unbudgeted_tests_and_budgets_without_a_test_fail() {
    let rows = compare(
        &budgets(&[(MESH, budget(Some(10)))]),
        &counts(&[(SCENE, 10)]),
        None,
        true,
    );
    let statuses: Vec<_> = rows
        .iter()
        .map(|row| (row.id.as_str(), row.status))
        .collect();
    assert_eq!(
        statuses,
        [(MESH, Status::Stale), (SCENE, Status::Unbudgeted)]
    );
    assert!(rows.iter().all(|row| row.status.fails()));
}

#[test]
fn work_counters_allow_no_increase() {
    let limits = Budget {
        counters: counters(&[
            ("allocations", 0),
            ("gone", 0),
            ("hud_builds", 0),
            ("poses", 9),
        ]),
        ..budget(Some(100))
    };
    let mut measured = counts(&[(MESH, 100)]);
    measured.tests.get_mut(MESH).unwrap().counters = counters(&[
        ("allocations", 0),
        ("hud_builds", 1),
        ("new", 0),
        ("poses", 8),
    ]);
    let rows = compare(&budgets(&[(MESH, limits)]), &measured, None, true);
    let statuses: Vec<_> = rows
        .iter()
        .map(|row| (row.metric.as_str(), row.status))
        .collect();
    assert_eq!(
        statuses,
        [
            ("instructions", Status::Within),
            ("allocations", Status::Within),
            ("gone", Status::Stale),
            ("hud_builds", Status::OverCounter),
            ("new", Status::Unbudgeted),
            ("poses", Status::Improved),
        ]
    );
    assert!(Status::OverCounter.fails());
}

/// Growth under the committed limit is still growth over the merge base.
#[test]
fn work_counters_may_not_grow_over_the_merge_base_without_a_reason() {
    let judge_poses = |base, measured, accepted| {
        let limits = Budget {
            counters: counters(&[("poses", 10)]),
            ..budget(Some(100))
        };
        let with_poses = |poses| {
            let mut counted = counts(&[(MESH, 100)]);
            counted.tests.get_mut(MESH).unwrap().counters = counters(&[("poses", poses)]);
            counted
        };
        let mut rows = compare(
            &budgets(&[(MESH, limits)]),
            &with_poses(measured),
            Some(&with_poses(base)),
            accepted,
        );
        assert_eq!(rows.len(), 2);
        rows.remove(1)
    };
    let grown = judge_poses(5, 8, false);
    assert_eq!(grown.status, Status::OverCounter);
    assert!(grown.status.fails());
    let accepted = judge_poses(5, 8, true);
    assert_eq!(accepted.status, Status::Accepted);
    assert!(!accepted.status.fails());
    for row in [grown, accepted] {
        assert!(!report(&[row], &[]).contains("IMPROVED"));
    }

    assert_eq!(judge_poses(5, 11, true).status, Status::OverCounter);
    assert_eq!(judge_poses(5, 5, false).status, Status::Within);
    assert_eq!(judge_poses(5, 4, false).label(), "IMPROVED (-20.0%)");
}

/// Counts from another profile say nothing about the recorded ones, but work stays exact.
#[test]
fn another_profile_compares_only_work_counters() {
    let limits = Budget {
        counters: counters(&[("allocations", 0)]),
        ..budget(Some(100))
    };
    let mut measured = counts(&[(MESH, 900)]);
    measured.profile = "release".into();
    measured.tests.get_mut(MESH).unwrap().counters = counters(&[("allocations", 1)]);
    let statuses: Vec<_> = compare(&budgets(&[(MESH, limits)]), &measured, None, false)
        .iter()
        .map(|row| row.status)
        .collect();
    assert_eq!(statuses, [Status::NotCompared, Status::OverCounter]);
}

#[test]
fn merge_base_counts_need_the_same_toolchain_and_profile() {
    let measured = counts(&[(MESH, 100)]);
    let mut notes = Vec::new();
    assert!(comparable_base(measured.clone(), &measured, &mut notes).is_some());
    assert!(notes.is_empty());
    let mut older = measured.clone();
    older.toolchain = "rustc 0.9.0".into();
    assert_eq!(comparable_base(older, &measured, &mut notes), None);
    assert!(notes[0].contains("rustc 0.9.0"));
}

#[test]
fn recording_fills_pending_budgets_and_never_changes_recorded_ones() {
    let committed = budgets(&[
        (MESH, budget(None)),
        ("meshing gone::instruction_budget_gone", budget(Some(5))),
        (SCENE, budget(Some(100))),
    ]);
    let new = "world light::instruction_budget_light";
    let measured = counts(&[(MESH, 70), (SCENE, 900), (new, 30)]);
    assert_eq!(
        refresh(&committed, &measured, RECORD),
        budgets(&[
            (MESH, budget(Some(70))),
            (SCENE, budget(Some(100))),
            (new, budget(Some(30)))
        ])
    );
}

#[test]
fn the_ratchet_only_lowers_budgets() {
    let with_poses = |instructions: Option<u64>, poses| Budget {
        counters: counters(&[("poses", poses)]),
        ..budget(instructions)
    };
    let measure = |instructions, poses| {
        let mut measured = counts(&[(MESH, instructions)]);
        measured.tests.get_mut(MESH).unwrap().counters = counters(&[("poses", poses)]);
        measured
    };
    let ratchet = |committed: Budget, measured: &Counts| {
        refresh(&budgets(&[(MESH, committed)]), measured, RATCHET)
    };
    let recorded = || with_poses(Some(100_000), 9);
    assert_eq!(
        ratchet(recorded(), &measure(90_000, 8)),
        budgets(&[(MESH, with_poses(Some(90_000), 8))])
    );
    for unchanged in [measure(99_500, 9), measure(150_000, 12)] {
        assert_eq!(
            ratchet(recorded(), &unchanged),
            budgets(&[(MESH, recorded())])
        );
    }
    assert_eq!(
        ratchet(with_poses(None, 9), &measure(90_000, 9)),
        budgets(&[(MESH, with_poses(None, 9))]),
        "recording is a separate step"
    );
}

/// Otherwise a noisy test's luckiest run becomes a budget its ordinary runs miss.
#[test]
fn the_ratchet_ignores_drops_within_a_tests_own_tolerance() {
    let noisy = |instructions| {
        let budget = Budget {
            tolerance_percent: Some(5.0),
            ..budget(Some(instructions))
        };
        budgets(&[(MESH, budget)])
    };
    let ratchet = |measured| refresh(&noisy(100_000), &counts(&[(MESH, measured)]), RATCHET);
    assert_eq!(ratchet(96_000), noisy(100_000));
    assert_eq!(ratchet(94_000), noisy(94_000));
}

#[test]
fn only_ci_counts_from_the_budgeted_profile_are_recorded() {
    let measured = counts(&[(MESH, 1)]);
    assert!(require_recordable(&measured).is_ok());
    for rejected in [
        Counts {
            ci: false,
            ..measured.clone()
        },
        Counts {
            profile: "release".into(),
            ..measured.clone()
        },
    ] {
        assert!(require_recordable(&rejected).is_err());
    }
}

#[test]
fn budget_files_round_trip_and_name_the_packages_to_build() {
    let directory = tempfile::tempdir().unwrap();
    let committed = budgets(&[
        (SCENE, budget(None)),
        (
            MESH,
            Budget {
                counters: counters(&[("allocations", 0)]),
                ..budget(Some(7))
            },
        ),
    ]);
    write(directory.path(), &committed).unwrap();
    fs::write(directory.path().join("README.md"), "ignored").unwrap();
    let loaded = load(directory.path()).unwrap();
    assert_eq!(loaded, committed);
    assert_eq!(
        package_args(&loaded),
        ["-p", "meshing", "-p", "render-model"]
    );

    let mut emptied = committed;
    emptied.get_mut("render-model").unwrap().clear();
    write(directory.path(), &emptied).unwrap();
    assert_eq!(
        package_args(&load(directory.path()).unwrap()),
        ["-p", "meshing"]
    );
}

#[test]
fn invalid_budget_files_are_rejected_by_name() {
    for (text, problem) in [
        ("{}", "has no budgets"),
        (
            r#"{"world a::instruction_budget_a": {"instructions": 1}}"#,
            "belongs in world.json",
        ),
        (
            r#"{"meshing a::plain": {"instructions": 1}}"#,
            "is not a budget test",
        ),
        (
            r#"{"meshing a::instruction_budget_a": {}}"#,
            "missing field `instructions`",
        ),
        (
            r#"{"meshing a::instruction_budget_a": {"instructions": 1, "counter": {}}}"#,
            "unknown field `counter`",
        ),
        (
            r#"{"meshing a::instruction_budget_a": {"instructions": 1, "tolerance_percent": -1.0}}"#,
            "invalid tolerance_percent",
        ),
    ] {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("meshing.json"), text).unwrap();
        let message = load(directory.path()).unwrap_err().to_string();
        assert!(message.contains(problem), "{text}: {message}");
        assert!(message.contains("meshing.json"), "{message}");
    }
}

/// Package-scoped discovery cannot see budget tests elsewhere, so the manifests must agree.
#[test]
fn budget_files_must_match_the_crates_that_use_test_instructions() {
    let metadata = |users: &[&str]| {
        let mut packages = vec![serde_json::json!({
            "name": "runner",
            "dependencies": [{"name": "test-instructions", "kind": null}],
        })];
        packages.extend(users.iter().map(|name| {
            serde_json::json!({
                "name": name,
                "dependencies": [{"name": "test-instructions", "kind": "dev"}],
            })
        }));
        serde_json::json!({ "packages": packages }).to_string()
    };
    let committed = budgets(&[(MESH, budget(None))]);
    assert!(require_budget_files(&metadata(&["meshing"]), &committed).is_ok());
    let missing = require_budget_files(&metadata(&["meshing", "world"]), &committed);
    assert!(missing.unwrap_err().to_string().contains("world.json"));
    let stale = require_budget_files(&metadata(&[]), &committed);
    assert!(stale.unwrap_err().to_string().contains("meshing.json"));
}

/// Catches a crate added without its budget file in the ordinary tests, without Valgrind.
#[test]
fn committed_budget_files_match_the_workspace() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let metadata = output(
        Command::new(env!("CARGO"))
            .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
            .current_dir(&root),
        "cargo metadata",
    )
    .unwrap();
    let committed = load(&root.join(BUDGET_DIR)).unwrap();
    assert!(!committed.is_empty());
    require_budget_files(&metadata, &committed).unwrap();
}

#[test]
fn command_lines_select_one_action() {
    let check = |line: &str| match parse(&args(line)).unwrap() {
        Action::Check(options) => options,
        other => panic!("{line}: {other:?}"),
    };
    let defaults = check("");
    assert_eq!(defaults.profile, PERF_PROFILE);
    assert_eq!(defaults.fail_on, FailOn::Increase);
    let options =
        check("--out o --base-counts b --accepted-in a --fail-on never --cargo-profile release");
    assert_eq!(
        options,
        CheckOptions {
            out: Some("o".into()),
            base_counts: Some("b".into()),
            accepted_in: Some("a".into()),
            fail_on: FailOn::Never,
            profile: "release".into(),
        }
    );
    assert_eq!(
        parse(&args("--packages-with-budgets")).unwrap(),
        Action::ListPackages
    );
    assert_eq!(
        parse(&args("--ratchet --counts c")).unwrap(),
        Action::Update {
            counts: "c".into(),
            update: RATCHET
        }
    );
    for line in [
        "--record",
        "--counts c",
        "--out",
        "--fail-on change",
        "--update",
    ] {
        assert!(parse(&args(line)).is_err(), "{line}");
    }
}

#[test]
fn work_counters_are_read_from_a_shared_log() {
    let marker = test_instructions::COUNTER_MARKER;
    let log = format!(
        "==7== Callgrind\ntest a::instruction_budget_a ... {marker}allocations=0\n{marker}poses=12\nok\n"
    );
    assert_eq!(
        work_counters(&log).unwrap(),
        counters(&[("allocations", 0), ("poses", 12)])
    );
    assert!(work_counters(&format!("{marker}poses=many\n")).is_err());
    assert!(work_counters(&format!("{marker}poses=1\n{marker}poses=1\n")).is_err());
}

#[test]
fn reads_the_collected_total_from_a_callgrind_profile() {
    let profile = "version: 1\ncreator: callgrind-3.22.0\nevents: Ir\nfn=(1) work\n5 7\nsummary: 10902579\ntotals: 10902579\n";
    assert_eq!(callgrind_total(profile), Some(10_902_579));
    assert_eq!(callgrind_total("events: Ir\n"), None);
}

#[test]
fn listing_keeps_only_matching_tests_with_their_binaries() {
    let listing = r#"{
        "rust-suites": {
            "meshing::it": {
                "binary-path": "/build/perf/deps/it-1",
                "cwd": "/repo/crates/meshing",
                "testcases": {
                    "budgets::instruction_budget_mesh": {"filter-match": {"status": "matches"}},
                    "mesh::other": {"filter-match": {"status": "mismatch", "reason": "expression"}}
                }
            },
            "empty": {"binary-path": "/x", "cwd": "/y", "testcases": {}}
        }
    }"#;
    assert_eq!(
        parse_listing(listing).unwrap(),
        [BudgetTest {
            id: MESH.into(),
            name: "budgets::instruction_budget_mesh".into(),
            binary: "/build/perf/deps/it-1".into(),
            cwd: "/repo/crates/meshing".into(),
        }]
    );
}

#[test]
fn nextest_listing_only_exposes_completed_cargo_messages() {
    let listing = r#"{"rust-suites":{}}"#;
    let artifact = r#"{"reason":"compiler-artifact","fresh":true,"filenames":["/target/perf/build/meshing/0123456789abcdef/out/libmeshing.rlib"]}"#;
    let finished = r#"{"reason":"build-finished","success":true}"#;
    let messages = format!("{artifact}\n{finished}");
    let stdout = format!("{messages}\n{listing}\n");
    assert_eq!(split_listing(&stdout), (Some(messages.as_str()), listing));

    let stdout = format!("{artifact}\n{listing}\n");
    assert_eq!(split_listing(&stdout), (None, listing));
    let failed = r#"{"reason":"build-finished","success":false}"#;
    let stdout = format!("{artifact}\n{failed}\n{listing}\n");
    assert_eq!(split_listing(&stdout), (None, listing));
    assert_eq!(split_listing(listing), (None, listing));
}
