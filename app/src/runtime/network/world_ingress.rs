use super::equipment::{EquipmentIngress, route_equipment_ingress};
use bevy::log::info;
use bevy::prelude::{DetectChangesMut, ResMut};
use chunk_pipeline::WorldStream;
use client_packs::resource_packs::PackApplication;
use client_runtime::{
    ingress::{WORLD_INGRESS_DRAIN_BUDGET, WorldIngressDrain},
    inventory::{
        route_crafting_rules_ingress, route_inventory_ingress, route_item_registry_ingress,
    },
    network::NetworkHandle,
};
use client_shell::ui_resources::UiRuntimeResource;
use client_state::PlayerRuntime;
use protocol::WorldEvent;
use session_world::{
    ClientWorld, WorldSession, digger_registry::PendingRegistry, record_fatal_error,
};
use web_time::Instant;
#[cfg(feature = "acceptance")]
use {
    acceptance::{
        AcceptanceRun,
        model_witness::ModelWitnessFileSource,
        mutation::{
            accepted_move_player_ingress_marker, move_player_ingress_marker,
            write_move_player_ingress_before_source_capture,
        },
    },
    diagnostics::write_stdout_marker,
    session_world::visibility::AppMetrics,
};

/// Records a world event's commit in the latency trace; installed only while tracing.
pub(super) fn trace_committed(fifo: u64) {
    if let Some(trace) = bridge::latency_trace::active() {
        trace.record(
            bridge::latency_trace::kind::COMMITTED,
            &[fifo as i64, trace.now()],
        );
    }
}

/// Runs an item registry's compile off the frame.
fn spawn_registry_compile(work: Box<dyn FnOnce() + Send>) {
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(work);
    #[cfg(target_arch = "wasm32")]
    client_runtime::pack_jobs::item_registry(work);
}

