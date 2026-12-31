//! Air item use: the click-air transaction every held item sends, and holding, releasing and
//! throwing.
//!
//! Follows vanilla's build action, air use, release and use completion; projectiles,
//! food effects and ammunition stay server-owned.

use client_interaction::item_use::ItemUseRuntime;
use gameplay::item_use::selection::{
    hand_needs_met, hand_projectile, selected_air_use_with_projectile,
};

use bevy::{
    ecs::system::SystemParam,
    prelude::{Query, Real, Res, ResMut, Resource, Time, Window, With},
    window::PrimaryWindow,
};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use protocol::PlayerGameMode;
use semantic_input::Action;

use client_shell::ui_resources::UiRuntimeResource;
use {
    client_interaction::{
        block_use::{BlockUseRuntime, verified_use_selection},
        melee::{MeleeRuntime, SwingTracker},
        movement::{LocalMovementEffectTimeline, MovementTicker},
    },
    client_state::SemanticInputSnapshot,
    gameplay::melee::swing_duration,
    session_world::ClientWorld,
};

use gameplay::item_use::UseFrame;
use gameplay::item_use::admit_on_tick;

use gameplay::item_use::AirUse;
mod frame;
pub(crate) mod ordered;
mod riptide;
pub(crate) mod server_cooldowns;

/// This frame's item-use edge was a mod's admitted use pulse rather than a physical press.
#[derive(Resource, Debug, Default)]
pub(crate) struct ModItemUsePolicy {
    pub pulse: bool,
}

#[derive(SystemParam)]
pub(crate) struct ItemUseContext<'w, 's> {
    input: Res<'w, SemanticInputSnapshot>,
    ordered: Option<Res<'w, crate::ordered_interactions::InteractionRuntime>>,
    #[cfg(not(target_arch = "wasm32"))]
    deferred: Option<Res<'w, crate::modding::inventory::DeferredSelection>>,
    pulse: Option<Res<'w, ModItemUsePolicy>>,
    ui: Res<'w, UiRuntimeResource>,
    focus: Res<'w, client_state::ScreenFocus>,
    windows: Query<'w, 's, &'static Window, With<PrimaryWindow>>,
    client_world: Res<'w, ClientWorld>,
    melee: Res<'w, MeleeRuntime>,
    block_use: Res<'w, BlockUseRuntime>,
    /// Whether the aimed block's own use takes the held Use from the item.
    press_target: crate::block_use::UsePressTarget<'w>,
    effects: Res<'w, LocalMovementEffectTimeline>,
    physics: Option<ResMut<'w, client_interaction::movement::LocalPhysicsController>>,
    weather: Option<Res<'w, render_scene::AtmosphereViewInputs>>,
    network: Res<'w, NetworkHandle<PackApplication>>,
    time: Res<'w, Time<Real>>,
    locomotion: Res<'w, client_interaction::movement::LocomotionState>,
    aim: Res<'w, client_presentation::aim_assist::AimAssistFrame>,
    camera: Res<'w, client_presentation::camera::ServerCameraView>,
}

/// Consumes new frame edges after movement drains, then advances accepted held item use once.
pub(crate) fn produce_item_use(
    world: &mut bevy::prelude::World,
    mut windows: bevy::prelude::Local<crate::ordered_interactions::PrimaryWindows>,
) {
    crate::ordered_interactions::drain(
        world,
        crate::ordered_interactions::DispatchPhase::AfterMovement,
        &mut windows,
    );
    crate::ordered_interactions::run_cached(world, maintain_item_use, ())
        .expect("item maintenance resources");
}

/// A stop, local write or server flag must cross the handoff even between ticks.
fn writes_pending(
    runtime: &ItemUseRuntime,
    physics: Option<&client_interaction::movement::LocalPhysicsController>,
) -> bool {
    runtime.has_local_using_item_write()
        || physics.is_some_and(|physics| physics.has_server_item_use_write())
}

/// Without a tick or a pending write the pre-physics handoff has no button work.
/// Frame presses still run in the ordered drain and item maintenance.
pub(crate) fn adoption_due(
    runtime: Res<ItemUseRuntime>,
    physics: Option<Res<client_interaction::movement::LocalPhysicsController>>,
    movement: Res<MovementTicker>,
    locomotion: Res<client_interaction::movement::LocomotionState>,
    time: Res<Time<Real>>,
) -> bool {
    writes_pending(&runtime, physics.as_deref())
        || physics.as_deref().is_some_and(|physics| {
            gameplay::movement::frame_simulates_tick(physics, &movement, &locomotion, time.delta())
        })
}

