//! Audits that every main-thread system runs inside a named profiler span.

use super::production_frame_app;
use crate::game_frame::configure_client_frame_schedule;
use crate::runtime::frame_profile::{CLIENT_FRAME_SETS, install, update_section};
use bevy::{
    app::RunFixedMainLoop,
    ecs::schedule::{
        IntoScheduleConfigs, NodeId, ScheduleGraph, Schedules, SystemSet, graph::Direction,
    },
    prelude::{App, PostUpdate, PreUpdate, Res, ResMut, Resource, Time, Update},
    window::WindowOccluded,
};
use client_state::ClientFrameSet;
use render_scene::{
    FrameLane, RuntimeStage, RuntimeStageProfiler, RuntimeStageSpans, StageScope, UpdateSections,
};
use std::{collections::HashSet, time::Duration};

/// The frame sets with production timing and nothing else in them.
fn timed_app() -> (App, RuntimeStageProfiler) {
    let profiler = RuntimeStageProfiler::for_gameplay(true, None);
    let mut app = App::new();
    app.init_resource::<Time>().add_message::<WindowOccluded>();
    configure_client_frame_schedule(&mut app);
    install(&mut app, profiler.clone());
    (app, profiler)
}

fn main_stages(scope: impl Fn(StageScope) -> bool) -> Vec<RuntimeStage> {
    RuntimeStage::ALL
        .into_iter()
        .filter(|stage| stage.lane() == FrameLane::Main && scope(stage.scope()))
        .collect()
}

#[test]
fn ordinary_play_attributes_the_final_update_flush_but_not_post_update() {
    use bevy::prelude::{Commands, World};
    #[derive(Resource, Default)]
    struct Seen(Vec<Option<RuntimeStage>>);
    let mut app = App::new();
    app.init_resource::<Time>()
        .init_resource::<Seen>()
        .add_message::<WindowOccluded>();
    configure_client_frame_schedule(&mut app);
    install(&mut app, RuntimeStageProfiler::for_gameplay(false, None));
    app.add_systems(
        Update,
        (|mut commands: Commands| {
            commands.queue(|world: &mut World| {
                let section = world.resource::<UpdateSections>().open();
                world.resource_mut::<Seen>().0.push(section);
            });
        })
        .after(ClientFrameSet::UiPublication),
    )
    .add_systems(
        PostUpdate,
        |sections: Res<UpdateSections>, mut seen: ResMut<Seen>| {
            seen.0.push(sections.open());
        },
    );
    app.update();
    assert_eq!(
        app.world().resource::<Seen>().0,
        [Some(RuntimeStage::UpdateMaintenance), None]
    );
}

#[test]
fn every_frame_set_runs_in_its_named_section() {
    #[derive(Resource, Default)]
    struct Seen(Vec<(ClientFrameSet, Option<RuntimeStage>)>);
    let (mut app, _) = timed_app();
    app.init_resource::<Seen>();
    for set in CLIENT_FRAME_SETS {
        let probe = move |sections: Res<UpdateSections>, mut seen: ResMut<Seen>| {
            seen.0.push((set, sections.open()));
        };
        app.add_systems(Update, probe.in_set(set));
    }
    app.update();
    assert_eq!(
        app.world().resource::<Seen>().0,
        CLIENT_FRAME_SETS.map(|set| (set, Some(update_section(set))))
    );
    assert_eq!(app.world().resource::<UpdateSections>().open(), None);
}

/// Every top-level stage of the main lane is timed once per update, without overlapping.
#[test]
fn main_phases_and_sections_are_timed_on_every_update() {
    const UPDATES: u64 = 3;
    let (mut app, profiler) = timed_app();
    for _ in 0..UPDATES {
        app.update();
    }
    let samples = profiler
        .take_snapshot_if_due(Duration::ZERO)
        .unwrap()
        .samples;
    let phases = main_stages(|scope| scope == StageScope::TopLevel);
    for stage in &phases {
        assert_eq!(
            samples[*stage as usize].count,
            UPDATES,
            "{} is not timed once per update",
            stage.name()
        );
    }
    let phases: Duration = phases
        .iter()
        .map(|stage| samples[*stage as usize].total)
        .sum();
    assert!(phases <= samples[RuntimeStage::MainFrame as usize].total);
    let sections = main_stages(|scope| matches!(scope, StageScope::RemainderOf(_)));
    assert!(!sections.is_empty());
    for stage in &sections {
        assert!(
            samples[*stage as usize].count >= UPDATES,
            "{} is never entered",
            stage.name()
        );
    }
    let sections: Duration = sections
        .iter()
        .map(|stage| samples[*stage as usize].total)
        .sum();
    assert!(sections <= samples[RuntimeStage::MainUpdate as usize].total);
}

