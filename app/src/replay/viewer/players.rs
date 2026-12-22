//! Draws a clip's players through the live client's actor animation and publication.

use super::{Playback, ReplayCamera, update_playback};
use crate::replay::{
    clip::Clip,
    players::{Look, Motion},
};
use actor_animation::ActorLifetimeId;
use anyhow::{Result, anyhow};
use assets::{NetworkIdMode, RuntimeAssets, RuntimeEntityAssets};
use bevy::prelude::{
    App, IntoScheduleConfigs, Res, ResMut, Resource, Single, Transform, Update, With,
};
use chunk_pipeline::WorldStream;
use client_presentation::{
    ClientPresentationPlugin,
    actor_publication::{
        ActorFrameInput, ActorFramePublication, ActorFrameState, ActorWorld,
        publish_actor_render_frame,
    },
    camera::{CameraSettingsAuthority, SpectatorCamera},
    local_player::{LocalAvatarPresentation, LocalAvatarVisibilityCarrier, LocalViewPose},
    prepared_actor_artwork::PreparedActorArtwork,
};
use client_world::RecordedPlayerTick;
use launcher::replays::Camera;
use protocol::{
    ActorEvent, ActorKind, ActorSpawnEvent, DimensionRange, PlayerListEntry, PlayerListUpdateEvent,
    PlayerSkin, WorldBootstrap, WorldEvent,
};
use render_api::StandardSkin;
use std::{collections::BTreeSet, sync::Arc, time::Duration};

const TICK: Duration = simulation_clock::TICK_DURATION;
/// Ticks replayed before a seek's target, so limbs and held items arrive in motion.
const SETTLE_TICKS: u32 = 20;
/// The stream's own local player, which the clip never spawns.
const LOCAL_RUNTIME_ID: u64 = 1;

struct Body {
    number: u32,
    worn: Arc<Look>,
    hidden: bool,
}

impl Body {
    fn runtime_id(&self) -> u64 {
        LOCAL_RUNTIME_ID + 1 + u64::from(self.number)
    }

    fn uuid(&self) -> [u8; 16] {
        u128::from(self.runtime_id()).to_le_bytes()
    }
}

/// An offline world holding only the clip's players, ticked to wherever the playhead is.
#[derive(Resource)]
pub(super) struct ReplayPlayers {
    stream: WorldStream,
    entities: Arc<RuntimeEntityAssets>,
    default_skin: StandardSkin,
    sequence: u64,
    bodies: Vec<Body>,
    /// The last tick the stream ran; it moves the players from its start to its end.
    tick: Option<u32>,
    settled: bool,
    /// Session artwork the live client replaces; a clip draws the startup art only.
    session_artwork: Option<Arc<PreparedActorArtwork>>,
}

impl ReplayPlayers {
    pub(super) fn new(
        clip: &Clip,
        terrain: Arc<RuntimeAssets>,
        entities: Arc<RuntimeEntityAssets>,
        default_skin: StandardSkin,
    ) -> Result<Self> {
        let bootstrap = WorldBootstrap {
            local_player_unique_id: LOCAL_RUNTIME_ID as i64,
            local_player_runtime_id: LOCAL_RUNTIME_ID,
            dimension: protocol::OVERWORLD_DIMENSION_ID,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: terrain
                .air_network_id(NetworkIdMode::Sequential)
                .unwrap_or_default(),
            block_network_ids_are_hashes: false,
        };
        let mut stream = WorldStream::new_with_asset_sets(
            bootstrap,
            terrain,
            Arc::clone(&entities),
            [0.0; 3],
            None,
        );
        // Without height every position takes open sky light, as the clip's terrain does.
        stream.set_start_game_overworld_range(DimensionRange {
            base_sub_chunk_y: 0,
            sub_chunk_count: 0,
        });
        stream.share_recorded_skins();
        stream.seed_item_registry(protocol::ItemRegistryEvent {
            entries: protocol::vanilla_item_registry(),
        });
        let numbers: BTreeSet<u32> = clip
            .samples
            .iter()
            .flat_map(|sample| &sample.players)
            .map(|frame| frame.player)
            .collect();
        let mut players = Self {
            stream,
            entities,
            default_skin,
            sequence: 0,
            bodies: Vec::with_capacity(numbers.len()),
            tick: None,
            settled: false,
            session_artwork: None,
        };
        for number in numbers {
            let first = clip
                .samples
                .iter()
                .find_map(|sample| sample.player(number))
                .expect("numbers come from the samples");
            players.spawn(number, &first.look)?;
        }
        Ok(players)
    }

