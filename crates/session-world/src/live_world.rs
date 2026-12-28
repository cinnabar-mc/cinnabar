//! The live world, what its connection reported, and the error that ends them.

use std::sync::Arc;

use assets::{RuntimeAssets, RuntimeEntityAssets};
use bevy::prelude::Resource;
use chunk_pipeline::{
    CohortProgress, ViewCohortStatus, WorldStream, WorldStreamFatalError, WorldStreamPoll,
};
use client_presentation::{
    prepared_actor_artwork::PreparedActorArtwork, session_assets::SessionItems,
};
use protocol::BlobCacheStats;
use render_scene::ChunkBiomeTints;

use crate::{
    block_ray_cache::BlockRayCache, colliders::MovementColliderCache,
    digger_registry::PendingRegistry,
};

#[derive(Resource, Debug, Default)]
pub struct WorldStreamFramePoll {
    pub report: WorldStreamPoll,
    /// Committed-view readiness while startup or diagnostics watch it.
    pub cohort_progress: Option<CohortProgress>,
    /// The full committed-view witness, only while acceptance or metrics consume it.
    pub cohort: Option<ViewCohortStatus>,
}

/// A latched, bounded server-directed transfer target awaiting the launcher's
/// replacement handoff. `None` once consumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferNotice {
    pub host: String,
    pub port: u16,
    /// The core found both servers on this device, so following the transfer needs no trust check.
    pub loopback: bool,
}

#[derive(Resource)]
pub struct ClientWorld {
    // Process lifetime.
    pub runtime_assets: Arc<RuntimeAssets>,
    pub entity_assets: Option<Arc<RuntimeEntityAssets>>,
    /// Worker-computed terrain inputs; a change summarises resident columns for far terrain again.
    pub terrain_resource_identity: [u8; 32],
    /// What the current connection reported, which can exist before its world.
    pub connection: ConnectionFacts,
    /// The world the server sent; absent in the menu, while joining, and between frames while
    /// the world service holds it.
    pub session: Option<WorldSession>,
}

/// Facts that can be written without a world and still end with the connection.
#[derive(Default)]
pub struct ConnectionFacts {
    #[cfg(target_os = "ios")]
    pub resume: crate::resume::ResumeCheck,
    pub transfer_notice: Option<TransferNotice>,
    pub decode_errors: u64,
    pub blob_cache_enabled: bool,
    pub blob_cache: BlobCacheStats,
    /// Pack entities layered over `entity_assets`. A reload also publishes the player's own packs
    /// here in the menu, where the player preview wears them without a world.
    pub pack_entities: Option<Arc<assets::SessionEntityPack>>,
}

/// One server world and everything derived from it; dropping it is its teardown.
pub struct WorldSession {
    pub stream: WorldStream,
    pub movement_colliders: MovementColliderCache,
    pub block_rays: BlockRayCache,
    /// Worker-built pack pages, reused only while their base artwork and pack remain current.
    pub prepared_actor_artwork: Option<Arc<PreparedActorArtwork>>,
    /// The session's custom item facts and pack icons for held and worn items.
    pub session_items: Option<Arc<SessionItems>>,
    /// Item tag programs compiled with this session's block registries.
    pub mining_filters: Arc<pack_runtime::CustomMiningFilters>,
    /// Block tag programs compiled from the session item registry's digger components.
    pub digger_filters: Arc<pack_runtime::DiggerFilters>,
    /// One registry held at its ingress position until its digger queries are ready.
    pub pending_digger_registry: Option<PendingRegistry>,
    pub pending_surface_spawn: Option<[i32; 2]>,
    pub dimension_transfer: client_world::DimensionTransfer,
    /// Set from StartGame until the client reports itself loaded. Vanilla ticks the player
    /// without moving them until then.
    pub joining: bool,
    pub respawn: gameplay::respawn::RespawnLifecycle,
    pub requested_items: gameplay::transaction_reply::RequestedItems,
    /// StartGame's cache candidate, including worlds with an empty level ID.
    pub level_identity: Option<u64>,
}

/// Lets the between-frames service poll the stream while it holds the whole session.
impl AsMut<WorldStream> for WorldSession {
    fn as_mut(&mut self) -> &mut WorldStream {
        &mut self.stream
    }
}

