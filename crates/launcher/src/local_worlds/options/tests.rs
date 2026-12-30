use super::*;

#[test]
fn world_options_defaults_and_bounds_cover_the_catalog() {
    let options = WorldOptions::default();
    for &id in WorldOption::ALL {
        let definition = id.definition();
        assert!(id.accepts(definition.default), "{id:?}");
        assert_eq!(options.get(id), definition.default);
        assert!(!id.accepts(-1), "{id:?}");
        if let Number { min, max, .. } = definition.control {
            assert!(id.accepts(min));
            assert!(id.accepts(max));
            assert!(!id.accepts(min - 1));
        }
    }
    assert!(!options.enabled(WorldOption::ActivateCheats));
    assert_eq!(options.get(WorldOption::SimulationDistance), 4);
    assert_eq!(options.get(WorldOption::SleepPercentage), 100);
    assert_eq!(options.get(WorldOption::RandomTickSpeed), 1);
}

#[test]
fn world_options_gated_changes_enable_cheats_and_disabling_restores_defaults() {
    for &id in WorldOption::ALL {
        let definition = id.definition();
        let mut options = WorldOptions::default();
        let changed = match definition.control {
            Toggle => 1 - definition.default,
            Control::Choice(choices) => {
                choices
                    .iter()
                    .find(|choice| choice.value != definition.default)
                    .unwrap()
                    .value
            }
            Number { min, .. } => min,
        };
        assert!(options.set(id, changed));
        if definition.cheats && changed != definition.default {
            assert!(options.enabled(WorldOption::ActivateCheats), "{id:?}");
            options.set(WorldOption::ActivateCheats, 0);
            assert_eq!(options.get(id), definition.default);
        }
    }
}

#[test]
fn world_options_daylight_modes_compose() {
    let mut options = WorldOptions::default();
    options.set(WorldOption::AlwaysDay, 1);
    assert!(!options.enabled(WorldOption::DaylightCycle));
    options.set(WorldOption::DaylightCycle, 1);
    assert!(!options.enabled(WorldOption::AlwaysDay));
}

#[test]
fn world_options_deltas_keep_explicit_defaults_without_copying_unchanged_rules() {
    let mut previous = WorldOptions::default();
    previous.set(WorldOption::ShowCoordinates, 1);
    let mut edited = previous.clone();
    edited.set(WorldOption::ShowCoordinates, 0);
    let changes = edited.changes_from(&previous);
    assert_eq!(changes.get(WorldOption::ShowCoordinates), Some(0));
    assert_eq!(changes.get(WorldOption::RandomTickSpeed), None);
    let mut current = previous;
    current.set(WorldOption::RandomTickSpeed, 42);
    current.apply_changes(&changes);
    assert!(!current.enabled(WorldOption::ShowCoordinates));
    assert_eq!(current.get(WorldOption::RandomTickSpeed), 42);
}

#[test]
fn world_options_numeric_bounds_reject_values_the_server_cannot_apply() {
    assert!(WorldOption::RandomTickSpeed.accepts(4096));
    assert!(!WorldOption::RandomTickSpeed.accepts(4097));
    assert!(WorldOption::RespawnRadius.accepts(128));
    assert!(!WorldOption::RespawnRadius.accepts(129));
    assert!(WorldOption::SimulationDistance.accepts(5));
    assert!(!WorldOption::SimulationDistance.accepts(3));
    assert!(!WorldOption::SimulationDistance.accepts(13));
}

#[test]
fn world_options_generation_threads_accept_automatic_through_sixty_four() {
    let threads = WorldOption::GenerationThreads;
    assert_eq!(WorldOptions::default().get(threads), 0);
    assert!(threads.accepts(0) && threads.accepts(64));
    assert!(!threads.accepts(-1) && !threads.accepts(65));
}

/// Unastar never updates the tag that tells always day from a stopped cycle, so the launcher's
/// own record decides while the cycle is stopped.
#[test]
fn world_options_keep_always_day_only_while_a_rust_world_stops_its_cycle() {
    let always_day = |own: i32, tag: i32, cycle: i32| {
        let mut options = WorldOptions::default();
        options.values.insert(WorldOption::AlwaysDay, own);
        let mut server = WorldOptions::default();
        server.values.insert(WorldOption::AlwaysDay, tag);
        server.values.insert(WorldOption::DaylightCycle, cycle);
        server.values.insert(WorldOption::PlayerWaypoints, 0);
        let mut bds = options.clone();
        bds.merge_server_rules(&server, Backend::Bds);
        assert_eq!(bds.get(WorldOption::AlwaysDay), tag);
        assert_eq!(bds.get(WorldOption::PlayerWaypoints), 0);
        options.merge_server_rules(&server, Backend::Unastar);
        assert_eq!(options.get(WorldOption::DaylightCycle), cycle);
        assert_eq!(options.get(WorldOption::PlayerWaypoints), 1);
        options.get(WorldOption::AlwaysDay)
    };
    assert_eq!(always_day(1, 0, 0), 1);
    assert_eq!(always_day(0, 1, 0), 0);
    assert_eq!(always_day(1, 0, 1), 0);
}
