use super::*;
use crate::ingestion::Consumers;

/// Consumer slots occupied by queued events or promised to unfinished ones.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommitSlots {
    controls: usize,
    ui: usize,
    audio: usize,
    camera: usize,
    shapes: usize,
    cooldowns: usize,
}

impl CommitSlots {
    // A lifetime change publishes flags and speed plus a transition or local death.
    const MAX_CONTROLS: usize = 3;

    /// Output reservations exclude read dependencies such as a camera's audio ordering fence.
    pub(crate) fn for_event(event: &WorldEvent, consumers: Consumers) -> Self {
        let writes = |lane| usize::from(consumers.contains(lane));
        let slots = Self {
            controls: writes(Consumers::CONTROLS),
            ui: writes(Consumers::UI),
            audio: writes(Consumers::AUDIO),
            camera: writes(Consumers::CAMERA),
            shapes: writes(Consumers::SHAPES),
            cooldowns: 0,
        };
        match event {
            WorldEvent::ItemCooldown(_) => Self {
                controls: 0,
                cooldowns: 1,
                ..slots
            },
            WorldEvent::Camera(_) => Self { audio: 0, ..slots },
            WorldEvent::Inventory(_) | WorldEvent::OpenSign(_) | WorldEvent::MapData(_) => {
                Self { ui: 0, ..slots }
            }
            WorldEvent::ChangeDimension(_) => Self {
                controls: Self::MAX_CONTROLS,
                ui: 1,
                ..slots
            },
            // A rocket can keep its launch sound until the first actor tick.
            WorldEvent::Actor(
                ActorEvent::Spawn(_)
                | ActorEvent::PlayerSpawn { .. }
                | ActorEvent::PaintingSpawn { .. },
            ) => Self {
                controls: Self::MAX_CONTROLS,
                audio: 1,
                ..slots
            },
            WorldEvent::Actor(ActorEvent::Remove(_)) => Self {
                controls: 2,
                ..slots
            },
            WorldEvent::WorldSpawn(_) | WorldEvent::ServerFog(_) | WorldEvent::ServerPolicy(_) => {
                Self::default()
            }
            WorldEvent::GameRules(rules) => Self {
                controls: usize::from(rules.daylight_cycle.is_some())
                    + usize::from(rules.weather_cycle.is_some()),
                ui: usize::from(!rules.hud.is_empty() || !rules.death.is_empty()),
                ..slots
            },
            WorldEvent::Actor(ActorEvent::Attributes(_)) => Self {
                controls: 2 * slots.controls,
                ..slots
            },
            _ => slots,
        }
    }

    /// Returns unpromised space in each bounded queue.
    pub(crate) fn available(self, reserved: Self) -> Self {
        let mut free = Self {
            controls: COMMITTED_CONTROL_CAPACITY,
            ui: COMMITTED_UI_CAPACITY,
            audio: COMMITTED_AUDIO_CAPACITY,
            camera: COMMITTED_CAMERA_CAPACITY,
            shapes: WORLD_EVENT_CAPACITY,
            cooldowns: WORLD_EVENT_CAPACITY,
        };
        free.release(self);
        free.release(reserved);
        free
    }

    /// Whether every output fits its own queue.
    pub fn covers(self, outputs: Self) -> bool {
        self.controls >= outputs.controls
            && self.ui >= outputs.ui
            && self.audio >= outputs.audio
            && self.camera >= outputs.camera
            && self.shapes >= outputs.shapes
            && self.cooldowns >= outputs.cooldowns
    }

    /// Returns headroom guaranteed even for packets with maximum fanout.
    pub(crate) fn guaranteed(self) -> usize {
        (self.controls / Self::MAX_CONTROLS)
            .min(self.ui)
            .min(self.audio)
            .min(self.camera)
            .min(self.shapes)
            .min(self.cooldowns)
    }

