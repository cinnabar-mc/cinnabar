//! Runtime-ID collision registries for both Bedrock palette identity modes.
//!
//! Compiled shape and material facts are indexed without deriving state geometry.

use std::path::{Path, PathBuf};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

use assets::block_shapes::COLLISION_COORDINATE_SCALE;
use assets::{RegistryRecord, facts::block::RESERVED_BLOCK_NAME};
use sim::{
    Aabb, CollisionIdSpace, CollisionRegistry, CollisionRegistryIdentity, RegistryError, Vec3,
};
use thiserror::Error;

mod mining;
mod multipart;
mod placement;
mod selection;
mod session_palette;
mod sleeping;
mod tables;
mod tags;
use tables::{InteractionBlocks, Rows, StateIds, States};

/// Custom blocks use a solid material whatever their collision box.
const CUSTOM_BLOCK_FLOW: sim::FlowBlockFacts = sim::FlowBlockFacts {
    blocks_motion: true,
    is_solid: true,
    blocked_faces: 0,
    allowed_faces: 0x3f,
    stairs: false,
    liquid_depth: None,
};

/// Interaction facts shared by both runtime identity spaces.
#[derive(Debug, Clone)]
struct InteractionBlock {
    /// Shared custom definition and palette index; native records use compiled metadata.
    custom_state: Option<(Arc<protocol::CustomBlock>, u32)>,
    identifier: Arc<str>,
    facts: assets::facts::BlockFact,
    full_cube: bool,
    build_intention: bool,
    shape_flags: assets::block_shapes::ShapeFlags,
    tags: Arc<[Arc<str>]>,
    states: Option<protocol::DiggerStates>,
    connections: Option<ConnectionFacts>,
    /// Offset to the other block of a two-block structure such as a door or bed.
    second_part: Option<[i32; 3]>,
    /// Sleep heading compiled from the admitted direction state, when present.
    bed_rotation: Option<f32>,
}

/// Registry facts that pane, fence and gate connection predicates read from a neighbour.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ConnectionFacts {
    pub(crate) family: assets::ModelFamily,
    pub(crate) role: assets::ContributorRole,
    pub(crate) occludes_full_face: bool,
    /// Panes and fences link to it on every side; see [`assets::facts::connection`].
    pub(crate) links_as_unit_cube: bool,
    /// The gate axis selector, when the state has one.
    pub(crate) orientation: Option<u32>,
}

/// Runtime-ID collision registries for both Bedrock palette identity modes.
///
/// Independent indices let a hash equal an unrelated sequential ID.
#[derive(Debug, Clone)]
pub struct PhysicsCollisionRegistries {
    sequential: CollisionRegistry,
    hashed: CollisionRegistry,
    available_record_count: usize,
    sequential_count: usize,
    hashed_count: usize,
    preg_sha256: [u8; 32],
    breg_sha256: [u8; 32],
    interaction_blocks: Arc<InteractionBlocks>,
    hashed_interaction_blocks: Arc<InteractionBlocks>,
    /// Named vanilla blocks as `(sort key, name, first sequential id)`, in id order.
    vanilla_runs: Arc<[(u64, Arc<str>, u32)]>,
    /// False when the carrier's ids are not in vanilla sort order, so customs cannot interleave.
    interleave_supported: bool,
    canonical_states: Arc<Rows<Arc<str>>>,
    hashed_canonical_states: Arc<Rows<Arc<str>>>,
    state_ids: Arc<StateIds>,
    named_block_identities: Arc<BTreeMap<Arc<str>, u32>>,
    max_vanilla_sort_key: u64,
    /// Hashes this session added to `hashed`, dropped when the next session begins.
    session_hashes: Arc<Vec<u32>>,
    /// First palette state of each materialized session block, by id mode.
    session_defaults: Arc<BTreeMap<Arc<str>, u32>>,
    hashed_session_defaults: Arc<BTreeMap<Arc<str>, u32>>,
}

#[derive(Debug, Error)]
pub enum PhysicsCollisionRegistryError {
    #[error(transparent)]
    Asset(#[from] assets::AssetError),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// A byte-valid physics registry whose stamped header protocol disagrees
    /// with the active content authority. Distinct from every generic decode
    /// failure so a partially flipped carrier set is attributable at a
    /// glance: the message names both protocols and both artifact paths.
    #[error(
        "cross-carrier registry protocol mismatch: physics registry {physics_registry_path} stamps wire protocol {actual_protocol} but this startup binds active content protocol {expected_protocol} alongside world carrier {world_carrier_path}; rebuild the flipped side so both carriers carry the same registry protocol"
    )]
    ProtocolMismatch {
        expected_protocol: u32,
        actual_protocol: u32,
        physics_registry_path: PathBuf,
        world_carrier_path: PathBuf,
    },
}