/// A whole schedule inside a phase span times every system anyone adds to it.
#[test]
fn each_main_schedule_runs_inside_exactly_its_own_phase() {
    #[derive(Resource, Default)]
    struct Open(Vec<Vec<RuntimeStage>>);
    fn probe(spans: Res<RuntimeStageSpans>, mut open: ResMut<Open>) {
        open.0.push(
            main_stages(|scope| scope == StageScope::TopLevel)
                .into_iter()
                .filter(|stage| spans.is_open(*stage))
                .collect(),
        );
    }
    let (mut app, _) = timed_app();
    app.init_resource::<Open>()
        .add_systems(PreUpdate, probe)
        // `FixedUpdate` runs inside this loop.
        .add_systems(RunFixedMainLoop, probe)
        .add_systems(Update, probe)
        .add_systems(PostUpdate, probe);
    app.update();
    assert_eq!(
        app.world().resource::<Open>().0,
        [
            [RuntimeStage::MainPreUpdate],
            [RuntimeStage::MainFixedUpdate],
            [RuntimeStage::MainUpdate],
            [RuntimeStage::MainPostUpdate],
        ]
    );
}

/// `node` and every set that contains it, or that it contains.
fn lineage(graph: &ScheduleGraph, node: NodeId, direction: Direction) -> Vec<NodeId> {
    let mut found = vec![node];
    let mut next = 0;
    while let Some(&node) = found.get(next) {
        for relative in graph
            .hierarchy()
            .graph()
            .neighbors_directed(node, direction)
        {
            if !found.contains(&relative) {
                found.push(relative);
            }
        }
        next += 1;
    }
    found
}

/// Whether `system` is in a frame set, or ordered against one directly or through other systems.
fn is_placed(graph: &ScheduleGraph, system: NodeId, frame_sets: &[NodeId]) -> bool {
    [Direction::Incoming, Direction::Outgoing]
        .into_iter()
        .any(|order| {
            let mut pending = vec![system];
            let mut visited = HashSet::new();
            while let Some(node) = pending.pop() {
                if !visited.insert(node) {
                    continue;
                }
                // A set's ordering applies to its members.
                for owner in lineage(graph, node, Direction::Incoming) {
                    if frame_sets.contains(&owner) {
                        return true;
                    }
                    for neighbour in graph.dependency().graph().neighbors_directed(owner, order) {
                        pending.extend(lineage(graph, neighbour, Direction::Outgoing));
                    }
                }
            }
            false
        })
}

/// Names of the `Update` systems that could run in any section.
fn unplaced_systems(app: &App) -> Vec<String> {
    let graph = app
        .world()
        .resource::<Schedules>()
        .get(Update)
        .expect("production Update schedule")
        .graph();
    let frame_sets = CLIENT_FRAME_SETS.map(|set| {
        NodeId::Set(
            graph
                .system_sets
                .get_key(set.intern())
                .unwrap_or_else(|| panic!("{set:?} is not in the frame schedule")),
        )
    });
    graph
        .systems
        .iter()
        .enumerate()
        .filter(|(_, (key, _, _))| !is_placed(graph, NodeId::System(*key), &frame_sets))
        .map(|(index, (_, system, _))| format!("#{index} {}", system.name()))
        .collect()
}

/// A bare `add_systems(Update, ...)` would charge its time to an arbitrary section.
#[test]
fn every_client_update_system_is_placed_in_the_frame() {
    let mut app = production_frame_app();
    crate::particles::configure_particles(&mut app);
    crate::block_selection::configure(&mut app);
    install(&mut app, RuntimeStageProfiler::default());
    let unplaced = unplaced_systems(&app);
    assert!(
        unplaced.is_empty(),
        "add these Update systems to a ClientFrameSet or order them against one \
         (`--features frame-trace` prints their names): {unplaced:#?}"
    );
}

#[test]
fn the_audit_reports_a_system_without_a_place() {
    fn stray() {}
    fn before_stray() {}
    fn placed() {}
    fn after_placed() {}
    let (mut app, _) = timed_app();
    app.add_systems(
        Update,
        (
            placed.in_set(ClientFrameSet::Camera),
            after_placed.after(placed),
        ),
    );
    assert_eq!(unplaced_systems(&app), Vec::<String>::new());
    app.add_systems(Update, (stray, before_stray.before(stray)));
    assert_eq!(unplaced_systems(&app).len(), 2);
}
