//! Watches the client while it records and writes the recording's sidecar manifests. Reads only
//! what is on screen or already public; the server's address is reduced to a [`ServerType`].

use std::{io, path::Path};

use bevy::{ecs::query::QueryState, prelude::*, time::Real};
use client_presentation::camera::FlyCamera;
use client_world::ActorCombatKind;
use developer_control::{
    protocol::RecordSettings,
    sidecar::{
        ActorTarget, Build, ChunkMilestones, CombatCredit, EventKind, EventLog, FrameTimes,
        Manifest, Outcome, ResourcePack, Scene, ServerType, Setup, SidecarPaths,
    },
};
use render_scene::shaderpack::{ShaderPackRendering, ShaderPackStatus};
use session_world::ClientWorld;

use crate::{developer_control::camera::ScriptedCamera, session::SessionController};

type ShaderCameras = QueryState<(), (With<FlyCamera>, With<ShaderPackRendering>)>;

/// One recording's facts and events, with what each was last seen as.
pub(super) struct Evidence {
    setup: Setup,
    size: UVec2,
    server_type: ServerType,
    scene: Scene,
    log: EventLog,
    shader_cameras: ShaderCameras,
    shader_pack: Option<String>,
    resource_packs: Vec<ResourcePack>,
    /// When the scripted path being followed started, and how far it had played.
    camera: Option<(f64, f32)>,
    /// The session `combat_revision` and `credit` belong to; `None` outside a world.
    combat_session: Option<u64>,
    attack_sequence: u64,
    combat_revision: u64,
    credit: CombatCredit,
    /// Hits and kills since the last captured frame.
    combat: Vec<EventKind>,
    chunks: ChunkMilestones,
    frame_times: FrameTimes,
}

/// What finishing wrote, for the `record_stop` reply.
pub(super) struct Written {
    pub paths: SidecarPaths,
    pub encoder: &'static str,
    pub verified_realtime: bool,
}

impl Evidence {
    /// Takes the current state as the baseline, so events report only later changes.
    pub(super) fn new(world: &mut World, settings: &RecordSettings, size: UVec2) -> Self {
        let mut shader_cameras = world.query_filtered();
        let shader_pack = drawn_shader_pack(world, &mut shader_cameras);
        let resource_packs = resource_packs(world);
        let video = world
            .get_resource::<client_state::RuntimeSettings>()
            .map(|settings| &settings.user_settings_update().1.video);
        let scene = Scene {
            shader_pack: shader_pack.clone(),
            resource_packs: resource_packs.clone(),
            render_distance: video.map(|video| u32::from(video.render_distance_chunks)),
            horizon_lod_chunks: world
                .get_resource::<crate::far_terrain::FarTerrain>()
                .and_then(crate::far_terrain::FarTerrain::horizon_blocks)
                .map(|blocks| (blocks / world::SUB_CHUNK_SIDE as f32).round() as u32),
        };
        let mut chunks = ChunkMilestones::default();
        chunks.observe(loaded_columns(world));
        Self {
            setup: Setup {
                build: Build {
                    version: env!("CARGO_PKG_VERSION").to_owned(),
                    commit: diagnostics::session::COMMIT.to_owned(),
                    profile: diagnostics::session::BUILD_PROFILE.to_owned(),
                },
                os: launcher_host::hardware::os_version(),
                gpu: world
                    .get_resource::<crate::app::RendererSelection>()
                    .map(|selection| selection.chosen.name.clone()),
                fixed_clock: settings.fixed_clock,
                fps: settings.fps,
                codec: settings.codec,
            },
            size,
            server_type: server_type(world),
            scene,
            log: EventLog::new(&settings.path, settings.fps, settings.fixed_clock),
            shader_cameras,
            shader_pack,
            resource_packs,
            camera: camera_progress(world).map(|(_, started, elapsed)| (started, elapsed)),
            combat_session: combat_session(world),
            attack_sequence: last_attack(world).map_or(0, |attack| attack.sequence),
            combat_revision: combat_revision(world),
            credit: CombatCredit::default(),
            combat: Vec::new(),
            chunks,
            frame_times: FrameTimes::default(),
        }
    }

    pub(super) fn size(&self) -> [u32; 2] {
        self.size.to_array()
    }

    /// Counts one rendered frame, whether or not the video keeps it.
    pub(super) fn record_frame_time(&mut self, world: &World) {
        self.frame_times
            .record(world.resource::<Time<Real>>().delta());
    }

    /// Logs what changed since the last captured frame against video frame `frame_index`.
    pub(super) fn observe(&mut self, world: &World, frame_index: u64) {
        self.server_type = self.server_type.max(server_type(world));
        let mut events = Vec::new();
        self.observe_camera(world, &mut events);
        let packs = resource_packs(world);
        if packs != self.resource_packs {
            self.resource_packs = packs.clone();
            events.push(EventKind::PackChanged {
                resource_packs: packs,
            });
        }
        let shader_pack = drawn_shader_pack(world, &mut self.shader_cameras);
        if shader_pack != self.shader_pack {
            self.shader_pack = shader_pack.clone();
            events.push(EventKind::ShaderToggled { shader_pack });
        }
        events.append(&mut self.combat);
        events.extend(self.chunks.observe(loaded_columns(world)));
        events.extend(self.frame_times.sample());
        let tick = tick(world);
        for event in events {
            self.log.push(tick, frame_index, event);
        }
    }