/// Reconciles item use with a server `UsingItem` write just before physics
/// simulates a movement tick, as vanilla's movement-tick start-or-stop system
/// does; frames without a tick leave the write pending.
pub(crate) fn adopt_server_item_use(
    mut player_runtime: ResMut<client_state::PlayerRuntime>,
    mut context: ItemUseContext,
    mut runtime: ResMut<ItemUseRuntime>,
    mut movement: ResMut<MovementTicker>,
    mut view: ResMut<client_presentation::local_player::LocalViewPose>,
) {
    if context.client_world.respawn_holds_input() {
        return;
    }
    // A world change the ordered drain has yet to see would cancel the use; a
    // later tick reconciles the write once that drain has run.
    let dimension = context
        .client_world
        .stream()
        .map_or(0, |stream| stream.current_dimension());
    if context.ordered.as_deref().is_some_and(|ordered| {
        ordered.changes_world(movement.interaction_authority_identity().0, dimension)
    }) {
        return;
    }
    if writes_pending(&runtime, context.physics.as_deref()) {
        take_server_item_use(&mut runtime, context.physics.as_deref_mut());
    }
    let ticks = context.physics.as_deref().is_some_and(|physics| {
        gameplay::movement::frame_simulates_tick(
            physics,
            &movement,
            &context.locomotion,
            context.time.delta(),
        )
    });
    if !ticks {
        return;
    }
    let Some(position) = context
        .physics
        .as_deref()
        .and_then(|physics| physics.network_position())
    else {
        return;
    };
    // This frame's focus and button come first, as vanilla's input precedes
    // its tick, so a release now still sends its transaction.
    let button = use_button(&player_runtime, &context);
    runtime.observe_gameplay_focus(button.gameplay_focused);
    button.observe(&mut runtime, &context.input);
    runtime.observe_ordered_use_buttons(
        button.held,
        crate::ordered_interactions::later_button_events(
            context.ordered.as_deref(),
            &context.input,
            Action::Use,
        )
        .filter(|_| button.admitted)
        .map(|event| event.buttons.held(Action::Use)),
    );
    publish_local_using_item(&mut runtime, context.physics.as_deref_mut());
    if !runtime.has_server_using_item() {
        return;
    }
    // A local click must reach its transaction admission before a server start
    // can occupy the idle use. Ordered suffixes and unordered frame presses wait here.
    let press_waits = context.input.snapshot().is_some_and(|input| {
        if input.ordered.is_some() {
            crate::ordered_interactions::later_button_events(
                context.ordered.as_deref(),
                &context.input,
                Action::Use,
            )
            .any(|event| event.pressed)
        } else {
            context.input.phase(Action::Use).pressed
        }
    });
    if button.admitted && !runtime.is_using() && (press_waits || runtime.pending_edge()) {
        return;
    }
    // The next tick physics simulates, whether or not earlier inputs await sending.
    let sample = gameplay::movement::InteractionSample {
        tick: movement.next_tick(),
        position,
    };
    let policy = frame::FramePolicy {
        held: true,
        before_flush: false,
        aim_rotation: None,
        release_facing: Default::default(),
        sample: Some(sample),
    };
    // Presses wait for their own pass; this one resolves only the server write.
    let mut pending = gameplay::item_use::PendingUseInput::new(false);
    runtime.with_pending_input(&mut pending, |runtime| {
        let Some(proposal) = frame::observe(
            &mut player_runtime,
            &context,
            runtime,
            &movement,
            &mut view,
            policy,
        ) else {
            return;
        };
        if runtime.resolve_server_using_item(&proposal.frame) {
            movement.mark_started_using_item(proposal.frame.tick);
        }
    });
    // Observation can stop a use, as a cancelled Riptide release does.
    publish_local_using_item(&mut runtime, context.physics.as_deref_mut());
}

/// Runs after block use so a press that interacted with a block starts no item use.
fn maintain_item_use(
    player_runtime: ResMut<client_state::PlayerRuntime>,
    context: ItemUseContext,
    runtime: ResMut<ItemUseRuntime>,
    movement: ResMut<MovementTicker>,
    swings: ResMut<SwingTracker>,
    view: ResMut<client_presentation::local_player::LocalViewPose>,
) {
    produce_use(
        player_runtime,
        context,
        runtime,
        movement,
        swings,
        view,
        false,
    );
}

/// Stages an assisted release on a completed using tick before its facing input drains.
pub(crate) fn prepare_item_release(
    player_runtime: ResMut<client_state::PlayerRuntime>,
    context: ItemUseContext,
    runtime: ResMut<ItemUseRuntime>,
    movement: ResMut<MovementTicker>,
    swings: ResMut<SwingTracker>,
    view: ResMut<client_presentation::local_player::LocalViewPose>,
) {
    produce_use(
        player_runtime,
        context,
        runtime,
        movement,
        swings,
        view,
        true,
    );
}

