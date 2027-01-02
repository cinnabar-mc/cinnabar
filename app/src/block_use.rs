//! Block use as standalone click-block transactions on the press and while held.
//!
//! The local use outcome (interaction, placement or nothing) decides the
//! transaction's prediction and swing. A validated placement or switch toggle
//! is also applied locally; the server's block updates stay authoritative. Air
//! use lives in `item_use`.

use client_interaction::block_use::{
    BlockUseRuntime, FramePick, player_rotation, verified_use_selection,
};

use bevy::{
    ecs::system::SystemParam,
    prelude::{Query, Real, Res, ResMut, Time, Window, With},
    window::PrimaryWindow,
};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use protocol::{ItemUseTrigger, PlayerGameMode, PlayerInputMode};
use semantic_input::Action;
use sim::PaletteWorld;

use client_shell::ui_resources::UiRuntimeResource;
use {
    client_interaction::{
        melee::{MeleeRuntime, SwingTracker},
        movement::{LocalMovementEffectTimeline, MovementTicker, PhysicsCollisionRegistries},
    },
    client_presentation::local_player::{InteractionOriginSnapshot, LocalViewPose},
    client_state::SemanticInputSnapshot,
    gameplay::{interaction_authority::FrozenBlockObservation, mining::protocol_input_mode},
    session_world::ClientWorld,
};

mod actor_use;
mod build;
pub(crate) mod ordered;

use gameplay::block_use::{
    LocalUse, RepeatClock, UseFacts, UsePlan, UsePose, UseScene, held_placement_block, use_packets,
};

/// Only a routed touch hold can reserve Use for eating. A mouse or controller may
/// have taken over while the finger is still down.
#[derive(SystemParam)]
struct TouchFoodHold<'w> {
    touch: Option<Res<'w, crate::semantic_controls::SemanticTouchTargets>>,
    input: Option<Res<'w, SemanticInputSnapshot>>,
}

impl TouchFoodHold<'_> {
    /// Food reserved by the active input device before hotbar selection.
    fn captured(&self) -> Option<crate::semantic_controls::TouchFood> {
        let food = self.touch.as_ref()?.food_hold?;
        (self.input.as_ref()?.snapshot()?.input_mode == semantic_input::InputMode::Touch)
            .then_some(food)
    }
}

#[derive(SystemParam)]
pub(crate) struct BlockUseContext<'w, 's> {
    food_hold: TouchFoodHold<'w>,
    #[cfg(not(target_arch = "wasm32"))]
    deferred: Option<Res<'w, crate::modding::inventory::DeferredSelection>>,
    input: Res<'w, SemanticInputSnapshot>,
    ordered: Option<Res<'w, crate::ordered_interactions::InteractionRuntime>>,
    frame: Res<'w, bevy::diagnostic::FrameCount>,
    origin: Res<'w, InteractionOriginSnapshot>,
    view: Res<'w, LocalViewPose>,
    ui: Res<'w, UiRuntimeResource>,
    focus: Res<'w, client_state::ScreenFocus>,
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    client_world: ResMut<'w, ClientWorld>,
    collisions: Res<'w, PhysicsCollisionRegistries>,
    effects: Res<'w, LocalMovementEffectTimeline>,
    melee: Res<'w, MeleeRuntime>,
    network: Res<'w, NetworkHandle<PackApplication>>,
    time: Res<'w, Time<Real>>,
    /// Whether a waiting dismount holds this frame's ticks.
    locomotion: Res<'w, client_interaction::movement::LocomotionState>,
    /// The level's sneaking dimensions size the player box that blocks placement.
    physics: Option<Res<'w, client_interaction::movement::LocalPhysicsController>>,
    /// Dust from the local brush's strokes on blocks.
    brush_dust: bevy::prelude::MessageWriter<'w, crate::particles::LocalBrushDust>,
}

impl BlockUseContext<'_, '_> {
    /// Checks the melee delay, allowing a block placement to follow an admitted actor attack.
    fn blocks_use_after_attack(&self, places_block: bool) -> bool {
        let now = u64::try_from(self.time.elapsed().as_millis()).unwrap_or(u64::MAX);
        if places_block {
            self.melee.blocks_placement_at(now)
        } else {
            self.melee.blocks_use_at(now)
        }
    }

    /// Retires a press suppressed by the melee delay instead of replaying it later.
    fn suppress_after_attack(&self, runtime: &mut BlockUseRuntime, places_block: bool) -> bool {
        if !self.blocks_use_after_attack(places_block) {
            return false;
        }
        runtime.clear_press();
        true
    }
}