impl PhysicsCollisionRegistries {
    /// Whether both registries were derived from the same admitted immutable carrier.
    pub fn shares_carrier_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.vanilla_runs, &other.vanilla_runs)
    }

    /// Binds the pinned BREG and a sha-verified installed PREG under one
    /// explicit content-registry protocol.
    ///
    /// This is the production startup seam for the cross-carrier coherence
    /// gate: before any decode it compares the PREG's stamped header protocol
    /// against `expected_protocol` and fails closed with
    /// [`PhysicsCollisionRegistryError::ProtocolMismatch`], naming both
    /// protocols and both artifact paths (the installed physics registry and
    /// the loaded world carrier). Without this comparison, a future partial
    /// flip (world 2259 + physics 1001 or reverse) would recreate the live
    /// block-identity aliasing mechanism with zero decode errors. Malformed
    /// headers fall through to the full decoder so structural errors keep
    /// their precise existing messages.
    pub fn bind_coherent_assets(
        breg_bytes: &[u8],
        preg_bytes: &[u8],
        preg_path: &Path,
        world_carrier_path: &Path,
        expected_protocol: u32,
    ) -> Result<Self, PhysicsCollisionRegistryError> {
        match assets::physics_registry_header_protocol(preg_bytes) {
            Ok(actual_protocol) if actual_protocol != expected_protocol => {
                return Err(PhysicsCollisionRegistryError::ProtocolMismatch {
                    expected_protocol,
                    actual_protocol,
                    physics_registry_path: preg_path.to_path_buf(),
                    world_carrier_path: world_carrier_path.to_path_buf(),
                });
            }
            _ => {}
        }
        let mut states = States::default();
        let (records, physics, facts) = assets::PhysicsRegistry::read_with_facts(
            preg_bytes,
            breg_bytes,
            expected_protocol,
            |record, fields| states.push(record, fields),
        )?;
        Self::build_projected(
            &records,
            &physics,
            &[
                assets::NetworkIdMode::Sequential,
                assets::NetworkIdMode::Hashed,
            ],
            facts,
            states,
        )
    }

    pub fn from_assets(
        breg_bytes: &[u8],
        records: &[RegistryRecord],
        preg_bytes: &[u8],
        expected_protocol: u32,
    ) -> Result<Self, PhysicsCollisionRegistryError> {
        let physics = assets::read_physics_registry_for_protocol(
            preg_bytes,
            breg_bytes,
            records,
            expected_protocol,
        )?;
        Self::from_decoded(records, &physics)
    }

    /// Like [`Self::from_assets`] for one id mode. The other holds no blocks and admits no session.
    pub fn from_assets_for_mode(
        breg_bytes: &[u8],
        records: &[RegistryRecord],
        preg_bytes: &[u8],
        expected_protocol: u32,
        mode: assets::NetworkIdMode,
    ) -> Result<Self, PhysicsCollisionRegistryError> {
        let physics = assets::read_physics_registry_for_protocol(
            preg_bytes,
            breg_bytes,
            records,
            expected_protocol,
        )?;
        Self::build(records, &physics, &[mode])
    }

    /// Builds collision views from the exact block records used to validate `physics`.
    pub fn from_decoded(
        records: &[RegistryRecord],
        physics: &assets::PhysicsRegistry,
    ) -> Result<Self, PhysicsCollisionRegistryError> {
        Self::build(
            records,
            physics,
            &[
                assets::NetworkIdMode::Sequential,
                assets::NetworkIdMode::Hashed,
            ],
        )
    }

    /// Builds the views of the given id modes and leaves any other empty.
    fn build(
        records: &[RegistryRecord],
        physics: &assets::PhysicsRegistry,
        modes: &[assets::NetworkIdMode],
    ) -> Result<Self, PhysicsCollisionRegistryError> {
        let mut states = States::default();
        let facts = assets::facts::BlockFacts::project(records, |record, fields| {
            states.push(record, fields)
        })?;
        Self::build_projected(records, physics, modes, facts, states)
    }

    /// Registers each physics and interaction row once under its dense ID.
    fn build_projected(
        records: &[RegistryRecord],
        physics: &assets::PhysicsRegistry,
        modes: &[assets::NetworkIdMode],
        block_facts: assets::facts::BlockFacts,
        states: States,
    ) -> Result<Self, PhysicsCollisionRegistryError> {
        // The registry retains the protocol and digest already validated by its decoder.
        let sequential_identity = CollisionRegistryIdentity {
            protocol: physics.protocol(),
            id_space: CollisionIdSpace::Sequential,
            preg_sha256: physics.sha256(),
        };
        let hashed_identity = CollisionRegistryIdentity {
            id_space: CollisionIdSpace::Hashed,
            ..sequential_identity
        };
        let mut sequential = CollisionRegistry::with_identity(sequential_identity);
        if records.len() != physics.len() {
            return Err(assets::AssetError::InvalidPhysicsRegistry {
                detail: "block and physics record counts differ".into(),
            }
            .into());
        }
        let mut bindings = Vec::with_capacity(records.len());
        let mut canonical = Vec::with_capacity(records.len());
        let mut state_ids = StateIds::new();
        let mut named_block_identities = BTreeMap::new();
        let mut max_vanilla_sort_key = 0;
        let mut vanilla_runs: Vec<(u64, Arc<str>, u32)> = Vec::new();
        for (record, state) in records.iter().zip(states.rows) {
            let fact = physics
                .by_sequential_id(record.sequential_id)
                .ok_or_else(|| assets::AssetError::InvalidPhysicsRegistry {
                    detail: "physics registry does not cover the block records; run make assets"
                        .into(),
                })?;
            let shapes =
                fact.shapes
                    .as_ref()
                    .ok_or_else(|| assets::AssetError::InvalidPhysicsRegistry {
                        detail: "missing compiled block shapes; run make assets".into(),
                    })?;
            let full_cube = shapes
                .flags
                .contains(assets::block_shapes::ShapeFlags::FULL_CUBE);
            if fact.network_hash != record.network_hash {
                return Err(assets::AssetError::InvalidPhysicsRegistry {
                    detail: "block and physics identities differ".into(),
                }
                .into());
            }
            let binding = InteractionBlock {
                custom_state: None,
                identifier: Arc::from(record.name.as_ref()),
                facts: block_facts.get(record.sequential_id),
                full_cube,
                build_intention: shapes
                    .flags
                    .contains(assets::block_shapes::ShapeFlags::BUILD_INTENTION),
                shape_flags: shapes.flags,
                tags: shapes
                    .tags
                    .iter()
                    .map(|tag| Arc::from(tag.as_ref()))
                    .collect(),
                states: state.values,
                connections: Some(ConnectionFacts {
                    family: record.model_family,
                    role: record.contributor_role,
                    occludes_full_face: record
                        .flags
                        .contains(assets::BlockFlags::OCCLUDES_FULL_FACE),
                    links_as_unit_cube: assets::facts::connection::links_as_unit_cube(record),
                    orientation: record.model_state.get(assets::ModelStateField::Orientation),
                }),
                bed_rotation: state.bed_rotation,
                second_part: state.second_part,
            };
            if let Some(identity) = binding.facts.identity {
                named_block_identities
                    .entry(Arc::clone(&binding.identifier))
                    .or_insert(identity);
                state_ids
                    .entry(identity)
                    .or_default()
                    .insert(state.key, (record.sequential_id, record.network_hash));
            }
            bindings.push(binding);
            canonical.push(state.canonical);
            {
                let registry = &mut sequential;
                let id = record.sequential_id;
                registry.register_primitives(
                    id,
                    fact.boxes.iter().copied().map(collision_box_to_aabb),
                    f64::from(fact.friction_q1e8) * COLLISION_COORDINATE_SCALE,
                    f64::from(fact.horizontal_speed_q1e8) * COLLISION_COORDINATE_SCALE,
                    f64::from(fact.vertical_speed_q1e8) * COLLISION_COORDINATE_SCALE,
                    f64::from(fact.fluid_height_q1e8) * COLLISION_COORDINATE_SCALE,
                    fact.flags.bits(),
                    fact.surface_response as u8,
                )?;
                registry.set_compiled_selection(id, shapes);
                if record
                    .traits
                    .contains(assets::registry::BlockTraits::ONE_WAY_COLLIDABLE)
                {
                    registry.set_one_way(id);
                }
                if record
                    .traits
                    .contains(assets::registry::BlockTraits::FARMLAND)
                    || record.name.as_ref() == assets::facts::block::MUD_IDENTIFIER
                {
                    registry.set_raises_occupant(id);
                }
                if record
                    .traits
                    .contains(assets::registry::BlockTraits::SHULKER_BOX)
                {
                    registry.set_shulker_box(id);
                }
                if record.name.as_ref() == assets::facts::block::BORDER_IDENTIFIER {
                    registry.set_full_height(id);
                }
                if record.name.as_ref() == assets::END_GATEWAY_IDENTIFIER {
                    registry.set_end_gateway(id);
                }
                if let Some(flow) = shapes.flow {
                    registry.set_flow_facts(
                        id,
                        sim::FlowBlockFacts {
                            blocks_motion: flow.blocks_motion,
                            is_solid: flow.is_solid,
                            blocked_faces: flow.blocked_faces,
                            allowed_faces: flow.allowed_faces,
                            stairs: flow.stairs,
                            liquid_depth: flow.liquid_depth,
                        },
                    );
                }
                if let Some(door) = shapes.door {
                    registry.set_door_state(
                        id,
                        sim::DoorState {
                            family: door.family,
                            facing: [
                                sim::DoorFacing::South,
                                sim::DoorFacing::West,
                                sim::DoorFacing::North,
                                sim::DoorFacing::East,
                            ][usize::from(door.facing)],
                            upper: door.upper,
                            open: door.open,
                            hinge_right: door.hinge_right,
                        },
                    );
                }
                if shapes
                    .flags
                    .contains(assets::block_shapes::ShapeFlags::BAMBOO_OFFSET)
                {
                    registry.set_bamboo_column_offset(id);
                }
                if shapes
                    .flags
                    .contains(assets::block_shapes::ShapeFlags::DRIPSTONE_OFFSET)
                {
                    registry.set_dripstone_column_offset(id);
                }
                if shapes
                    .flags
                    .contains(assets::block_shapes::ShapeFlags::GRASS_OFFSET)
                {
                    registry.set_random_offset(id, block_transform::random_offset::SHORT_GRASS);
                }
                if shapes.flags.contains(assets::block_shapes::ShapeFlags::AIR) {
                    registry.set_air_runtime_id(id);
                }
                if record.name.as_ref() == assets::facts::block::UNLOADED_SECTION_IDENTIFIER {
                    registry.set_unloaded_section_runtime_id(id);
                }
            }
            if record.name.as_ref() != RESERVED_BLOCK_NAME {
                let key = protocol::block_name_sort_key(&record.name);
                max_vanilla_sort_key = max_vanilla_sort_key.max(key);
                if vanilla_runs
                    .last()
                    .is_none_or(|run| run.1.as_ref() != record.name.as_ref())
                {
                    vanilla_runs.push((key, Arc::from(record.name.as_ref()), record.sequential_id));
                }
            }
        }
        let build_sequential = modes.contains(&assets::NetworkIdMode::Sequential);
        let hashes = modes
            .contains(&assets::NetworkIdMode::Hashed)
            .then(|| physics.network_hashes());
        let hashed = if hashes.is_some() {
            sequential.hashed_view(physics).ok_or_else(|| {
                assets::AssetError::InvalidPhysicsRegistry {
                    detail: "incomplete sequential physics carrier".into(),
                }
            })?
        } else {
            CollisionRegistry::with_identity(hashed_identity)
        };
        if !build_sequential {
            sequential = CollisionRegistry::with_identity(sequential_identity);
        }
        let (interaction_blocks, hashed_interaction_blocks) =
            Rows::views(bindings, build_sequential, hashes);
        let (canonical_states, hashed_canonical_states) =
            Rows::views(canonical, build_sequential, hashes);
        let available_record_count = physics.len();
        let preg_sha256 = physics.sha256();
        let breg_sha256 = physics.breg_sha256();
        let count = |mode| {
            if modes.contains(&mode) {
                available_record_count
            } else {
                0
            }
        };
        Ok(Self {
            sequential,
            hashed,
            available_record_count,
            sequential_count: count(assets::NetworkIdMode::Sequential),
            hashed_count: count(assets::NetworkIdMode::Hashed),
            preg_sha256,
            breg_sha256,
            interaction_blocks,
            hashed_interaction_blocks,
            interleave_supported: vanilla_runs
                .windows(2)
                .all(|pair| (pair[0].0, &pair[0].1) < (pair[1].0, &pair[1].1)),
            vanilla_runs: vanilla_runs.into(),
            canonical_states,
            hashed_canonical_states,
            state_ids: Arc::new(state_ids),
            named_block_identities: Arc::new(named_block_identities),
            max_vanilla_sort_key,
            session_hashes: Arc::default(),
            session_defaults: Arc::default(),
            hashed_session_defaults: Arc::default(),
        })
    }

    /// Registers this session's StartGame custom blocks at the sequential ids
    /// after the vanilla palette and returns that id range plus the wire remap
    /// for customs whose names sort among vanilla. Returns `None` when a custom
    /// name equals a vanilla name, the carrier order cannot be interleaved or
    /// sequential ids were not built.
    pub fn begin_session_custom_blocks(
        &mut self,
        custom: &protocol::CustomBlocks,
    ) -> Option<(Range<u32>, assets::SequentialIdRemap)> {
        if !self.has_mode(assets::NetworkIdMode::Sequential) {
            return None;
        }
        let first = u32::try_from(self.sequential_count).ok()?;
        self.sequential.remove_runtime_ids_from(first);
        if !self.interaction_blocks.custom.is_empty() {
            Arc::make_mut(&mut self.interaction_blocks).custom.clear();
        }
        Arc::make_mut(&mut self.session_defaults).clear();
        let vanilla_remap = self.admit_server_definitions(custom);
        if custom.blocks.is_empty() {
            return Some((first..first, vanilla_remap));
        }
        let mut next = first;
        let mut runs = Vec::new();
        for block in custom.blocks.iter() {
            let key = (block.sort_key(), block.name.as_ref());
            let after = self
                .vanilla_runs
                .partition_point(|run| (run.0, run.1.as_ref()) <= key);
            let same_name = after
                .checked_sub(1)
                .is_some_and(|index| self.vanilla_runs[index].1.as_ref() == key.1);
            if same_name || (!self.interleave_supported && key.0 <= self.max_vanilla_sort_key) {
                return None;
            }
            let vanilla_before = self.vanilla_runs.get(after).map_or(first, |run| run.2);
            let vanilla_before = vanilla_remap.wire_boundary(vanilla_before);
            let earlier_customs = next - first;
            runs.push((
                vanilla_before.checked_add(earlier_customs)?,
                block.state_count,
                next,
            ));
            if block.visual.materialization_disabled {
                next = next.checked_add(block.state_count)?;
                continue;
            }
            Arc::make_mut(&mut self.session_defaults).insert(Arc::clone(&block.name), next);
            let definition = Arc::new(block.clone());
            let state_values = block.hashed_states();
            for state in 0..block.state_count {
                let effective = block.physics_for_state(state);
                Arc::make_mut(&mut self.interaction_blocks).custom.insert(
                    next,
                    InteractionBlock {
                        custom_state: Some((Arc::clone(&definition), state)),
                        identifier: Arc::clone(&block.name),
                        facts: custom_block_facts(block),
                        full_cube: custom_block_is_full_cube(&effective),
                        build_intention: custom_build_intention(&effective),
                        shape_flags: assets::block_shapes::ShapeFlags::empty(),
                        tags: Arc::clone(&block.tags),
                        states: mining::custom_states(block, state_values.get(state as usize)),
                        connections: None,
                        second_part: None,
                        bed_rotation: None,
                    },
                );
                register_custom_physics(&mut self.sequential, next, &effective).ok()?;
                apply_selection(
                    &mut self.sequential,
                    next,
                    effective.selection,
                    effective.transformation,
                );
                if let Some(offset) = effective.random_offset {
                    self.sequential.set_random_offset(next, offset);
                }
                next = next.checked_add(1)?;
            }
        }
        Some((first..next, vanilla_remap.with_insertions(runs)))
    }

    /// Registers this session's custom block states under their network hashes
    /// and returns how many were added; a hash vanilla or an earlier state owns
    /// is skipped.
    pub fn begin_session_hashed_custom_blocks(&mut self, custom: &protocol::CustomBlocks) -> usize {
        for hash in Arc::make_mut(&mut self.session_hashes).drain(..) {
            self.hashed.remove_runtime_id(hash);
            Arc::make_mut(&mut self.hashed_interaction_blocks)
                .custom
                .remove(&hash);
        }
        Arc::make_mut(&mut self.hashed_session_defaults).clear();
        for block in custom.blocks.iter() {
            let definition = Arc::new(block.clone());
            for (index, state) in block.hashed_states().into_iter().enumerate() {
                if self.hashed.contains_runtime_id(state.hash) {
                    continue;
                }
                let effective = block.physics_for_state(index as u32);
                if register_custom_physics(&mut self.hashed, state.hash, &effective).is_ok() {
                    Arc::make_mut(&mut self.hashed_interaction_blocks)
                        .custom
                        .insert(
                            state.hash,
                            InteractionBlock {
                                custom_state: Some((Arc::clone(&definition), index as u32)),
                                identifier: Arc::clone(&block.name),
                                facts: custom_block_facts(block),
                                full_cube: custom_block_is_full_cube(&effective),
                                build_intention: custom_build_intention(&effective),
                                shape_flags: assets::block_shapes::ShapeFlags::empty(),
                                tags: Arc::clone(&block.tags),
                                states: mining::custom_states(block, Some(&state)),
                                connections: None,
                                second_part: None,
                                bed_rotation: None,
                            },
                        );
                    apply_selection(
                        &mut self.hashed,
                        state.hash,
                        effective.selection,
                        effective.transformation,
                    );
                    if let Some(offset) = effective.random_offset {
                        self.hashed.set_random_offset(state.hash, offset);
                    }
                    Arc::make_mut(&mut self.session_hashes).push(state.hash);
                    if index == 0 {
                        Arc::make_mut(&mut self.hashed_session_defaults)
                            .insert(Arc::clone(&block.name), state.hash);
                    }
                }
            }
        }
        self.session_hashes.len()
    }

    /// Copies the shared facts for one admitted session runtime identity.
    pub fn block_facts(
        &self,
        mode: assets::NetworkIdMode,
        runtime_id: u32,
    ) -> assets::facts::BlockFact {
        let map = match mode {
            assets::NetworkIdMode::Sequential => &self.interaction_blocks,
            assets::NetworkIdMode::Hashed => &self.hashed_interaction_blocks,
        };
        map.get(&runtime_id)
            .map_or_else(Default::default, |block| block.facts)
    }

    pub fn block_identifier(&self, mode: assets::NetworkIdMode, runtime_id: u32) -> Option<&str> {
        let map = match mode {
            assets::NetworkIdMode::Sequential => &self.interaction_blocks,
            assets::NetworkIdMode::Hashed => &self.hashed_interaction_blocks,
        };
        map.get(&runtime_id).map(|block| block.identifier.as_ref())
    }

    /// Returns a custom block's `minecraft:sound` material for one admitted state.
    pub fn block_sound_material(
        &self,
        mode: assets::NetworkIdMode,
        runtime_id: u32,
    ) -> Option<&str> {
        let map = match mode {
            assets::NetworkIdMode::Sequential => &self.interaction_blocks,
            assets::NetworkIdMode::Hashed => &self.hashed_interaction_blocks,
        };
        map.get(&runtime_id)
            .and_then(|block| block.custom_state.as_ref())
            .and_then(|(definition, _state)| definition.sound.as_deref())
    }

    /// The offset from `runtime_id`'s block to the other block of its two-block structure
    /// (door halves, double plants, pitcher crops, bed ends), if it is part of one.
    pub fn second_part_offset(
        &self,
        mode: assets::NetworkIdMode,
        runtime_id: u32,
    ) -> Option<[i32; 3]> {
        let map = match mode {
            assets::NetworkIdMode::Sequential => &self.interaction_blocks,
            assets::NetworkIdMode::Hashed => &self.hashed_interaction_blocks,
        };
        map.get(&runtime_id)?.second_part
    }

    /// Resolves state values by compiled identity or a named external descriptor.
    pub fn block_state_runtime_id(
        &self,
        mode: assets::NetworkIdMode,
        identity: assets::facts::BlockStateIdentity<'_>,
        states: &serde_json::Map<String, serde_json::Value>,
    ) -> Option<u32> {
        let identity = match identity {
            assets::facts::BlockStateIdentity::Compiled(identity) => identity,
            assets::facts::BlockStateIdentity::Named(name) => {
                *self.named_block_identities.get(name)?
            }
        };
        let key = serde_json::to_string(states).ok()?;
        let &(sequential, hashed) = self.state_ids.get(&identity)?.get(key.as_str())?;
        Some(match mode {
            assets::NetworkIdMode::Sequential => sequential,
            assets::NetworkIdMode::Hashed => hashed,
        })
    }

    /// The default state of the vanilla or session block named `name`. A block's default
    /// is its first palette permutation.
    pub fn block_default_runtime_id(&self, mode: assets::NetworkIdMode, name: &str) -> Option<u32> {
        let session = match mode {
            assets::NetworkIdMode::Sequential => &self.session_defaults,
            assets::NetworkIdMode::Hashed => &self.hashed_session_defaults,
        };
        if let Some(&id) = session.get(name) {
            return Some(id);
        }
        let identity = self.named_block_identities.get(name)?;
        let &(sequential, hashed) = self
            .state_ids
            .get(identity)?
            .values()
            .min_by_key(|(sequential, _)| *sequential)?;
        Some(match mode {
            assets::NetworkIdMode::Sequential => sequential,
            assets::NetworkIdMode::Hashed => hashed,
        })
    }

    /// Whether `runtime_id` is a cube-model block with one full collision box.
    pub fn block_is_full_cube(&self, mode: assets::NetworkIdMode, runtime_id: u32) -> bool {
        let map = match mode {
            assets::NetworkIdMode::Sequential => &self.interaction_blocks,
            assets::NetworkIdMode::Hashed => &self.hashed_interaction_blocks,
        };
        map.get(&runtime_id).is_some_and(|block| block.full_cube)
    }

    /// Borrows the registry facts used by the renderer's neighbor connection predicates.
    pub(crate) fn block_connection_facts(
        &self,
        mode: assets::NetworkIdMode,
        runtime_id: u32,
    ) -> Option<ConnectionFacts> {
        let map = match mode {
            assets::NetworkIdMode::Sequential => &self.interaction_blocks,
            assets::NetworkIdMode::Hashed => &self.hashed_interaction_blocks,
        };
        map.get(&runtime_id)?.connections
    }

    /// The registry's canonical state JSON for `runtime_id`, when it is a registered state.
    pub fn block_canonical_state(
        &self,
        mode: assets::NetworkIdMode,
        runtime_id: u32,
    ) -> Option<&str> {
        let map = match mode {
            assets::NetworkIdMode::Sequential => &self.canonical_states,
            assets::NetworkIdMode::Hashed => &self.hashed_canonical_states,
        };
        map.get(&runtime_id).map(AsRef::as_ref)
    }

    #[must_use]
    pub const fn registry(&self, mode: assets::NetworkIdMode) -> &CollisionRegistry {
        match mode {
            assets::NetworkIdMode::Sequential => &self.sequential,
            assets::NetworkIdMode::Hashed => &self.hashed,
        }
    }

    #[must_use]
    pub const fn registered_count(&self, mode: assets::NetworkIdMode) -> usize {
        match mode {
            assets::NetworkIdMode::Sequential => self.sequential_count,
            assets::NetworkIdMode::Hashed => self.hashed_count,
        }
    }

    /// Whether `mode` was built, so its lookups can find blocks.
    #[must_use]
    pub const fn has_mode(&self, mode: assets::NetworkIdMode) -> bool {
        self.registered_count(mode) == self.available_record_count
    }

    #[must_use]
    pub const fn available_record_count(&self) -> usize {
        self.available_record_count
    }

    /// Whether a session can use these tables in the id modes they were built for.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.available_record_count != 0
            && (self.has_mode(assets::NetworkIdMode::Sequential)
                || self.has_mode(assets::NetworkIdMode::Hashed))
            && self.preg_sha256 != [0; 32]
            && self.breg_sha256 != [0; 32]
    }

    #[must_use]
    pub const fn preg_sha256(&self) -> [u8; 32] {
        self.preg_sha256
    }

    #[must_use]
    pub const fn breg_sha256(&self) -> [u8; 32] {
        self.breg_sha256
    }
}

