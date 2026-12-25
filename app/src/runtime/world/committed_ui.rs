//! The sole FIFO committed-UI drain, before frame input authority.
use super::WorldClock;
use bevy::prelude::DetectChangesMut;
use bevy::{
    prelude::{Res, ResMut, Time},
    time::Real,
};
use chunk_pipeline::WorldStream;
use client_shell::ui_resources::UiRuntimeResource;
use client_ui::block_cracks::consume_committed_block_crack;
use client_ui::ui_runtime::{SequencedLocalAttributes, SequencedUiEvent, UiRuntime};
use client_world::{CommittedControlEvent, CommittedUiEvent};
use session_world::{ClientWorld, FatalError, record_fatal_error};

pub(crate) fn drain_committed_ui_before_authority(
    mut player_runtime: bevy::prelude::ResMut<client_state::PlayerRuntime>,
    mut client_world: ResMut<ClientWorld>,
    mut fatal_error: ResMut<FatalError>,
    clock: Res<WorldClock>,
    mut ui_runtime: ResMut<UiRuntimeResource>,
    time: Res<Time<Real>>,
    mut extension: Option<ResMut<crate::modding::ModRuntime>>,
) {
    let session = clock.session_generation();
    let ability_stream = client_world
        .stream()
        .filter(|stream| {
            fatal_error.0.is_none()
                && client_world.connection.transfer_notice.is_none()
                && stream.inventory_committed_through().is_some()
        })
        .map(|stream| stream.biome_tint_identity().stream());
    // Each write below is skipped when it would change nothing, so an idle frame leaves both
    // resources unchanged for the UI frame's revision.
    if !player_runtime
        .facts
        .local_abilities_synchronized(session, ability_stream)
    {
        player_runtime
            .facts
            .synchronize_local_abilities(session, ability_stream);
    }
    let craft_identity = client_world
        .stream()
        .filter(|_| fatal_error.0.is_none())
        .map(|stream| {
            (
                stream.biome_tint_identity().stream(),
                stream.form_dimension_epoch(),
                stream.inventory_committed_through(),
            )
        });
    client_shell::ui_resources::update(&mut player_runtime, |player| {
        ui_runtime
            .bypass_change_detection()
            .synchronize_crafting_frontier(player, session, craft_identity)
    });
    let Some(stream) = client_world.stream_mut() else {
        return;
    };
    let authority = stream.authority();
    if let Some(name) = authority.actor_display_name(authority.local_player_unique_id())
        && *name != *ui_runtime.local_player_display_name()
    {
        ui_runtime.set_local_player_display_name(name);
    }
    if !ui_runtime.stream_dimension_noted(stream.current_dimension()) {
        ui_runtime.note_stream_dimension(stream.current_dimension());
    }
    let current_dimension = stream.current_dimension();
    let dimension_epoch = stream.form_dimension_epoch();
    #[cfg(not(target_arch = "wasm32"))]
    if ui_runtime.session.experiences.epoch != dimension_epoch {
        ui_runtime.session.experiences.epoch = dimension_epoch;
    }
    if !ui_runtime
        .server_forms()
        .epoch_synchronized(session, dimension_epoch)
    {
        ui_runtime
            .server_forms_mut()
            .synchronize_epoch(session, dimension_epoch);
    }
    if !ui_runtime
        .command_block()
        .epoch_synchronized(dimension_epoch)
    {
        ui_runtime
            .command_block_mut()
            .synchronize_epoch(dimension_epoch);
    }
    if !ui_runtime.locator_epoch_synchronized(dimension_epoch) {
        ui_runtime.synchronize_locator_epoch(dimension_epoch);
    }
    let committed_ui = stream.take_committed_ui();
    let local_millis = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
    // Granted chat handlers rewrite or suppress each retained row before display.
    let mut chat_intercept = extension
        .as_deref_mut()
        .and_then(crate::modding::ModRuntime::chat_handlers)
        .map(crate::modding::chat_handler::intercept);
    if !committed_ui.is_empty() {
        // Rawtext score owners and selectors resolve against the stream's
        // authoritative actor names and player list as of this drain.
        client_shell::ui_resources::update(&mut ui_runtime, |ui| refresh_identities(stream, ui));
    }
    for committed in committed_ui {
        let result = match committed {
            // Every message reaches the extension: its ingress drops and counts envelopes of a
            // world epoch it has left, while their sequence numbers stay spent.
            CommittedUiEvent::Experience { event, .. } => {
                #[cfg(not(target_arch = "wasm32"))]
                ui_runtime.session.experiences.receive(event, local_millis);
                #[cfg(target_arch = "wasm32")]
                bevy::log::debug!(
                    bytes = event.as_bytes().len(),
                    "server extension execution unavailable on this host"
                );
                Ok(())
            }
            CommittedUiEvent::LocalAbilities {
                sequence,
                stream_identity,
                event,
            } => {
                if Some(stream_identity) == ability_stream {
                    player_runtime.facts.apply_local_abilities(
                        session,
                        stream_identity,
                        sequence,
                        event,
                    );
                }
                Ok(())
            }
            CommittedUiEvent::Form {
                sequence,
                dimension_epoch: event_epoch,
                mut event,
            } => {
                if event_epoch != dimension_epoch {
                    continue;
                }
                let npc_unique_id = match &event.model {
                    protocol::ServerFormModel::NpcDialogue(npc) => Some(npc.npc_unique_id),
                    _ => None,
                };
                // Authority may already include actors spawned after this form.
                let npc_actor = npc_unique_id.and_then(|unique_id| {
                    let authority = client_world.stream().unwrap().authority();
                    let snapshot = authority.actor_by_unique_id(unique_id)?;
                    let actor = authority
                        .actor_lifetime(snapshot.runtime_id)
                        .filter(|actor| actor.spawn_revision <= sequence)?;
                    // A dialogue without a scene shows the NPC's synced data.
                    event.use_npc_actor_dialogue(snapshot.npc_dialogue());
                    Some(actor)
                });
                ui_runtime
                    .apply(
                        &mut player_runtime,
                        SequencedUiEvent {
                            session_id: session,
                            fifo_sequence: sequence,
                            local_millis,
                            server_tick: None,
                            event: protocol::UiEvent::Form(event),
                        },
                    )
                    .map(|_| {
                        let store = ui_runtime.server_forms_mut();
                        if let Some(actor) = npc_actor
                            && let Some(entry) = store
                                .active()
                                .filter(|entry| entry.fifo_sequence() == sequence)
                        {
                            let identity = entry.identity;
                            store.bind_npc_actor(identity, actor);
                        }
                    })
            }
            CommittedUiEvent::OpenCommandBlock {
                dimension_epoch: event_epoch,
                position,
            } => {
                if event_epoch == dimension_epoch {
                    ui_runtime.command_block_mut().request(position);
                }
                Ok(())
            }
            // A generic UI entry must never bypass the form lifetime fence.
            CommittedUiEvent::Ui {
                event: protocol::UiEvent::Form(_),
                ..
            } => continue,
            CommittedUiEvent::Ui { sequence, event } => {
                if let protocol::UiEvent::Boss(boss) = &event {
                    let authority = client_world.stream().unwrap().authority();
                    let actor_present = authority
                        .actor_by_unique_id(boss.target_entity_id)
                        .is_some();
                    bevy::log::debug!(
                        sequence,
                        target_entity_id = boss.target_entity_id,
                        action = ?boss.action,
                        actor_present,
                        actors = ?authority.remote_actors().map(|actor| {
                            (actor.unique_id, actor.runtime_id, &actor.kind)
                        }).collect::<Vec<_>>(),
                        "boss actor admission"
                    );
                    // Vanilla resolves the target before dispatch or registration.
                    // A Show before AddActor must not acknowledge a subscription
                    // that cannot yet survive the player's actor-lifetime check.
                    if !actor_present {
                        continue;
                    }
                }
                if let protocol::UiEvent::ShowCredits(credits) = &event {
                    bevy::log::info!(
                        session,
                        sequence,
                        runtime_id = credits.runtime_id,
                        dimension = current_dimension,
                        "committed credits start received"
                    );
                }
                if matches!(
                    event,
                    protocol::UiEvent::Hud(protocol::HudEvent::PlayerStatus(
                        protocol::PlayerStatus::PlayerSpawn
                    ))
                ) {
                    bevy::log::debug!(
                        target: "cinnabar::runtime::world::dimension",
                        sequence,
                        transfer_active = client_world.dimension_transfer_active(),
                        "player spawn readiness received"
                    );
                }
                if UiRuntime::event_writes_player(&event) {
                    player_runtime.set_changed();
                }
                let restated = matches!(&event, protocol::UiEvent::Score(scores)
                    if ui_runtime.restates_scores(scores));
                let envelope = SequencedUiEvent {
                    session_id: clock.session_generation(),
                    fifo_sequence: sequence,
                    local_millis,
                    server_tick: None,
                    event,
                };
                let applied = match chat_intercept.as_deref_mut() {
                    Some(intercept) => ui_runtime
                        .bypass_change_detection()
                        .apply_with_chat(
                            player_runtime.bypass_change_detection(),
                            envelope,
                            Some(intercept),
                        ),
                    None => ui_runtime.bypass_change_detection().apply(
                        player_runtime.bypass_change_detection(),
                        envelope,
                    ),
                };
                if !restated {
                    ui_runtime.set_changed();
                }
                applied.map(|_| ())
            }
            CommittedUiEvent::BlockCrack {
                sequence,
                dimension,
                event,
            } => consume_committed_block_crack(
                // Cracks draw in the world, and this only advances their sequence.
                ui_runtime.bypass_change_detection(),
                clock.session_generation(),
                sequence,
                dimension,
                event,
            ),
            CommittedUiEvent::LocalAttributes {
                sequence,
                server_tick,
                attributes,
            } => {
                gameplay::movement::trace_local_attributes(
                    clock.session_generation(),
                    sequence,
                    server_tick,
                    &attributes,
                );
                let before = ui_runtime.local_display();
                // The only player fact among them.
                let hunger = player_runtime.facts.hunger();
                let applied = ui_runtime.bypass_change_detection().apply_local_attributes(
                    player_runtime.bypass_change_detection(),
                    SequencedLocalAttributes {
                        session_id: clock.session_generation(),
                        fifo_sequence: sequence,
                        local_millis,
                        server_tick,
                        attributes,
                    },
                );
                if ui_runtime.local_display() != before {
                    ui_runtime.set_changed();
                }
                if player_runtime.facts.hunger() != hunger {
                    player_runtime.set_changed();
                }
                applied
            }
            CommittedUiEvent::LocalMetadata {
                sequence, metadata, ..
            } => {
                let before = ui_runtime.local_display();
                let applied = ui_runtime.bypass_change_detection().apply_local_metadata(
                    clock.session_generation(),
                    sequence,
                    metadata.as_ref(),
                );
                if ui_runtime.local_display() != before {
                    ui_runtime.set_changed();
                }
                applied
            }
            CommittedUiEvent::LocalEffect { sequence, event } => ui_runtime.apply_local_effect(
                clock.session_generation(),
                sequence,
                event,
                local_millis,
            ),
            CommittedUiEvent::LocalSpawn {
                sequence,
                health,
                ridden_unique_id,
            } => ui_runtime.apply_local_spawn(
                &mut player_runtime,
                SequencedLocalAttributes {
                    session_id: clock.session_generation(),
                    fifo_sequence: sequence,
                    local_millis,
                    server_tick: 0,
                    attributes: health,
                },
                ridden_unique_id,
            ),
            CommittedUiEvent::LocalMount {
                sequence,
                ridden_unique_id,
            } => ui_runtime.apply_local_mount(
                &mut player_runtime,
                clock.session_generation(),
                sequence,
                ridden_unique_id,
            ),
            CommittedUiEvent::LocalTotemActivation { sequence } => ui_runtime.activate_totem(
                &mut player_runtime,
                clock.session_generation(),
                sequence,
                local_millis,
            ),
            CommittedUiEvent::LocalRespawnReady { sequence } => {
                ui_runtime.apply_respawn_ready(clock.session_generation(), sequence, local_millis)
            }
        };
        if let Err(error) = result {
            player_runtime.facts.clear_local_abilities();
            record_fatal_error(
                &mut fatal_error.0,
                format!("committed UI/gameplay event rejected: {error:?}"),
            );
            return;
        }
    }
    if let Some(stream) = client_world.stream() {
        let has_actor = |id| stream.authority().actor_by_unique_id(id).is_some();
        if !ui_runtime.boss_bars().retains_all(has_actor) {
            ui_runtime.retain_boss_actors(has_actor);
        }
    }
}