    fn observe_camera(&mut self, world: &World, events: &mut Vec<EventKind>) {
        let Some((path, started, elapsed)) = camera_progress(world) else {
            self.camera = None;
            return;
        };
        let previous = self
            .camera
            .replace((started, elapsed))
            .filter(|(path_started, _)| *path_started == started)
            .map(|(_, elapsed)| elapsed);
        events.extend(
            path.keyframes_reached(previous, elapsed)
                .map(|(index, frame)| EventKind::CameraKeyframe {
                    index,
                    position: frame.position,
                    yaw: frame.yaw,
                    pitch: frame.pitch,
                }),
        );
    }

    /// Follows attacks and statuses, on every update: the client keeps only the latest attack.
    pub(super) fn watch_combat(&mut self, world: &World) {
        let session = combat_session(world);
        if session != self.combat_session {
            // Another session counts statuses from zero again and reuses actor ids.
            self.combat_session = session;
            self.combat_revision = 0;
            self.credit = CombatCredit::default();
        }
        let Some(stream) = world.resource::<ClientWorld>().stream() else {
            return;
        };
        let tick = tick(world);
        let seen = self.combat_revision;
        for status in stream
            .authority()
            .combat_evidence()
            .filter(|status| status.revision > seen)
        {
            self.combat_revision = status.revision;
            let target = ActorTarget::new(status.player);
            match status.kind {
                ActorCombatKind::Hurt if self.credit.hurt(status.runtime_id, tick) => {
                    self.combat.push(EventKind::CombatHit { target });
                }
                ActorCombatKind::Death if self.credit.died(status.runtime_id, tick) => {
                    self.combat.push(EventKind::Kill { target });
                }
                _ => {}
            }
        }
        // Last, since the server cannot have answered an attack sent during this update.
        if let Some(attack) = last_attack(world)
            && attack.sequence != self.attack_sequence
        {
            self.attack_sequence = attack.sequence;
            self.credit.attacked(attack.hit.runtime_id, attack.tick);
        }
    }

    /// Writes both sidecars beside `video`.
    pub(super) fn write(self, video: &Path, outcome: Outcome) -> Result<Written, String> {
        let paths = SidecarPaths::of(video);
        let encoder = outcome.encoder.ffmpeg_name(self.setup.codec);
        let manifest = Manifest::new(video, self.setup, self.server_type, self.scene, outcome);
        paths
            .write(&manifest, &self.log)
            .map_err(|error: io::Error| format!("write the recording's manifests: {error}"))?;
        Ok(Written {
            paths,
            encoder,
            verified_realtime: manifest.verified_realtime(),
        })
    }
}

fn tick(world: &World) -> u64 {
    world
        .get_resource::<client_interaction::movement::MovementTicker>()
        .map_or(0, |movement| movement.completed_tick())
}

fn camera_progress(world: &World) -> Option<(&developer_control::camera::CameraPath, f64, f32)> {
    world.get_resource::<ScriptedCamera>()?.progress()
}

fn last_attack(world: &World) -> Option<gameplay::melee::AdmittedActorAttack> {
    world
        .get_resource::<client_interaction::melee::MeleeRuntime>()?
        .admitted_attack()
}

fn combat_session(world: &World) -> Option<u64> {
    world.resource::<ClientWorld>().stream()?;
    let ui = world.get_resource::<client_shell::ui_resources::UiRuntimeResource>();
    Some(ui.map_or(0, |ui| ui.session_id()))
}

fn combat_revision(world: &World) -> u64 {
    world
        .resource::<ClientWorld>()
        .stream()
        .and_then(|stream| stream.authority().combat_evidence().last())
        .map_or(0, |status| status.revision)
}

fn loaded_columns(world: &World) -> usize {
    world
        .resource::<ClientWorld>()
        .stream()
        .map_or(0, |stream| stream.loaded_column_count())
}

/// Anything not proven to run on this machine is remote.
fn server_type(world: &World) -> ServerType {
    if world.resource::<ClientWorld>().stream().is_none() {
        return ServerType::None;
    }
    match world.get_resource::<SessionController>() {
        Some(session) if session.is_local_world() => ServerType::Local,
        Some(session) => session
            .remote_address()
            .map_or(ServerType::Remote, ServerType::of_address),
        None => ServerType::Remote,
    }
}

/// The shader pack drawing the world this frame, by its public name.
fn drawn_shader_pack(world: &World, cameras: &mut ShaderCameras) -> Option<String> {
    let ShaderPackStatus::Ready(path) = world.get_resource::<ShaderPackStatus>()? else {
        return None;
    };
    cameras.iter(world).next()?;
    path.file_name()
        .map(|name| public_name(&name.to_string_lossy()))
}

/// The session's server packs, then the global packs last applied.
fn resource_packs(world: &World) -> Vec<ResourcePack> {
    let server = world
        .get_resource::<crate::runtime::network::PackReload>()
        .and_then(|packs| packs.server_packs())
        .into_iter()
        .flat_map(|(server, _)| server.packs().iter())
        .map(|pack| ResourcePack::server(pack.pack_id(), pack.version()));
    let global = world
        .get_resource::<client_shell::menu::MenuRuntime>()
        .map(|menu| &menu.content.global_resources);
    let global = global.into_iter().flat_map(|packs| {
        packs.applied_selection.iter().flatten().map(|applied| {
            // Deselecting a pack moves it between the lists before anything is applied.
            let name = packs
                .active
                .iter()
                .chain(&packs.available)
                .find(|pack| pack.id == applied.id)
                .map(|pack| public_name(&pack.name));
            ResourcePack::global(applied.id, name)
        })
    });
    server.chain(global).collect()
}

/// `name` without its archive extension, which reads as a host name, or anything private.
fn public_name(name: &str) -> String {
    crash_report::redact::patterns(name.trim_end_matches(".zip"))
}

#[cfg(test)]
mod tests;