/// Drains available lanes while the stream preserves dependencies and transfer barriers.
#[allow(clippy::too_many_arguments)]
pub(super) fn drain(
    network: &mut NetworkHandle<PackApplication>,
    client_world: &mut ClientWorld,
    fatal_error: &mut Option<String>,
    player_runtime: &mut ResMut<PlayerRuntime>,
    ui_runtime: &mut ResMut<UiRuntimeResource>,
    #[cfg(feature = "acceptance")] acceptance: &mut ResMut<AcceptanceRun>,
    #[cfg(feature = "acceptance")] metrics: &AppMetrics,
    #[cfg(feature = "acceptance")] model_witness_source: &ModelWitnessFileSource,
) {
    let mut drain = WorldIngressDrain::new(Instant::now() + WORLD_INGRESS_DRAIN_BUDGET);
    loop {
        let (ingress, prepared_filters) = if let Some(WorldSession {
            stream,
            pending_digger_registry: held,
            ..
        }) = client_world.session.as_mut()
            && let Some(pending) = held.as_mut()
        {
            match pending.poll(|event| stream.can_admit(&event.event)) {
                Ok(Some((event, filters))) => {
                    *held = None;
                    (client_session::WorldIngress::Event(event), Some(filters))
                }
                Ok(None) => break,
                Err(error) => {
                    record_fatal_error(fatal_error, error.to_owned());
                    break;
                }
            }
        } else {
            let (receiver, pending) = network.world_ingress_mut();
            let ingress =
                match drain.next(receiver, pending, client_world.stream_mut(), Instant::now) {
                    Ok(Some(ingress)) => ingress,
                    Ok(None) => break,
                    Err(error) => {
                        record_fatal_error(
                            fatal_error,
                            format!("world ingress rejected data: {error}"),
                        );
                        break;
                    }
                };
            (ingress, None)
        };
        if prepared_filters.is_none()
            && let Some(trace) = bridge::latency_trace::active()
        {
            let (session, fifo) = ingress.identity();
            trace.record(
                bridge::latency_trace::kind::DRAINED,
                &[session as i64, fifo as i64, trace.now()],
            );
        }
        let sequenced = match ingress {
            client_session::WorldIngress::Event(sequenced) => {
                if prepared_filters.is_none() {
                    network.record_readiness_event_consumed(&sequenced.event);
                }
                sequenced
            }
            client_session::WorldIngress::LevelChunk {
                session_generation,
                sequence,
                event,
                payload,
            } => {
                network.record_level_chunk_consumed();
                let session_generation = session_generation.get();
                let sequence = sequence.get();
                if session_generation != ui_runtime.session_id() {
                    record_fatal_error(
                        fatal_error,
                        format!(
                            "world ingress crossed a session boundary: expected {}, got {session_generation}",
                            ui_runtime.session_id()
                        ),
                    );
                    continue;
                }
                let Some(stream) = client_world.stream_mut() else {
                    record_fatal_error(
                        fatal_error,
                        "received LevelChunk before StartGame bootstrap".to_owned(),
                    );
                    continue;
                };
                #[cfg(feature = "acceptance")]
                let observed_at = Instant::now();
                #[cfg(feature = "acceptance")]
                let metadata = WorldEvent::LevelChunk(event.clone());
                #[cfg(feature = "acceptance")]
                acceptance.observe_mutation(&metadata, observed_at);
                #[cfg(feature = "acceptance")]
                if acceptance.observe_full_view_teleport_ingress(
                    &metadata,
                    sequence,
                    observed_at,
                    stream.current_dimension(),
                    metrics.0.frame_count(),
                ) {
                    stream.schedule_source_capture(sequence);
                }
                let submitted = stream.submit_level_chunk_bytes(sequence, event, payload);
                stream.dispatch_ingress_decode();
                if let Err(error) = submitted {
                    record_fatal_error(
                        fatal_error,
                        format!("world FIFO rejected LevelChunk: {error}"),
                    );
                }
                continue;
            }
            client_session::WorldIngress::FastTransferBarrier {
                session_generation,
                sequence,
                action_sequence,
            } => {
                let session_generation = session_generation.get();
                let sequence = sequence.get();
                if session_generation != ui_runtime.session_id() {
                    record_fatal_error(
                        fatal_error,
                        format!(
                            "fast-transfer barrier crossed a session boundary: expected {}, got {session_generation}",
                            ui_runtime.session_id()
                        ),
                    );
                    continue;
                }
                let Some(stream) = client_world.stream_mut() else {
                    record_fatal_error(
                        fatal_error,
                        "received fast-transfer barrier before StartGame bootstrap".to_owned(),
                    );
                    continue;
                };
                if let Err(error) = stream.commit_barrier(sequence) {
                    record_fatal_error(
                        fatal_error,
                        format!("fast-transfer FIFO marker was rejected: {error}"),
                    );
                    continue;
                }
                info!(
                    session_generation,
                    action_sequence, sequence, "committed fast-transfer FIFO marker"
                );
                continue;
            }
        };
        if sequenced.session_generation.get() != ui_runtime.session_id() {
            record_fatal_error(
                fatal_error,
                format!(
                    "world ingress crossed a session boundary: expected {}, got {}",
                    ui_runtime.session_id(),
                    sequenced.session_generation.get()
                ),
            );
            continue;
        }
        let Some(WorldSession {
            stream,
            digger_filters,
            pending_digger_registry,
            ..
        }) = client_world.session.as_mut()
        else {
            record_fatal_error(
                fatal_error,
                "received world data before StartGame bootstrap".to_owned(),
            );
            continue;
        };
        if prepared_filters.is_none()
            && matches!(
                &sequenced.event,
                WorldEvent::ItemActor(protocol::ItemActorEvent::Registry(_))
            )
        {
            *pending_digger_registry = Some(PendingRegistry::start(
                sequenced,
                std::sync::Arc::clone(digger_filters),
                spawn_registry_compile,
            ));
            break;
        }
        let sequenced = match route_player_ingress(player_runtime, ui_runtime, stream, sequenced) {
            Ok(Some(sequenced)) => sequenced,
            Ok(None) => continue,
            Err(error) => {
                record_fatal_error(fatal_error, error);
                continue;
            }
        };
        if let Some(filters) = prepared_filters {
            let old = std::mem::replace(digger_filters, filters);
            client_runtime::session::release_off_frame(old);
        }
        if matches!(&sequenced.event, WorldEvent::Actor(protocol::ActorEvent::Status(status))
            if status.runtime_id == stream.authority().local_player_runtime_id()
                && status.kind == protocol::ActorStatusKind::TotemActivate)
        {
            ui_runtime.retain_totem_snapshot(
                player_runtime,
                sequenced.session_generation.get(),
                sequenced.sequence.get(),
            );
        }
        #[cfg(feature = "acceptance")]
        observe_event(
            acceptance,
            metrics,
            model_witness_source,
            stream,
            &sequenced,
        );
        let submitted = stream.submit(sequenced.sequence.get(), sequenced.event);
        stream.dispatch_ingress_decode();
        if let Err(error) = submitted {
            record_fatal_error(fatal_error, format!("world FIFO rejected data: {error}"));
        }
    }
    if let Some(stream) = client_world.stream_mut() {
        client_runtime::item_diagnostics::equipment(stream.take_equipment_notices());
    }
}