/// Resolves assisted releases before the drain and other item actions after it.
fn produce_use(
    mut player_runtime: ResMut<client_state::PlayerRuntime>,
    mut context: ItemUseContext,
    mut runtime: ResMut<ItemUseRuntime>,
    mut movement: ResMut<MovementTicker>,
    mut swings: ResMut<SwingTracker>,
    mut view: ResMut<client_presentation::local_player::LocalViewPose>,
    before_flush: bool,
) {
    if context.client_world.respawn_holds_input() {
        runtime.cancel_for_respawn();
        return;
    }
    // The latest server write waits in the owner, where a local start or end
    // supersedes it before the next movement tick reconciles.
    if writes_pending(&runtime, context.physics.as_deref()) {
        take_server_item_use(&mut runtime, context.physics.as_deref_mut());
    }
    movement.send_held_release(|packets| context.network.send_inventory_packets(packets));
    swings.sync_ticks_for_item(
        movement.interaction_authority_identity(),
        movement.completed_tick(),
        &context.effects,
        crate::melee::history_swing_duration(
            &context.effects,
            &player_runtime,
            &context.client_world,
        ),
    );

    let use_phase = context.input.phase(Action::Use);
    let button = use_button(&player_runtime, &context);
    let admitted = button.admitted;
    if use_phase.pressed && context.input.snapshot().is_some() && !admitted {
        let reason = if !button.gameplay_focused {
            "screen_open"
        } else if !item_use_allowed(&player_runtime) {
            "spectator"
        } else {
            "selection_changed"
        };
        gameplay::movement::note_click_drop("use", reason);
    }
    runtime.observe_gameplay_focus(button.gameplay_focused);
    let held = button.held;
    button.observe(&mut runtime, &context.input);
    if context.pulse.as_ref().is_some_and(|policy| policy.pulse) {
        // A frame with an admitted pulse has no physical use press, so its latched press is
        // the pulse.
        runtime.mark_pulse();
    }
    // Only a release can run before the flush. Avoid computing its facing on quiet frames,
    // but still cancel rejected inputs after the flush and finish accepted releases.
    let releasing = runtime.is_releasing(held);
    if !releasing {
        if before_flush {
            return;
        }
        // Accepted uses may end while new starts wait for the ordered cursor.
        let waiting = context
            .ordered
            .as_deref()
            .is_some_and(|ordered| ordered.maintenance_pending(&context.input));
        #[cfg(not(target_arch = "wasm32"))]
        let waiting = waiting
            || context
                .deferred
                .as_deref()
                .is_some_and(crate::modding::inventory::DeferredSelection::pending);
        if admitted && (!runtime.has_work(held) || waiting) {
            return;
        }
    }
    let aim_rotation =
        client_interaction::camera::aim_assist::action_rotation(&context.aim, &context.camera);
    let release_facing = runtime
        .riptide_release_facing()
        .unwrap_or_else(|| riptide::release_facing(aim_rotation, &view));
    let assisted_release = release_facing.assisted && releasing;
    if before_flush != assisted_release {
        return;
    }
    if !admitted {
        runtime.cancel_pending_input();
    }
    if !runtime.has_work(held) {
        return;
    }
    let policy = frame::FramePolicy {
        held,
        before_flush,
        aim_rotation,
        release_facing,
        sample: None,
    };
    let Some(frozen) = frame::observe(
        &mut player_runtime,
        &context,
        &mut runtime,
        &movement,
        &mut view,
        policy,
    ) else {
        // Observation can stop a use, as a cancelled Riptide release does.
        publish_local_using_item(&mut runtime, context.physics.as_deref_mut());
        return;
    };
    frame::admit(
        &mut player_runtime,
        &mut context,
        &mut runtime,
        &mut movement,
        &mut swings,
        &mut view,
        &frozen,
    );
    publish_local_using_item(&mut runtime, context.physics.as_deref_mut());
}

/// Retires a stopped owner, publishes its remaining local writes, then imports the latest flag.
fn take_server_item_use(
    runtime: &mut ItemUseRuntime,
    mut physics: Option<&mut client_interaction::movement::LocalPhysicsController>,
) {
    if physics
        .as_deref_mut()
        .is_some_and(|physics| physics.take_server_item_use_stop())
    {
        runtime.stop_for_server_control();
    }
    publish_local_using_item(runtime, physics.as_deref_mut());
    let Some(physics) = physics else {
        return;
    };
    if let Some(using) = physics.take_server_using_item() {
        runtime.adopt_server_using_item(Some(using));
    }
}

/// This frame's use-button facts.
struct UseButton {
    /// Gameplay has input focus: the window is focused and no menu or UI holds it.
    gameplay_focused: bool,
    /// Use input reaches item use: focused gameplay, a game mode allowing
    /// item use, an input snapshot and a matching selection for touch eating.
    admitted: bool,
    /// The admitted use button is down at the ordered input cursor.
    held: bool,
}