    fn submit(&mut self, event: ActorEvent) -> Result<()> {
        self.sequence += 1;
        self.stream
            .submit(self.sequence, WorldEvent::Actor(event))
            .map_err(|error| anyhow!("prepare replay players: {error:?}"))?;
        self.discard_commits();
        Ok(())
    }

    /// Drops what the live client would show or play, which otherwise fills the stream.
    fn discard_commits(&mut self) {
        self.stream.take_committed_controls();
        self.stream.take_committed_ui();
        self.stream.take_committed_audio();
    }

    fn skin(&self, skin: Option<&StandardSkin>) -> PlayerSkin {
        PlayerSkin::Standard(skin.unwrap_or(&self.default_skin).clone())
    }

    fn spawn(&mut self, number: u32, look: &Arc<Look>) -> Result<()> {
        let body = Body {
            number,
            worn: Arc::clone(look),
            hidden: false,
        };
        let unique_id = -(body.runtime_id() as i64);
        self.submit(ActorEvent::PlayerList(PlayerListUpdateEvent {
            entries: Arc::from([PlayerListEntry::Add {
                uuid: body.uuid(),
                unique_id,
                username: "".into(),
                verified: true,
                xuid: "".into(),
                skin: self.skin(look.skin.as_deref()),
            }]),
        }))?;
        self.submit(ActorEvent::Spawn(ActorSpawnEvent {
            dimension: protocol::OVERWORLD_DIMENSION_ID,
            unique_id,
            runtime_id: body.runtime_id(),
            kind: ActorKind::Player {
                uuid: body.uuid(),
                username: "".into(),
            },
            position: [0.0; 3],
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: Default::default(),
            metadata: Arc::from([]),
            attributes: Arc::from([]),
            properties: Arc::from([]),
            links: Arc::from([]),
        }))?;
        self.stream
            .dress_recorded_player(body.runtime_id(), &look.equipment);
        self.bodies.push(body);
        Ok(())
    }

    /// Whether every player that can draw does, so a video never starts on missing bodies.
    pub(super) fn settled(&self) -> bool {
        self.settled
    }

    fn lifetime(&self, number: u32) -> Option<ActorLifetimeId> {
        let body = self.bodies.iter().find(|body| body.number == number)?;
        self.stream.authority().actor_lifetime(body.runtime_id())
    }

    /// Ticks the players to `at` and returns how far into its tick that lies. Any seek but a
    /// short one forward starts over a little before its target.
    pub(super) fn seek(&mut self, clip: &Clip, at: Duration) -> f32 {
        let target = (at.as_nanos() / TICK.as_nanos()) as u32;
        let next = match self.tick {
            Some(tick) if (tick..=tick + SETTLE_TICKS).contains(&target) => tick + 1,
            _ => {
                let start = target.saturating_sub(SETTLE_TICKS);
                self.advance(clip, [TICK * start; 2], true);
                start
            }
        };
        for tick in next..=target {
            self.advance(clip, [TICK * tick, TICK * (tick + 1)], false);
        }
        self.tick = Some(target);
        self.discard_commits();
        self.settled = !self.stream.prepare_recorded_appearances();
        (at - TICK * target).as_secs_f32() / TICK.as_secs_f32()
    }

    /// Runs one tick that takes every player from where the clip has it at `from` to `to`.
    fn advance(&mut self, clip: &Clip, [from, to]: [Duration; 2], jump: bool) {
        for index in 0..self.bodies.len() {
            let number = self.bodies[index].number;
            let start = clip.player_at(number, from);
            let Some((look, end)) = clip.player_at(number, to).or(start) else {
                self.hide(index);
                continue;
            };
            self.wear(index, look);
            let start = start.map(|(_, motion)| motion);
            let teleported =
                jump || start.is_none_or(|start| start.teleports_to(&end, to.saturating_sub(from)));
            let swing = start.filter(|_| !teleported).unwrap_or(end).swing;
            let body = &mut self.bodies[index];
            body.hidden = false;
            let runtime_id = body.runtime_id();
            self.stream
                .feed_recorded_player(runtime_id, &tick(&end, swing, teleported));
        }
        self.stream.set_actor_animation_view(None);
        self.stream.advance_actor_interpolation_frame(1);
    }

