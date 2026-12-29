use super::*;
use mod_render::FogSuppression;

const NONE: FogSuppression = FogSuppression {
    air: false,
    water: false,
    lava: false,
    powder_snow: false,
};
const ALL: FogSuppression = FogSuppression {
    air: true,
    water: true,
    lava: true,
    powder_snow: true,
};

fn source(init: &str, frame: &str, denied: bool) -> String {
    let package = include_str!("../../../mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    include_str!("fog.wat")
        .replace("$ENVIRONMENT", &format!("{name}/environment@{version}"))
        .replace("$ERROR", if denied { "1" } else { "0" })
        .replace("$INIT", init)
        .replace("$FRAME", frame)
}

fn load(init: &str, frame: &str, granted: bool) -> (tempfile::TempDir, ModHost) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("fog.wat");
    std::fs::write(&path, source(init, frame, !granted)).unwrap();
    let host = ModHost::load_with_grants(
        &path,
        ModGrants {
            environment: granted,
            ..Default::default()
        },
    )
    .unwrap();
    (directory, host)
}

#[test]
fn fog_suppression_is_denied_without_the_environment_grant() {
    let (_directory, mut host) = load("i32.const 15 call $set", "i32.const 15 call $set", false);
    assert_eq!(host.fog_suppression(), NONE);
    host.frame(false).unwrap();
    assert_eq!(host.fog_suppression(), NONE);
    assert!(host.is_active());
}

#[test]
fn each_medium_is_requested_independently() {
    let cases = [
        (1, FogSuppression { air: true, ..NONE }),
        (
            2,
            FogSuppression {
                water: true,
                ..NONE
            },
        ),
        (4, FogSuppression { lava: true, ..NONE }),
        (
            8,
            FogSuppression {
                powder_snow: true,
                ..NONE
            },
        ),
        (
            5,
            FogSuppression {
                air: true,
                lava: true,
                ..NONE
            },
        ),
        (15, ALL),
    ];
    for (mask, expected) in cases {
        let (_directory, mut host) = load("", &format!("i32.const {mask} call $set"), true);
        host.frame(false).unwrap();
        assert_eq!(host.fog_suppression(), expected, "mask {mask}");
    }
}

#[test]
fn fog_suppression_commits_after_success_and_is_retained() {
    let (_directory, mut host) = load("", "i32.const 15 call $set", true);
    assert_eq!(host.fog_suppression(), NONE);
    host.frame(false).unwrap();
    assert_eq!(host.fog_suppression(), ALL);
    let (_directory, mut host) = load("i32.const 15 call $set", "", true);
    assert_eq!(host.fog_suppression(), ALL);
    host.frame(false).unwrap();
    assert_eq!(host.fog_suppression(), ALL, "kept without republishing");
}

#[test]
fn the_empty_set_restores_native_fog() {
    let (_directory, mut host) = load("i32.const 15 call $set", "i32.const 0 call $set", true);
    assert_eq!(host.fog_suppression(), ALL);
    host.frame(false).unwrap();
    assert_eq!(host.fog_suppression(), NONE);
}

#[test]
fn a_failed_callback_publishes_nothing_and_a_trap_revokes_it() {
    let (_directory, mut host) = load("", "i32.const 15 call $set unreachable", true);
    assert!(host.frame(false).is_err());
    assert_eq!(host.fog_suppression(), NONE);
    assert!(!host.is_active());
    let (_directory, mut host) = load(
        "i32.const 15 call $set",
        "i32.const 0 call $set unreachable",
        true,
    );
    assert_eq!(host.fog_suppression(), ALL);
    assert!(host.frame(false).is_err());
    assert_eq!(host.fog_suppression(), NONE);
}

/// Like the other retained output, the request survives a recoverable fuel overrun and ends once
/// repeated overruns quarantine the guest.
#[test]
fn a_fuel_overrun_keeps_the_request_until_quarantine() {
    let (_directory, mut host) = load(
        "i32.const 15 call $set",
        "i32.const 0 call $set (loop $forever br $forever)",
        true,
    );
    host.frame(false).unwrap_err();
    assert!(host.is_recovering());
    assert_eq!(host.fog_suppression(), ALL);
    for _ in 1..crate::runtime::MAX_CONSECUTIVE_FRAME_OVERRUNS {
        host.frame(false).unwrap();
        host.frame(false).unwrap_err();
    }
    assert!(!host.is_active());
    assert_eq!(host.fog_suppression(), NONE);
}

#[test]
fn a_successful_reload_resets_it_and_a_rejected_one_keeps_it() {
    let (directory, mut host) = load("i32.const 15 call $set", "", true);
    let path = directory.path().join("fog.wat");
    std::fs::write(&path, source("unreachable", "", false)).unwrap();
    assert!(host.reload_if_changed().is_err());
    assert_eq!(host.fog_suppression(), ALL);
    std::fs::write(&path, source("", "", false)).unwrap();
    assert!(host.reload_if_changed().unwrap());
    assert_eq!(host.fog_suppression(), NONE);
}

#[test]
fn fog_shares_the_environment_callback_budget() {
    let frame = "i32.const 15 call $set ".repeat(8);
    let (_directory, mut host) = load("", &frame, true);
    host.frame(false).unwrap();
    assert_eq!(host.fog_suppression(), ALL);
    let frame = "i32.const 15 call $set ".repeat(9);
    let (_directory, mut host) = load("", &frame, true);
    assert!(host.frame(false).is_err(), "a ninth import traps");
    assert_eq!(host.fog_suppression(), NONE);
}