#[cfg(any(test, feature = "test-support"))]
impl WorldSession {
    /// A session holding `stream` and no pack or StartGame facts.
    pub fn new(stream: WorldStream) -> Self {
        Self {
            stream,
            movement_colliders: Default::default(),
            block_rays: Default::default(),
            prepared_actor_artwork: None,
            session_items: None,
            mining_filters: Arc::default(),
            digger_filters: Arc::default(),
            pending_digger_registry: None,
            pending_surface_spawn: None,
            dimension_transfer: Default::default(),
            joining: false,
            respawn: Default::default(),
            requested_items: Default::default(),
            level_identity: None,
        }
    }
}

impl Default for ClientWorld {
    fn default() -> Self {
        Self::new(Arc::new(RuntimeAssets::diagnostic()))
    }
}

impl ClientWorld {
    pub fn new(runtime_assets: Arc<RuntimeAssets>) -> Self {
        Self {
            runtime_assets,
            entity_assets: None,
            terrain_resource_identity: [0; 32],
            connection: ConnectionFacts::default(),
            session: None,
        }
    }

    pub fn new_with_entity_assets(
        runtime_assets: Arc<RuntimeAssets>,
        entity_assets: Arc<RuntimeEntityAssets>,
    ) -> Self {
        Self {
            entity_assets: Some(entity_assets),
            ..Self::new(runtime_assets)
        }
    }

    /// Ends the connection and hands back its world for release off the frame.
    #[must_use = "a world is freed off the frame"]
    pub fn end_session(&mut self) -> Option<WorldSession> {
        // Exhaustive, so a new field does not compile until its lifetime is chosen here.
        let Self {
            runtime_assets: _,
            entity_assets: _,
            terrain_resource_identity: _,
            connection,
            session,
        } = self;
        *connection = ConnectionFacts::default();
        session.take()
    }

    pub fn stream(&self) -> Option<&WorldStream> {
        self.session.as_ref().map(|session| &session.stream)
    }

    pub fn stream_mut(&mut self) -> Option<&mut WorldStream> {
        self.session.as_mut().map(|session| &mut session.stream)
    }

    /// Whether the world is still changing dimension.
    pub fn dimension_transfer_active(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.dimension_transfer.active())
    }

    /// Whether a death or respawn withholds gameplay input.
    pub fn respawn_holds_input(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.respawn.input_held())
    }

    /// Unmapped block lookups on the assets the current session meshes with,
    /// which carry any server block overlay.
    pub fn missing_asset_count(&self) -> u64 {
        self.stream()
            .map_or(&self.runtime_assets, |stream| stream.runtime_assets())
            .missing_count()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl ClientWorld {
    /// A world playing `stream` over diagnostic assets.
    pub fn with_stream(stream: WorldStream) -> Self {
        Self {
            session: Some(WorldSession::new(stream)),
            ..Self::default()
        }
    }

    /// Replaces any session with a fresh one around `stream`.
    pub fn set_stream(&mut self, stream: WorldStream) {
        self.session = Some(WorldSession::new(stream));
    }

    pub fn session_mut(&mut self) -> &mut WorldSession {
        self.session.as_mut().expect("the test world has a session")
    }
}

pub fn synchronize_biome_tints(stream: &WorldStream, active: &mut ChunkBiomeTints) -> bool {
    let identity = stream.biome_tint_identity();
    if active.table_identity() == identity {
        return false;
    }
    let resolved = stream.resolved_biome_tints_snapshot();
    *active = ChunkBiomeTints::from_resolved_with_identity(&resolved, identity);
    true
}

pub fn world_stream_fatal_message(error: WorldStreamFatalError) -> String {
    format!("world stream fatal: {error}")
}

/// The error that ends the current session, kept apart from `ClientWorld` so systems that only
/// report a failure do not borrow the whole world mutably. Session teardown clears it; shutdown,
/// session recovery and gameplay gates read it.
#[derive(Resource, Debug, Default)]
pub struct FatalError(pub Option<String>);

pub fn record_fatal_error(fatal_error: &mut Option<String>, error: String) {
    if fatal_error.is_none() {
        *fatal_error = Some(error);
    }
}