impl UseButton {
    /// Observes unordered phases once, or the real cursor state of ordered input.
    fn observe(&self, runtime: &mut ItemUseRuntime, input: &SemanticInputSnapshot) {
        if self.admitted
            && let Some(snapshot) = input
                .snapshot()
                .filter(|snapshot| snapshot.ordered.is_none())
        {
            runtime.observe_unordered_use_input(
                snapshot.authority_generation,
                snapshot.frame_sequence,
                input.phase(Action::Use),
            );
        } else {
            runtime.observe_use_button(self.held);
        }
    }
}

/// Reads this frame's use-button facts from focus, game mode and input.
fn use_button(player_runtime: &client_state::PlayerRuntime, context: &ItemUseContext) -> UseButton {
    let focused =
        !context.focus.menu_visible && context.windows.single().is_ok_and(|window| window.focused);
    let gameplay_focused = focused && !context.focus.ui_focused && !context.focus.absorbs_input;
    let admitted = context.input.snapshot().is_some()
        && gameplay_focused
        && item_use_allowed(player_runtime)
        && context.press_target.allows_item_use(player_runtime);
    let held = admitted
        && crate::ordered_interactions::held(
            context.ordered.as_deref(),
            &context.input,
            Action::Use,
        );
    UseButton {
        gameplay_focused,
        admitted,
        held,
    }
}

/// Whether the local player's game mode allows item use.
fn item_use_allowed(player_runtime: &client_state::PlayerRuntime) -> bool {
    !player_runtime
        .facts
        .game_mode_capabilities()
        .is_some_and(|caps| !caps.can_use_items)
}

/// Writes the item-use flag of a local start or end into movement's live flag
/// word, which later server writes compare with.
fn publish_local_using_item(
    runtime: &mut ItemUseRuntime,
    physics: Option<&mut client_interaction::movement::LocalPhysicsController>,
) {
    if let Some(using) = runtime.take_local_using_item()
        && let Some(physics) = physics
    {
        physics.write_local_using_item(using);
    }
}

/// Admits use on its logical clock and fences releases behind their captured action facing.
#[allow(clippy::too_many_arguments)]
fn admit_with_action_aim(
    runtime: &mut gameplay::item_use::ItemUseRuntime,
    swings: &mut gameplay::melee::SwingTracker,
    movement: &mut MovementTicker,
    view: &mut client_presentation::local_player::LocalViewPose,
    frame: &UseFrame,
    local_runtime_id: u64,
    swing_duration: i32,
    aim_rotation: Option<bevy::prelude::Quat>,
    network: &NetworkHandle<PackApplication>,
) {
    let release_facing = runtime
        .riptide_release_facing()
        .unwrap_or_else(|| riptide::release_facing(aim_rotation, view));
    let assisted_release = release_facing.assisted && runtime.is_releasing(frame.held);
    // Facing uses a completed input; elapsed use time includes that tick.
    let action_frame = UseFrame {
        tick: if assisted_release {
            movement.completed_tick().saturating_add(1)
        } else {
            frame.tick
        },
        riptide_facing: release_facing,
        ..frame.clone()
    };
    let first = runtime.observe_riptide_release(
        action_frame.hand,
        action_frame.tick,
        action_frame.held,
        action_frame.riptide,
        action_frame.selection.as_ref(),
        release_facing,
    );
    if first && let Some(rotation) = aim_rotation {
        view.set_rotation(rotation);
    }
    // Freeze the edge before waiting, retaining slowdown until facing can be written.
    if assisted_release && movement.unsent_sample_at(frame.tick).is_none() {
        return;
    }
    let riptide_fence = runtime.riptide_release_facing().is_some();
    let use_modifier = runtime.movement_modifier();
    let mut deferred = None;
    admit_on_tick(
        runtime,
        swings,
        movement,
        &action_frame,
        local_runtime_id,
        swing_duration,
        |packets| {
            if (aim_rotation.is_some() || riptide_fence)
                && packets.iter().any(protocol::is_aim_assist_rotation_action)
            {
                deferred = Some(packets);
                return Ok(());
            }
            network.send_inventory_packets(packets)
        },
    );
    if let Some(packets) = deferred {
        if riptide_fence {
            movement.override_action_rotation(
                frame.tick,
                release_facing.rotation[0],
                release_facing.rotation[1],
            );
        } else if let Some(rotation) = aim_rotation {
            client_interaction::camera::aim_assist::apply_action_rotation(
                rotation, view, movement, frame.tick,
            );
        }
        movement.hold_release_after_tick(frame.tick, packets);
        movement.retain_release_use_modifier(use_modifier);
    }
}

#[cfg(test)]
mod session_tests;