/// Surface friction of a custom state: one minus its `minecraft:friction` value, else the
/// default block friction. Speed factors and fluid facts stay neutral.
fn custom_block_friction(block: &protocol::CustomBlockPhysics) -> f64 {
    block
        .friction
        .map_or(sim::DEFAULT_SURFACE_FRICTION, |value| {
            f64::from(1.0 - value)
        })
}

/// Register the same movement facts for hashed and sequential runtime IDs.
fn register_custom_physics(
    registry: &mut sim::CollisionRegistry,
    id: u32,
    block: &protocol::CustomBlockPhysics,
) -> Result<(), sim::RegistryError> {
    let flags = block
        .climbable
        .filter(|c| c.can_climb)
        .map(|c| sim::BlockPhysicsFlags::climbable(c.can_hold_position_while_sneaking))
        .unwrap_or_default();
    registry.register_physics(
        id,
        custom_block_boxes(block),
        custom_block_friction(block),
        1.0,
        1.0,
        0.0,
        flags,
        sim::SurfaceResponse::None,
    )?;
    registry.set_custom_flow(
        id,
        CUSTOM_BLOCK_FLOW,
        block.liquid_masks.unwrap_or_default(),
    );
    Ok(())
}

/// Yields every authored primitive, or the full-cube default, when collision is enabled.
fn custom_block_boxes(block: &protocol::CustomBlockPhysics) -> impl Iterator<Item = Aabb> + '_ {
    let defaults = block
        .collision_boxes
        .is_none()
        .then(|| box_to_aabb(protocol::CustomBox::FULL));
    let boxes = block
        .collision_boxes
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|shape| transformed_box(*shape, block.transformation));
    defaults
        .into_iter()
        .chain(boxes.map(box_to_aabb))
        .filter(move |shape| {
            block.collides
                && shape.min.x < shape.max.x
                && shape.min.y < shape.max.y
                && shape.min.z < shape.max.z
        })
}