/// Commits local inventory events, returning only events that still need world submission.
fn route_player_ingress(
    player_runtime: &mut ResMut<PlayerRuntime>,
    ui_runtime: &mut ResMut<UiRuntimeResource>,
    stream: &mut WorldStream,
    sequenced: client_session::SequencedWorldEvent,
) -> Result<Option<client_session::SequencedWorldEvent>, String> {
    if matches!(&sequenced.event, WorldEvent::Equipment(_)) {
        let routed = route_equipment_ingress(
            player_runtime.bypass_change_detection(),
            ui_runtime.bypass_change_detection(),
            sequenced,
        );
        // Another actor's equipment only advances the router's sequence, which nothing draws.
        if !matches!(routed, Ok(EquipmentIngress::ActorPresentation(_))) {
            player_runtime.set_changed();
            ui_runtime.set_changed();
        }
        match routed {
            Ok(EquipmentIngress::ActorPresentation(sequenced)) => Ok(Some(*sequenced)),
            Ok(EquipmentIngress::CommitOnly { fifo_sequence }) => {
                if let Err(error) = stream.commit(fifo_sequence) {
                    return Err(format!(
                        "world FIFO rejected local equipment commit: {error}"
                    ));
                }
                Ok(None)
            }
            Ok(EquipmentIngress::Buffered) => Ok(None),
            Err(error) => Err(format!("equipment ingress rejected: {error:?}")),
        }
    } else if matches!(&sequenced.event, WorldEvent::Inventory(_)) {
        let commit_sequence = match route_inventory_ingress(player_runtime, ui_runtime, sequenced) {
            Ok(sequence) => sequence,
            Err(error) => {
                return Err(format!("inventory ingress rejected: {error:?}"));
            }
        };
        if let Err(error) = stream.commit(commit_sequence) {
            return Err(format!("world FIFO rejected inventory commit: {error}"));
        }
        Ok(None)
    } else {
        if matches!(&sequenced.event, WorldEvent::GameRules(_))
            && let Err(error) = route_crafting_rules_ingress(player_runtime, ui_runtime, &sequenced)
        {
            return Err(format!("crafting rule ingress rejected: {error:?}"));
        }
        if matches!(
            &sequenced.event,
            WorldEvent::ItemActor(protocol::ItemActorEvent::Registry(_))
        ) && let Err(error) = route_item_registry_ingress(player_runtime, ui_runtime, &sequenced)
        {
            return Err(format!("item registry ingress rejected: {error:?}"));
        }
        Ok(Some(sequenced))
    }
}

/// Records ordinary ingress and schedules any requested source capture before submitting it.
#[cfg(feature = "acceptance")]
fn observe_event(
    acceptance: &mut AcceptanceRun,
    metrics: &AppMetrics,
    model_witness_source: &ModelWitnessFileSource,
    stream: &mut WorldStream,
    sequenced: &client_session::SequencedWorldEvent,
) {
    let observed_at = Instant::now();
    if model_witness_source.configured()
        && let protocol::WorldEvent::MovePlayer(movement) = &sequenced.event
        && let Some(marker) =
            move_player_ingress_marker(sequenced.sequence.get(), movement.position)
    {
        let mut stdout = diagnostics::console::stdout();
        write_stdout_marker(&mut stdout, &marker);
    }
    acceptance.observe_mutation(&sequenced.event, observed_at);
    let accepted_binding_ingress = acceptance.observe_full_view_teleport_ingress(
        &sequenced.event,
        sequenced.sequence.get(),
        observed_at,
        stream.current_dimension(),
        metrics.0.frame_count(),
    );
    if accepted_binding_ingress {
        if let Some(ingress_marker) = accepted_move_player_ingress_marker(
            accepted_binding_ingress,
            sequenced.sequence.get(),
            &sequenced.event,
        ) {
            let mut stdout = diagnostics::console::stdout();
            write_move_player_ingress_before_source_capture(&mut stdout, &ingress_marker, || {
                stream.schedule_source_capture(sequenced.sequence.get())
            });
        } else {
            stream.schedule_source_capture(sequenced.sequence.get());
        }
    }
}

#[cfg(test)]
mod crafting_rule_tests {
    use super::route_crafting_rules_ingress;
    use client_session::SequencedWorldEvent;
    use client_ui::ui_runtime::UiRuntime;
    use protocol::WorldEvent;