/// Time and weather have one owner, but fog requests combine, so another owner never blocks them.
#[test]
fn another_mods_time_and_weather_do_not_block_fog() {
    let (_directory, mut host) = load("", "i32.const 15 call $set", true);
    host.set_frame_authority(
        CallbackBudget::new(mod_api::TOTAL_MOD_FRAME_FUEL),
        false,
        true,
    );
    host.frame(false).unwrap();
    assert_eq!(host.fog_suppression(), ALL);
    assert_eq!(host.refused_outputs(), 0);
}

/// A server's client part sends its request with its drawing, under the same authority.
#[test]
fn a_client_parts_fog_request_reaches_the_client() {
    use crate::{
        presentation::{Context, Receiver},
        runtime::{
            Declared, State,
            cinnabar::extension::environment::{FogMediums, Host as _},
        },
    };
    use mod_api::drawing::DrawingPermissions;
    let mut part = State::new(
        ModGrants {
            environment: true,
            ..Default::default()
        },
        String::new(),
        Declared::default(),
    );
    let idle = part.presentation_key();
    part.begin_presentation();
    part.set_fog_suppression(FogMediums::all())
        .unwrap()
        .unwrap();
    assert_eq!(part.presentation_key(), idle, "staged until it returns");
    part.commit_presentation();
    assert_ne!(part.presentation_key(), idle, "a new snapshot is due");

    let bytes = serde_json::to_vec(&part.presentation_output()).unwrap();
    let receive = |client: &mut Receiver, permissions| {
        let output = serde_json::from_slice(&bytes).unwrap();
        client.apply(output, permissions, &Context::default(), 0, |_| true)
    };
    let mut client = Receiver::default();
    assert!(receive(&mut client, DrawingPermissions::default()).is_err());
    assert_eq!(client.fog, NONE);
    receive(&mut client, DrawingPermissions::ALL).unwrap();
    assert_eq!(client.fog, ALL);
    client.clear();
    assert_eq!(client.fog, NONE);
}

#[test]
fn hidden_visuals_require_environment_and_commit_only_on_success() {
    use mod_api::presentation::HiddenVisuals;
    let hide = "i32.const 128 i32.const 2 call $hide ";
    let clear = "i32.const 128 i32.const 0 call $hide";
    let both = HiddenVisuals {
        nausea: true,
        darkness: true,
        ..Default::default()
    };
    let (_dir, mut host) = load("", hide, false);
    host.frame(false).unwrap();
    assert_eq!(host.hidden_visuals(), HiddenVisuals::default());
    let (_dir, mut host) = load(hide, clear, true);
    assert_eq!(host.hidden_visuals(), both);
    host.frame(false).unwrap();
    assert_eq!(host.hidden_visuals(), HiddenVisuals::default());
    let (_dir, mut host) = load("", &format!("{hide} unreachable"), true);
    assert!(host.frame(false).is_err());
    assert_eq!(host.hidden_visuals(), HiddenVisuals::default());
    let (_dir, mut host) = load(hide, &format!("{clear} (loop $forever br $forever)"), true);
    host.frame(false).unwrap_err();
    assert_eq!(host.hidden_visuals(), both);
    let frame = hide.repeat(mod_api::MAX_IMPORT_WRITES as usize);
    let (_dir, mut host) = load("", &format!("{frame} i32.const 1 call $set"), true);
    assert!(host.frame(false).is_err());
    assert_eq!(host.hidden_visuals(), HiddenVisuals::default());
}

#[test]
fn hidden_visuals_validate_atomically_and_clear_on_dimension_change() {
    use crate::{
        presentation::Context,
        runtime::{Declared, State, cinnabar::extension::environment::Host as _},
    };
    use mod_api::presentation::{HiddenVisuals, MAX_HIDDEN_VISUALS, MAX_VISUAL_NAME_BYTES};
    let mut state = State::new(
        ModGrants {
            environment: true,
            ..Default::default()
        },
        String::new(),
        Declared::default(),
    );
    state.bind_presentation(&Context::default()).unwrap();
    state.begin_presentation();
    let idle = state.presentation_key();
    state
        .set_hidden_visuals(vec![
            "night-vision".into(),
            "blindness".into(),
            "movement-speed-fov".into(),
        ])
        .unwrap()
        .unwrap();
    for invalid in [
        vec!["nausea".into(), "unknown".into()],
        vec!["darkness".into(); MAX_HIDDEN_VISUALS + 1],
        vec!["x".repeat(MAX_VISUAL_NAME_BYTES + 1)],
    ] {
        assert!(state.set_hidden_visuals(invalid).unwrap().is_err());
    }
    assert_eq!(state.presentation_key(), idle);
    state.commit_presentation();
    assert_ne!(state.presentation_key(), idle);
    let expected = HiddenVisuals {
        night_vision: true,
        blindness: true,
        movement_speed_fov: true,
        ..Default::default()
    };
    let mut client = crate::presentation::Receiver::default();
    let receive = |client: &mut crate::presentation::Receiver, permissions| {
        client.apply(
            state.presentation_output(),
            permissions,
            &Context::default(),
            0,
            |_| true,
        )
    };
    assert!(receive(&mut client, Default::default()).is_err());
    receive(&mut client, mod_api::drawing::DrawingPermissions::ALL).unwrap();
    assert_eq!(client.hidden_visuals, expected);
    client.clear();
    assert_eq!(client.hidden_visuals, HiddenVisuals::default());
    state
        .bind_presentation(&Context {
            dimension: 1,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(
        state.presentation_output().hidden_visuals,
        HiddenVisuals::default()
    );
}
