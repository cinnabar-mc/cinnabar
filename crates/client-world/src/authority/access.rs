use super::*;

/// Identifies the session tables that map wire block ids to store ids: the network id mode, air,
/// the custom block range and identities, and the sequential remap. That mapping and resolving a
/// store id to a block state also read the runtime assets, which consumers compare separately.
/// The shared tables it holds keep their addresses from being reused.
#[derive(Clone, Debug)]
pub struct BlockPaletteIdentity {
    mode: NetworkIdMode,
    air: u32,
    custom_ids: std::ops::Range<u32>,
    custom_identities: Arc<std::collections::HashMap<u32, u32>>,
    remap: Arc<assets::SequentialIdRemap>,
}

impl PartialEq for BlockPaletteIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.mode == other.mode
            && self.air == other.air
            && self.custom_ids == other.custom_ids
            && Arc::ptr_eq(&self.custom_identities, &other.custom_identities)
            && Arc::ptr_eq(&self.remap, &other.remap)
    }
}

impl WorldAuthority {
    /// The palette that resolves wire block ids now; see [`BlockPaletteIdentity`].
    pub fn block_palette_identity(&self) -> BlockPaletteIdentity {
        BlockPaletteIdentity {
            mode: self.blocks.network_id_mode,
            air: self.blocks.air_block_id,
            custom_ids: self.blocks.custom_block_ids.clone(),
            custom_identities: Arc::clone(&self.blocks.custom_block_identities),
            remap: Arc::clone(&self.blocks.id_remap),
        }
    }