    #[test]
    fn crafting_rules_route_to_inventory_at_the_world_commit_position() {
        let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
        let mut runtime = UiRuntime::new(1);
        let event = SequencedWorldEvent {
            session_generation: simulation_clock::identity::SessionGeneration::new(1),
            sequence: protocol::identity::FifoSequence::new(5),
            event: WorldEvent::GameRules(protocol::GameRulesEvent {
                daylight_cycle: None,
                weather_cycle: None,
                hud: Default::default(),
                death: Default::default(),
                crafting: protocol::CraftingRules {
                    recipes_unlock: None,
                    limited_crafting: Some(true),
                },
            }),
        };
        route_crafting_rules_ingress(&mut player, &mut runtime, &event).unwrap();
        player
            .inventory
            .synchronize_crafting_frontier(1, Some((1, 0, Some(4))));
        player.inventory.drain_pending_inventory();
        assert!(
            !player
                .inventory
                .crafting_rules()
                .unwrap()
                .requires_manual_unlock()
        );
        player
            .inventory
            .synchronize_crafting_frontier(1, Some((1, 0, Some(5))));
        player.inventory.finish_drain();
        assert!(
            player
                .inventory
                .crafting_rules()
                .unwrap()
                .requires_manual_unlock()
        );
    }
}

#[cfg(test)]
mod equipment_marks_tests {
    use super::*;
    use bevy::{
        ecs::system::RunSystemOnce,
        prelude::{DetectChanges, World},
    };

    /// Fighters around the player swap items all the time; only the player's own equipment may
    /// mark what the UI frame is built from.
    #[test]
    fn only_local_equipment_marks_the_ui_and_player() {
        let mut player = PlayerRuntime(player_state::PlayerState::new(1));
        let mut ui = client_ui::ui_runtime::UiRuntime::new(1);
        ui.publish_local_runtime_id(&mut player, 1, 42).unwrap();
        let mut world = World::new();
        world.insert_resource(player);
        world.insert_resource(UiRuntimeResource(ui));
        for (sequence, actor_runtime_id, marks) in [(1, 99, false), (2, 42, true), (3, 99, false)] {
            let ticks = |world: &World| {
                [
                    world.resource_ref::<UiRuntimeResource>().last_changed(),
                    world.resource_ref::<PlayerRuntime>().last_changed(),
                ]
            };
            world.increment_change_tick();
            let before = ticks(&world);
            let routed = world
                .run_system_once(
                    move |mut player: ResMut<PlayerRuntime>, mut ui: ResMut<UiRuntimeResource>| {
                        let mut stream = WorldStream::new(protocol::WorldBootstrap {
                            dimension: 0,
                            local_player_runtime_id: 42,
                            local_player_unique_id: 1,
                            player_position: [0.0; 3],
                            world_spawn_position: [0; 3],
                            air_network_id: 0,
                            block_network_ids_are_hashes: false,
                        });
                        for earlier in 1..sequence {
                            stream.commit(earlier).unwrap();
                        }
                        let event = client_session::SequencedWorldEvent {
                            session_generation: simulation_clock::identity::SessionGeneration::new(
                                1,
                            ),
                            sequence: protocol::identity::FifoSequence::new(sequence),
                            event: WorldEvent::Equipment(protocol::EquipmentEvent {
                                actor_runtime_id,
                                stack: protocol::NetworkItemStack::empty(),
                                inventory_slot: 0,
                                selected_slot: 0,
                                window_id: 0,
                                handedness: None,
                            }),
                        };
                        route_player_ingress(&mut player, &mut ui, &mut stream, event)
                            .unwrap()
                            .is_some()
                    },
                )
                .unwrap();
            assert_eq!(routed, !marks, "only remote equipment goes on to the world");
            let after = ticks(&world);
            assert_eq!(
                [0, 1].map(|resource| before[resource] != after[resource]),
                [marks; 2],
                "actor {actor_runtime_id}"
            );
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod registry_worker_tests {
    #[test]
    fn registry_compiler_runs_on_a_worker() {
        let (compiled, thread) = std::sync::mpsc::channel();
        super::spawn_registry_compile(Box::new(move || {
            compiled.send(std::thread::current().id()).unwrap();
        }));
        let worker = thread.recv_timeout(test_time::DEFAULT_TIMEOUT).unwrap();
        assert_ne!(worker, std::thread::current().id());
    }
}
