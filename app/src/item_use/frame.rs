//! Shared immutable item-use proposals and post-admission effects.
use super::*;
use client_presentation::local_player::LocalViewPose;

/// Current item-use facts paired with the action's movement pose.
#[derive(Clone)]
pub(crate) struct FrozenAirUse {
    pub frame: UseFrame,
    local_runtime_id: u64,
    duration: i32,
    aim_rotation: Option<bevy::prelude::Quat>,
}

/// Input policy supplied once by the edge or held-use caller.
pub(super) struct FramePolicy {
    pub held: bool,
    pub before_flush: bool,
    pub aim_rotation: Option<bevy::prelude::Quat>,
    pub release_facing: gameplay::item_use::RiptideFacing,
    /// Resolves against this tick instead of the next unsent one.
    pub sample: Option<gameplay::movement::InteractionSample>,
}

/// Observes one proposal without executing a held-use tick or sending a packet. Marks the player
/// changed only when its inventory permissions were stale.
pub(super) fn observe(
    player_runtime: &mut ResMut<client_state::PlayerRuntime>,
    context: &ItemUseContext,
    runtime: &mut ItemUseRuntime,
    movement: &MovementTicker,
    view: &mut LocalViewPose,
    policy: FramePolicy,
) -> Option<FrozenAirUse> {
    let FramePolicy {
        held,
        before_flush,
        aim_rotation,
        release_facing,
        sample: pinned_sample,
    } = policy;
    let stream = context.client_world.stream()?;
    let now_millis = u64::try_from(context.time.elapsed().as_millis()).unwrap_or(u64::MAX);
    let air_use = selected_air_use_with_projectile(
        player_runtime,
        stream.authority(),
        runtime.selected_projectile(player_runtime),
    );
    let creative = player_runtime.facts.player_game_mode() == Some(PlayerGameMode::Creative);
    let inventory_revision = player_runtime.selected_hotbar_slot().and_then(|slot| {
        context
            .ui
            .inventory_ledger(player_runtime)
            .authoritative_slot_revision(slot)
    });
    let selection = verified_use_selection(player_runtime, &context.ui).map(|server| {
        context
            .block_use
            .inventory
            .predicted_selection(&server, inventory_revision.unwrap_or(0))
            .unwrap_or(server)
    });
    // The ledger owns armor admission, locks and Curse of Binding; a plan here
    // means the swap can be shown as soon as the press is admitted. Permissions
    // come from this frame's facts, not the last command that refreshed them.
    client_shell::ui_resources::update(player_runtime, |player| {
        player.refresh_inventory_permissions()
    });
    let armor_slot = if air_use.is_none() {
        selection.as_ref().and_then(|selection| {
            context
                .ui
                .inventory_ledger(player_runtime)
                .armor_equip_slot(&selection.item)
        })
    } else {
        None
    };
    let armor_equip = if armor_slot.is_some() {
        selection
            .as_ref()
            .zip(inventory_revision)
            .and_then(|(selection, revision)| {
                let preview = context
                    .ui
                    .inventory_ledger(player_runtime)
                    .armor_equip_preview(selection.slot, &selection.item)?;
                Some(gameplay::item_use::ArmorEquip {
                    slot: selection.slot,
                    revision,
                    from: selection.item.clone(),
                    armor_slot: preview.armor_slot,
                    worn: preview.worn,
                })
            })
    } else {
        None
    };
    runtime.observe_armor_equip(armor_equip, armor_slot.is_some());
    let (hand, selection, inventory_revision, air_use, main_miss) = runtime.air_selection(
        player_runtime,
        stream.authority(),
        selection,
        inventory_revision,
        air_use,
        context.block_use.holds_off_offhand(),
    );
    let selection =
        context
            .block_use
            .inventory
            .air_use_selection(hand, selection, inventory_revision);
    let riptide_at = |position| {
        let wet = context.physics.as_deref().is_some_and(|physics| {
            let rain = context
                .weather
                .as_deref()
                .map_or(0.0, |weather| weather.current_rain_level);
            physics.in_water() || riptide::in_rain(stream, position, physics.body_size()[1], rain)
        });
        gameplay::item_use::selection::riptide_use(player_runtime, stream.authority(), wet, hand)
    };
    // The completed local pose remains available while its movement input waits in the FIFO.
    // Server reconciliation reads item facts; only local action observation captures releases.
    if pinned_sample.is_none()
        && runtime.is_releasing(held)
        && let Some(edge) = movement.build_action_state()
    {
        let first = runtime.observe_riptide_release(
            hand,
            edge.tick.saturating_add(1),
            held,
            riptide_at(edge.position),
            selection.as_ref(),
            release_facing,
        );
        if first && let Some(rotation) = aim_rotation {
            view.set_rotation(rotation);
        }
    }
    // A pinned sample reconciles a server write, which a local release
    // awaiting admission does not hold back.
    if pinned_sample.is_none() && movement.has_held_release() {
        return None;
    }
    let sample = if let Some(sample) = pinned_sample {
        Some(sample)
    } else if before_flush {
        movement
            .newest_unsent_sample()
            .map(Into::into)
            .or_else(|| movement.between_ticks_sample())
    } else {
        runtime.frame_sample(movement, held, true)
    };
    let sample = sample?;
    // Pending presses suppress new starts while accepted uses keep advancing.
    let press_pending = context.block_use.press_pending()
        || (context.ordered.is_some() && context.melee.has_queued_work(movement))
        || crate::ordered_interactions::is_blocked(context.ordered.as_deref());
    let frame = UseFrame {
        main_miss,
        hand,
        riptide: riptide_at(sample.position),
        riptide_facing: release_facing,
        tick: sample.tick,
        now_millis,
        position: sample.position,
        held,
        selection,
        air_use,
        ready: match air_use {
            Some(AirUse::Hold { needs, .. }) => {
                creative || hand_needs_met(player_runtime, stream.authority(), needs, hand)
            }
            Some(AirUse::ServerRepeat {
                shooter: Some(_), ..
            }) => {
                creative
                    || hand_needs_met(
                        player_runtime,
                        stream.authority(),
                        assets::item_use::ItemUseRequirement::Arrow,
                        hand,
                    )
            }
            Some(AirUse::GlideRocket) => context.physics.as_deref().is_some_and(|physics| {
                physics.is_active() && physics.mode() == sim::MovementMode::Gliding
            }),
            _ => false,
        },
        creative,
        inventory_revision,
        charge_projectile: hand_projectile(player_runtime, stream.authority(), creative, hand),
        press_consumed: before_flush
            || press_pending
            || attack_holds_off(&context.melee, now_millis, runtime.pulse_pending())
            || context.block_use.press_consumed(),
        target_takes_use: context.press_target.block_takes_press(movement),
    };
    if let Some(reason) = runtime.press_drop_reason(&frame) {
        gameplay::movement::note_click_drop("use", reason);
    }
    let duration = swing_duration(
        context
            .effects
            .mining_tick(sample.tick, movement.completed_tick())
            .0,
    );
    Some(FrozenAirUse {
        frame,
        local_runtime_id: stream.local_player_runtime_id(),
        duration,
        aim_rotation,
    })
}