/// Refreshes Tab/rawtext identity state when a committed player-list marker
/// reports that the authoritative roster changed without a UI packet. Whether anything the UI
/// keeps changed.
pub(super) fn refresh_player_list_cache_for_controls(
    stream: &WorldStream,
    ui_runtime: &mut UiRuntime,
    controls: &[CommittedControlEvent],
) -> bool {
    player_list_changed(controls) && refresh_identities(stream, ui_runtime)
}

/// Copies the authoritative score owners, player list and roster skins; whether any changed.
fn refresh_identities(stream: &WorldStream, ui_runtime: &mut UiRuntime) -> bool {
    let authority = stream.authority();
    ui_runtime.refresh_raw_text_identities(
        |unique_id| authority.actor_display_name(unique_id),
        authority.player_list_usernames(),
    ) | ui_runtime
        .session
        .player_roster
        .set_entries(authority.player_list_roster())
        | refresh_roster_skins(stream, ui_runtime)
}

/// Whether `controls` report that the authoritative roster changed.
fn player_list_changed(controls: &[CommittedControlEvent]) -> bool {
    controls
        .iter()
        .any(|control| matches!(control, CommittedControlEvent::PlayerListChanged { .. }))
}

/// Copies admitted skin handles from the roster, without requiring a spawned actor; whether any
/// changed.
fn refresh_roster_skins(stream: &WorldStream, ui_runtime: &mut UiRuntime) -> bool {
    ui_runtime.session.player_roster.set_skins(|uuid| {
        match stream.authority().player_list_skin(uuid) {
            Some(protocol::PlayerSkin::Standard(skin)) => Some(skin.clone()),
            _ => None,
        }
    })
}

#[cfg(test)]
pub(crate) mod tests;