/// A server block's facts: a declared player-interact handler makes a use interact with it, as
/// vanilla's container blocks do, instead of placing the held block against it, and makes the
/// block interactive, so it takes use presses from the held item.
fn custom_block_facts(block: &protocol::CustomBlock) -> assets::facts::BlockFact {
    let mut facts = assets::facts::BlockFact::custom(&block.name);
    if block.player_interact {
        facts.traits |= assets::registry::BlockTraits::USES_LOCALLY
            | assets::registry::BlockTraits::INTERACTIVE;
    }
    facts
}

/// Whether held placement continues a bridge from this custom state, as vanilla's verified
/// cube family does; other custom shapes keep following the aim ray.
fn custom_build_intention(block: &protocol::CustomBlockPhysics) -> bool {
    custom_block_is_full_cube(block)
}

/// Whether the final movement bounds fill exactly one block after transformation.
fn custom_block_is_full_cube(block: &protocol::CustomBlockPhysics) -> bool {
    let mut boxes = custom_block_boxes(block);
    boxes.next() == Some(box_to_aabb(protocol::CustomBox::FULL)) && boxes.next().is_none()
}

/// The bounds of one authored box under a state's transformation, so collision and
/// selection follow the same face as the geometry.
fn transformed_box(
    shape: protocol::CustomBox,
    transform: Option<protocol::CustomTransformation>,
) -> protocol::CustomBox {
    let Some(transform) = transform else {
        return shape;
    };
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for bits in 0..8_u32 {
        let corner = [0, 1, 2].map(|axis| {
            if bits >> axis & 1 != 0 {
                shape.max[axis]
            } else {
                shape.min[axis]
            }
        });
        let point = transform
            .apply(corner.map(|coordinate| coordinate * 16.0 - 8.0))
            .map(|coordinate| (coordinate + 8.0) / 16.0);
        for axis in 0..3 {
            min[axis] = min[axis].min(point[axis]);
            max[axis] = max[axis].max(point[axis]);
        }
    }
    protocol::CustomBox { min, max }
}