/// Whether an unresolved or recent attack holds a use press off; a mod's use pulse skips
/// this client delay, so an air use can follow an attack.
fn attack_holds_off(
    melee: &client_interaction::melee::MeleeRuntime,
    now: u64,
    pulse: bool,
) -> bool {
    !pulse && (melee.press_pending() || melee.blocks_use_at(now))
}

/// Commits one proposal through the existing item-use admission and release-fence owners.
pub(crate) fn admit(
    player_runtime: &mut ResMut<client_state::PlayerRuntime>,
    context: &mut ItemUseContext,
    runtime: &mut ItemUseRuntime,
    movement: &mut MovementTicker,
    swings: &mut SwingTracker,
    view: &mut LocalViewPose,
    frozen: &FrozenAirUse,
) {
    admit_with_action_aim(
        runtime,
        swings,
        movement,
        view,
        &frozen.frame,
        frozen.local_runtime_id,
        frozen.duration,
        frozen.aim_rotation,
        &context.network,
    );
    if runtime.take_rocket_boost()
        && let Some(physics) = context.physics.as_deref_mut()
    {
        physics.predict_rocket_boost(frozen.frame.tick);
    }
    if let Some(launch) = runtime.take_riptide_launch()
        && let Some(physics) = context.physics.as_deref_mut()
    {
        movement.request_riptide(physics, launch.level, launch.rotation);
    }
    if let Some((slot, revision, change)) = runtime.take_inventory_change() {
        player_runtime.inventory.ledger_mut().settle_hand_change(
            frozen.frame.hand,
            slot,
            revision,
            &change,
        );
    }
    if let Some(source) = runtime.take_ammunition() {
        player_runtime
            .inventory
            .ledger_mut()
            .settle_ammunition(source);
    }
    if let Some((revision, change)) = runtime.take_armor_change() {
        player_runtime
            .inventory_commands()
            .settle_armor_equip(revision, &change);
    }
}