    fn hide(&mut self, index: usize) {
        let body = &mut self.bodies[index];
        if !std::mem::replace(&mut body.hidden, true) {
            let runtime_id = body.runtime_id();
            self.stream
                .feed_recorded_player(runtime_id, &tick(&Motion::default(), 0.0, true));
        }
    }

    fn wear(&mut self, index: usize, look: &Arc<Look>) {
        let body = &mut self.bodies[index];
        let previous = std::mem::replace(&mut body.worn, Arc::clone(look));
        if Arc::ptr_eq(&previous, look) {
            return;
        }
        let (runtime_id, uuid) = (body.runtime_id(), body.uuid());
        self.stream
            .dress_recorded_player(runtime_id, &look.equipment);
        if previous.skin != look.skin {
            let skin = self.skin(look.skin.as_deref());
            if let Err(error) = self.submit(ActorEvent::Skin { uuid, skin }) {
                bevy::log::warn!("{error:#}");
            }
        }
    }

    fn world(&mut self) -> ActorWorld<'_> {
        ActorWorld {
            stream: Some(&mut self.stream),
            collisions: None,
            entity_assets: Some(&self.entities),
            pack_entities: None,
            session_items: None,
            prepared_actor_artwork: &mut self.session_artwork,
        }
    }
}

/// A default motion has no scale, which hides the body.
fn tick(motion: &Motion, swing_from: f32, teleported: bool) -> RecordedPlayerTick {
    RecordedPlayerTick {
        position: motion.position,
        pitch: motion.pitch,
        yaw: motion.yaw,
        head_yaw: motion.head_yaw,
        scale: motion.scale,
        flags: motion.flags,
        on_ground: motion.on_ground,
        swing: [swing_from, motion.swing],
        teleported,
    }
}

pub(super) fn install(app: &mut App, players: ReplayPlayers) {
    app.add_plugins(ClientPresentationPlugin)
        .insert_resource(players)
        .init_resource::<SpectatorCamera>()
        .init_resource::<CameraSettingsAuthority>()
        .init_resource::<LocalViewPose>()
        .init_resource::<LocalAvatarPresentation>()
        .init_resource::<LocalAvatarVisibilityCarrier>()
        .init_resource::<render_scene::HandRigScene>()
        .add_systems(
            Update,
            (seek, pose, prepare, publish_actor_render_frame)
                .chain()
                .after(update_playback),
        );
}

/// Moves the players to the playhead, leaving out the one whose eyes the camera shows.
fn seek(
    playback: Res<Playback>,
    camera: Single<&Transform, With<ReplayCamera>>,
    mut players: ResMut<ReplayPlayers>,
    mut state: ResMut<ActorFrameState>,
    mut view: ResMut<LocalViewPose>,
    mut spectator: ResMut<SpectatorCamera>,
) {
    let partial_tick = players.seek(&playback.clip, playback.at);
    state.stage_between_ticks(partial_tick);
    *view = LocalViewPose::new(camera.translation, camera.rotation);
    spectator.target = (playback.camera == Camera::Recorded)
        .then(|| playback.clip.eyes_at(playback.at))
        .flatten()
        .and_then(|eyes| players.lifetime(eyes));
}

fn pose(mut players: ResMut<ReplayPlayers>, params: ActorFramePublication) {
    let input = ActorFrameInput {
        cosmetics: Vec::new(),
        remote_hats: Vec::new(),
        local_feed: None,
        predicted_eye: None,
        predicted_feet: None,
        local_equipment: Arc::default(),
        swing_progress: None,
        renders_game: true,
        hide_hand: true,
        custom_emote: None,
        remote_emotes: Vec::new(),
    };
    client_presentation::actor_publication::advance_actor_frame(
        players.world(),
        input,
        |_| {},
        |_, _| (None, None),
        params,
    );
}

fn prepare(mut players: ResMut<ReplayPlayers>, params: ActorFramePublication) {
    client_presentation::actor_publication::prepare_actor_render_frame(
        players.world(),
        None,
        |_, _, _, _| false,
        None,
        params,
    );
}

#[cfg(test)]
mod tests;