/// Drains physical interactions before physics, then evaluates the buffered held picks.
pub(crate) fn produce_block_use(
    world: &mut bevy::prelude::World,
    mut windows: bevy::prelude::Local<crate::ordered_interactions::PrimaryWindows>,
) {
    // Block use is the frame's first reader of whether a tick runs; item use and movement
    // follow, so all three see one decision.
    crate::movement::decide_frame_ticks(world);
    if !world.contains_resource::<PhysicsCollisionRegistries>() {
        return;
    }
    follow_reaimed_ray(world);
    crate::ordered_interactions::drain(
        world,
        crate::ordered_interactions::DispatchPhase::BeforeMovement,
        &mut windows,
    );
    if !crate::ordered_interactions::pending(world) {
        // The ordered cursor still advances each frame. Only bypass a neutral hand after
        // its release, stops and deferred presses have settled. Picks stay buffered until tick.
        if world
            .get_resource::<crate::game_frame::non_tick::NonTickFrameGate>()
            .is_some_and(|gate| gate.idle)
        {
            let runtime = world.resource::<BlockUseRuntime>();
            if !runtime.press_pending()
                && !runtime.stopping()
                && runtime.last_success_destination().is_none()
                && !runtime.suppresses_held_pose()
                && !runtime.press_consumed()
                && !crate::ordered_interactions::held(
                    world.get_resource(),
                    world.resource(),
                    Action::Use,
                )
            {
                return;
            }
        }
        crate::ordered_interactions::run_cached(world, maintain_block_use, ())
            .expect("block maintenance resources");
    } else {
        crate::ordered_interactions::run_cached(world, held::discard_tick_picks, ())
            .expect("block pick retirement resources");
    }
}

/// Resume a latched press, never a held repeat, even if the button has since been released.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn resume_unordered_press(world: &mut bevy::prelude::World) {
    if world.contains_resource::<PhysicsCollisionRegistries>()
        && world.resource::<BlockUseRuntime>().press_pending()
    {
        crate::ordered_interactions::run_cached(world, maintain_block_use, ())
            .expect("deferred block press resources");
    }
}

/// Repicks along the last drawn ray when the server re-aimed or dropped it since, so this frame's
/// presses and held mining act along the aim its ticks report.
fn follow_reaimed_ray(world: &mut bevy::prelude::World) {
    let origin = world.resource::<InteractionOriginSnapshot>();
    let reaimed = match origin.outbound_ray() {
        Some(ray) => ray.reaimed(),
        None => true,
    };
    if !reaimed {
        return;
    }
    let origin = origin.clone();
    let picks = origin.outbound_ray().is_some();
    if let Some(mut target) = world.get_resource_mut::<crate::melee::MeleeTarget>() {
        target.follow(&origin);
    }
    if picks {
        world.resource_mut::<BlockUseRuntime>().clear_picks();
        crate::ordered_interactions::run_cached(world, retain_block_use_pick, ())
            .expect("block pick resources");
    } else {
        // Held use would still act on picks buffered before the server moved the player.
        world
            .resource_mut::<BlockUseRuntime>()
            .discard_pending_picks();
    }
}

mod held;
use held::maintain_block_use;

mod pick;
pub(crate) use pick::retain_block_use_pick;

mod target;
use target::observe_use_target;

mod press_target;
pub(crate) use press_target::UsePressTarget;

/// Sends the held-use stop action before dropping its successful-placement history.
fn stop_block_use(runtime: &mut BlockUseRuntime, context: &BlockUseContext, repress: bool) -> bool {
    let Some(stream) = context.client_world.stream() else {
        runtime.clear();
        return true;
    };
    let packets = runtime.stop_packets(stream.local_player_runtime_id(), repress);
    let admitted = packets.is_empty() || context.network.send_inventory_packets(packets).is_ok();
    runtime.admit_stop(admitted)
}

#[cfg(test)]
#[path = "block_use/published_tests.rs"]
pub(crate) mod published_tests;

#[cfg(test)]
mod startup_tests {
    #[test]
    fn input_maintenance_waits_for_deferred_world_resources() {
        let mut world = bevy::prelude::World::new();
        world.run_system_cached(super::produce_block_use).unwrap();
        assert!(!world.contains_resource::<crate::ordered_interactions::InteractionRuntime>());
    }
}