/// Applies the block's selection box to a registered state's pick ray.
fn apply_selection(
    registry: &mut CollisionRegistry,
    id: u32,
    selection: protocol::CustomSelection,
    transform: Option<protocol::CustomTransformation>,
) {
    let shapes = match selection {
        protocol::CustomSelection::Default => vec![box_to_aabb(protocol::CustomBox::FULL)],
        protocol::CustomSelection::Disabled => Vec::new(),
        protocol::CustomSelection::Box(shape) => {
            vec![box_to_aabb(transformed_box(shape, transform))]
        }
    };
    registry.set_pick_shapes(id, shapes);
}

fn box_to_aabb(shape: protocol::CustomBox) -> Aabb {
    let point = |values: [f32; 3]| {
        Vec3::new(
            f64::from(values[0]),
            f64::from(values[1]),
            f64::from(values[2]),
        )
    };
    Aabb::new(point(shape.min), point(shape.max))
}

fn collision_box_to_aabb(collision: assets::CollisionBox) -> Aabb {
    let coordinate = |value: i32| f64::from(value) * COLLISION_COORDINATE_SCALE;
    Aabb::new(
        Vec3::new(
            coordinate(collision.min_x),
            coordinate(collision.min_y),
            coordinate(collision.min_z),
        ),
        Vec3::new(
            coordinate(collision.max_x),
            coordinate(collision.max_y),
            coordinate(collision.max_z),
        ),
    )
}

#[cfg(test)]
#[path = "collision_registries/tests.rs"]
mod tests;