    /// Reports whether this session has committed a nondefault camera event.
    pub const fn audio_nondefault_camera_observed(&self) -> bool {
        self.audio_nondefault_camera_observed
    }
    /// Reads the committed network id mode.
    pub const fn network_id_mode(&self) -> NetworkIdMode {
        self.blocks.network_id_mode
    }
    /// Returns the air identity selected once from this session's admitted registry.
    pub const fn air_block_id(&self) -> u32 {
        self.blocks.air_block_id
    }
    /// Encodes a store identity for a block interaction in the current session.
    pub fn block_network_id(&self, internal_id: u32) -> Option<u32> {
        let wire = match self.blocks.network_id_mode {
            NetworkIdMode::Sequential => self.blocks.id_remap.to_wire(internal_id),
            NetworkIdMode::Hashed => internal_id,
        };
        (self.blocks.network_id_mode == NetworkIdMode::Hashed || wire != u32::MAX).then_some(wire)
    }
    /// Reads the committed biome tint stream id.
    pub const fn biome_tint_stream_id(&self) -> u64 {
        self.biomes.biome_tint_stream_id
    }
    /// Reads the committed biome tint revision.
    pub const fn biome_tint_revision(&self) -> u64 {
        self.biomes.biome_tint_revision
    }
    /// Reads the committed current dimension.
    pub const fn current_dimension(&self) -> i32 {
        self.current_dimension
    }
    /// Reads the level's default spawn, which compasses point at.
    pub const fn world_spawn(&self) -> [i32; 3] {
        self.world_spawn
    }
    /// The fog identifiers the server last sent, lowest first. They draw above the biome fog
    /// for the rest of the session, until the server sends another stack.
    pub fn server_fog(&self) -> &std::sync::Arc<[std::sync::Arc<str>]> {
        &self.server.server_fog
    }
    /// What the connected server disables, across every dimension. It is empty until the server
    /// sends a snapshot.
    pub const fn server_policy(&self) -> &protocol::ServerPolicy {
        &self.server.server_policy
    }
    /// The bed the local player sleeps in and its sleep rotation in degrees, while the server
    /// says it sleeps. An unloaded bed reads 0 degrees, as the native rotation does.
    pub fn local_sleeping_bed(&self) -> Option<([i32; 3], f32)> {
        self.actor(self.local.local_player_runtime_id)?
            .sleeping_bed()
    }
    /// Borrows the local player's admitted actor state, including data the server sent
    /// before its presentation body exists.
    pub fn local_actor(&self) -> Option<&ActorSnapshot> {
        self.actors
            .actor_authority(self.local.local_player_runtime_id)
    }
    /// Reads the committed form dimension epoch.
    pub const fn form_dimension_epoch(&self) -> u64 {
        self.form_dimension_epoch
    }
    /// Reads the committed local player runtime id.
    pub const fn local_player_runtime_id(&self) -> u64 {
        self.local.local_player_runtime_id
    }
    /// Reads the committed local movement speed.
    pub const fn local_movement_speed(&self) -> Option<f64> {
        self.local.local_movement_speed
    }
    /// Reads the committed resolved server position.
    pub const fn resolved_server_position(&self) -> ResolvedServerPosition {
        self.resolved_server_position
    }
    /// Reads the committed actor session id.
    pub const fn actor_session_id(&self) -> u64 {
        self.actor_session_id
    }
    /// Borrows the session runtime assets.
    pub fn runtime_assets(&self) -> &Arc<RuntimeAssets> {
        &self.runtime_assets
    }
    /// Borrows the session biome definitions.
    pub fn biome_definitions(&self) -> &Arc<[BiomeDefinitionEvent]> {
        &self.biomes.biome_definitions
    }
    /// Borrows the session resolved biome tints.
    pub fn resolved_biome_tints(&self) -> &Arc<ResolvedBiomeTints> {
        &self.biomes.resolved_biome_tints
    }
    /// Resolves and retains a server position using this session's existing anchor.
    pub fn resolve_position(
        &mut self,
        sequence: u64,
        position: [f32; 3],
    ) -> ResolvedServerPosition {
        let resolved = resolve_server_position(
            position,
            self.resolved_server_position.position,
            self.resolved_server_position.surface_anchor,
        );
        self.resolved_server_position = resolved;
        self.retain_local_actor_position(sequence, resolved.position.map(Some));
        resolved
    }
    /// Accepts correction ticks in their original nondecreasing order.
    pub fn accept_movement_correction_tick(&mut self, tick: u64) -> bool {
        if self
            .local
            .latest_movement_correction_tick
            .is_some_and(|latest| tick < latest)
        {
            return false;
        }
        self.local.latest_movement_correction_tick = Some(tick);
        true
    }
    /// Replaces the session's resource view without changing its network identity.
    pub fn replace_runtime_assets(&mut self, assets: Arc<RuntimeAssets>) {
        self.runtime_assets = assets;
    }
    /// Retains server-defined sequential block identities for palette decoding.
    pub fn set_custom_block_ids(&mut self, ids: std::ops::Range<u32>) {
        self.blocks.custom_block_ids = ids;
        self.blocks.custom_block_identities = Arc::default();
        self.blocks.block_names.clear_custom();
    }
    /// Retains the single wire-to-internal sequential palette mapping.
    #[expect(
        clippy::print_stderr,
        reason = "SESSION_BLOCK_PALETTE is a stderr marker line read during live session runs"
    )]
    pub fn set_sequential_id_remap(&mut self, remap: assets::SequentialIdRemap) {
        eprintln!(
            "SESSION_BLOCK_PALETTE session={} mode={:?} air={:#010x} wire_air={:#010x} visual_count={} block_registry_sha256={} custom_internal_ids={:?} sequential_id_remapped={}",
            self.actor_session_id,
            self.blocks.network_id_mode,
            self.blocks.air_block_id,
            if self.blocks.network_id_mode == NetworkIdMode::Sequential {
                remap.to_wire(self.blocks.air_block_id)
            } else {
                self.blocks.air_block_id
            },
            self.runtime_assets.visual_count(),
            crate::ingestion::block_registry_sha256(&self.runtime_assets),
            self.blocks.custom_block_ids,
            !remap.is_identity(),
        );
        self.blocks.id_remap = Arc::new(remap);
        self.actors
            .set_air_block_network_id(self.block_network_id(self.blocks.air_block_id));
    }
    /// Captures the session registry view used by one admitted decode job.
    pub fn decode_ids(&self, dimension: i32) -> crate::ingestion::DecodeIds {
        crate::ingestion::DecodeIds {
            assets: Arc::clone(&self.runtime_assets),
            custom_blocks: self.blocks.custom_block_ids.clone(),
            custom_identities: Arc::clone(&self.blocks.custom_block_identities),
            remap: Arc::clone(&self.blocks.id_remap),
            diagnostics: Arc::clone(&self.decode_diagnostics),
            session_id: self.actor_session_id,
            mode: self.blocks.network_id_mode,
            air: self.blocks.air_block_id,
            biome_tints: Arc::clone(&self.biomes.resolved_biome_tints),
            default_biome: crate::ingestion::default_biome_id(dimension),
        }
    }
    /// Counts retained audio events for bounded-work diagnostics.
    pub fn committed_audio_count(&self) -> usize {
        self.committed.committed_audio.len()
    }
    /// Counts retained camera events for bounded-work diagnostics.
    pub fn committed_camera_count(&self) -> usize {
        self.committed.committed_camera.len()
    }
}