    /// Holds output space until commit or cancellation.
    pub(crate) fn reserve(&mut self, slots: Self) {
        self.controls += slots.controls;
        self.ui += slots.ui;
        self.audio += slots.audio;
        self.camera += slots.camera;
        self.shapes += slots.shapes;
        self.cooldowns += slots.cooldowns;
    }

    /// Returns the promise when ownership passes to the consumer or the event leaves.
    pub(crate) fn release(&mut self, slots: Self) {
        self.controls -= slots.controls;
        self.ui -= slots.ui;
        self.audio -= slots.audio;
        self.camera -= slots.camera;
        self.shapes -= slots.shapes;
        self.cooldowns -= slots.cooldowns;
    }
}

/// One clock packet can contain arbitrarily many rows. Expand them only on delivery.
pub(super) enum QueuedControl {
    Single(CommittedControlEvent),
    Clocks {
        sequence: u64,
        updates: VecDeque<protocol::WorldClockUpdateEvent>,
    },
}

impl WorldAuthority {
    /// Applies life entries in wire order and emits at most one input hold per packet.
    pub(super) fn publish_local_life(
        &mut self,
        sequence: u64,
        entries: impl IntoIterator<Item = bool>,
    ) {
        let mut died = false;
        for dead in entries {
            died |= dead && self.local.local_player_dead != Some(true);
            self.local.local_player_dead = Some(dead);
        }
        if died {
            self.push_committed_control(CommittedControlEvent::LocalDeath { sequence });
        }
    }

    /// Publishes spawn health and its mount together, returning whether a health batch exists.
    pub(super) fn publish_spawn_health(
        &mut self,
        sequence: u64,
        attributes: &[protocol::ActorAttribute],
    ) -> bool {
        let health: Arc<[_]> = attributes
            .iter()
            .filter(|attribute| {
                attribute.name.as_ref() == protocol_ids::Attribute::Health.wire_name()
            })
            .cloned()
            .collect();
        if health.is_empty() {
            return false;
        }
        self.push_committed_ui(CommittedUiEvent::LocalSpawn {
            sequence,
            health,
            ridden_unique_id: self
                .actors
                .linked_unique_id(self.local.local_player_unique_id),
        });
        true
    }

    /// Retires an unknown initial death before its delayed health snapshot arrives.
    pub(super) fn commit_local_respawn_ready(&mut self, sequence: u64) {
        self.local.local_player_dead.get_or_insert(true);
        self.push_committed_ui(CommittedUiEvent::LocalRespawnReady { sequence });
    }

    /// Queues one respawn phase; only a ready one moves the player.
    pub fn commit_respawn(
        &mut self,
        sequence: u64,
        respawn: RespawnEvent,
    ) -> ResolvedServerPosition {
        let resolved = if respawn.ready_to_spawn() {
            self.commit_local_respawn_ready(sequence);
            self.resolve_position(sequence, respawn.position)
        } else {
            self.resolved_server_position()
        };
        self.push_committed_control(CommittedControlEvent::Respawn {
            sequence,
            respawn,
            resolved,
        });
        resolved
    }

    /// Counts synchronized sounds until they leave the actor store or the audio queue.
    pub fn committed_slots(&self) -> CommitSlots {
        CommitSlots {
            controls: self.committed.committed_controls.len(),
            ui: self.committed.committed_ui.len(),
            audio: self.committed.committed_audio.len() + self.actors.synchronized_audio_count(),
            camera: self.committed.committed_camera.len(),
            shapes: self.committed.committed_primitive_shapes.len(),
            cooldowns: self.committed.committed_item_cooldowns.len(),
        }
    }

    /// Total consumer occupancy for diagnostics.
    pub fn retained_commit_count(&self) -> usize {
        let slots = self.committed_slots();
        slots.controls + slots.ui + slots.audio + slots.camera + slots.shapes + slots.cooldowns
    }

    /// Returns undelivered controls to the front without changing their order.
    pub fn restore_committed_controls(
        &mut self,
        controls: impl DoubleEndedIterator<Item = CommittedControlEvent>,
    ) {
        let queue = &mut self.committed.committed_controls;
        for control in controls.rev() {
            let queued = match control {
                CommittedControlEvent::WorldClocks { sequence, update } => {
                    if let Some(QueuedControl::Clocks {
                        sequence: first,
                        updates,
                    }) = queue.front_mut()
                        && *first == sequence
                    {
                        updates.push_front(update);
                        continue;
                    }
                    QueuedControl::Clocks {
                        sequence,
                        updates: VecDeque::from([update]),
                    }
                }
                control => QueuedControl::Single(control),
            };
            assert!(queue.len() < COMMITTED_CONTROL_CAPACITY);
            queue.push_front(queued);
        }
    }

    /// True while a committed teleport, correction, dimension change or spawn awaits local physics.
    pub fn has_pending_spatial_control(&self) -> bool {
        self.committed.committed_controls.iter().any(|queued| {
            let QueuedControl::Single(control) = queued else {
                return false;
            };
            match control {
                CommittedControlEvent::MovePlayer { .. }
                | CommittedControlEvent::LocalActorMove { .. }
                | CommittedControlEvent::PlayerMovementCorrection { .. }
                | CommittedControlEvent::ChangeDimension { .. } => true,
                CommittedControlEvent::Respawn { respawn, .. } => respawn.ready_to_spawn(),
                _ => false,
            }
        })
    }

    /// Drains committed control events in their original order.
    pub fn take_committed_controls(&mut self) -> Vec<CommittedControlEvent> {
        let queue = &mut self.committed.committed_controls;
        let mut controls = Vec::with_capacity(queue.len());
        for queued in queue.drain(..) {
            match queued {
                QueuedControl::Single(control) => controls.push(control),
                QueuedControl::Clocks { sequence, updates } => controls.extend(
                    updates
                        .into_iter()
                        .map(|update| CommittedControlEvent::WorldClocks { sequence, update }),
                ),
            }
        }
        controls
    }
    /// Drains committed UI events in their original order.
    pub fn take_committed_ui(&mut self) -> Vec<CommittedUiEvent> {
        self.committed.committed_ui.drain(..).collect()
    }
    /// Drains committed audio events in their original order.
    pub fn take_committed_audio(&mut self) -> Vec<CommittedAudioEvent> {
        self.committed.committed_audio.drain(..).collect()
    }
    /// Drains committed particle events in their original order.
    pub fn take_committed_particles(&mut self) -> Vec<CommittedParticleEvent> {
        self.take_committed_particle_queue().drain().collect()
    }
    /// Transfers committed particle events with their queue admission information.
    pub fn take_committed_particle_queue(&mut self) -> crate::ParticleQueue {
        let mut queue = std::mem::take(&mut self.committed.committed_particles);
        queue.retain_live_sources(|lifetime| {
            self.actor_lifetime(lifetime.runtime_id) == Some(lifetime)
        });
        queue
    }
    /// Drains the mods that snapshots committed since the last call disabled, including those a
    /// newer snapshot already allows again.
    pub fn take_disabled_mods(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.server.disabled_mods)
    }
    /// Removes the next shape packet without allocating a per-frame collection.
    pub fn pop_primitive_shapes(&mut self) -> Option<PrimitiveShapesEvent> {
        self.committed.committed_primitive_shapes.pop_front()
    }
    /// Removes the next server-started item cooldown received before sequence `before`.
    pub fn pop_item_cooldown(&mut self, before: u64) -> Option<protocol::ItemCooldownEvent> {
        let queue = &mut self.committed.committed_item_cooldowns;
        queue
            .pop_front_if(|(sequence, _)| *sequence < before)
            .map(|(_, event)| event)
    }

    /// Drains committed camera events in their original order.
    pub fn take_committed_camera(&mut self) -> Vec<CommittedCameraEvent> {
        self.committed.committed_camera.drain(..).collect()
    }
}
