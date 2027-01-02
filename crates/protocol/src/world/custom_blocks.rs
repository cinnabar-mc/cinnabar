mod materials;
mod mining;
mod physical;
pub use mining::{CustomBlockMining, CustomMiningItem, CustomMiningSpeed};
mod placement;
mod shared_states;
mod states;
use states::MAX_STATES_PER_BLOCK;
use std::sync::Arc;

use bedrock_protocol_1_26_70::packets::StartGame;

use crate::nbt_tree::{Nbt, NbtCompound, NbtList, read_root};
pub use physical::CustomClimbable;
#[cfg(test)]
use physical::box_component;
use physical::{
    climbable_component, climbable_skips, collision_components, collision_enabled,
    friction_component, physical_components, random_offset_component, selection_component,
    transformation_component,
};

/// The namespace of vanilla's own blocks.
pub(crate) const VANILLA_NAMESPACE: &str = "minecraft";

/// One server-defined block from StartGame.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomBlock {
    /// Mining values shared by every state unless a permutation replaces them.
    pub mining: Arc<CustomBlockMining>,
    /// `minecraft:sound` material declared by the block's base component set.
    pub sound: Option<Arc<str>>,
    pub name: Arc<str>,
    /// Server-declared block tags used by target priorities and exclusions.
    pub tags: Arc<[Arc<str>]>,
    /// False when any server tag was discarded during decoding or state admission.
    pub tags_complete: bool,
    /// Palette states: the value combinations that fit the client's 16 state bits.
    pub state_count: u32,
    /// False when the definition disables its collision box.
    pub collides: bool,
    /// Explicit `minecraft:collision_box` shapes; `None` means a full cube when `collides`.
    pub collision_boxes: Option<Arc<[CustomBox]>>,
    /// `minecraft:selection_box`: what the pick ray targets and the outline traces.
    pub selection: CustomSelection,
    /// `minecraft:friction` value; surface friction is one minus it, and `None` keeps the default.
    pub friction: Option<f32>,
    pub visual: Arc<CustomBlockVisuals>,
    /// Using the block interacts with it (a crafting table or a player-interact handler)
    /// rather than placing the held block against it.
    pub player_interact: bool,
    /// Resolved mining components in palette order; empty until session preparation.
    pub state_mining: Arc<[Arc<CustomBlockMining>]>,
    /// Resolved palette-order physical components; empty until session preparation.
    pub state_physics: Arc<[CustomBlockPhysics]>,
    /// Every physical permutation was parsed and evaluated for every state.
    pub state_physics_complete: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum CustomSelection {
    /// No component: use the block type's full-cube visual shape.
    #[default]
    Default,
    Box(CustomBox),
    /// Component disabled: the block cannot be targeted.
    Disabled,
}

/// An axis-aligned box in block units (X/Z `0..=1`, Y `0..=1.5`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CustomBox {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl CustomBox {
    /// The default local bounds of an enabled box component.
    pub const FULL: Self = Self {
        min: [0.0; 3],
        max: [1.0; 3],
    };
}

/// The render-relevant parts of a custom block definition.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CustomBlockVisuals {
    /// Placement behavior retained alongside the shared state axes.
    pub placement: CustomPlacement,
    pub base: CustomVisualComponents,
    /// Authored inventory geometry and materials, independent of placed-state transforms.
    pub item_visual: Option<CustomVisualComponents>,
    /// In definition order; later matching permutations override earlier ones.
    pub permutations: Box<[CustomPermutation]>,
    /// Physical or placement data was discarded while parsing the definition.
    pub components_incomplete: bool,
    /// Block states in palette order: placement trait states, then properties in list order.
    /// The first axis varies fastest across the block's palette run.
    pub state_axes: Box<[CustomStateAxis]>,
    /// A declared state could not be represented by the named axes.
    pub state_identity_incomplete: bool,
    /// The palette run is retained for wire offsets, but its states must not be expanded.
    pub materialization_disabled: bool,
}

/// Authored placement traits and client prediction admission for a custom block.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CustomPlacement {
    /// Leading state axes supplied by enabled placement traits rather than properties.
    pub trait_state_count: usize,
    /// Degrees subtracted from player yaw before choosing a direction state.
    pub y_rotation_offset: f32,
    /// A server placing handler owns the resulting block state.
    pub server_placing: bool,
    /// Placement filters require support checks before local prediction is admitted.
    pub has_placement_filter: bool,
}

/// Visual components present in one component set; `None` means absent.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CustomVisualComponents {
    /// Position-dependent component; an explicit zero value overrides inherited displacement.
    pub random_offset: Option<block_transform::random_offset::RandomOffsetComponent>,
    /// `minecraft:climbable` of the base component set; permutations keep theirs with their
    /// physical components.
    pub climbable: Option<CustomClimbable>,
    /// Faces stopping inbound water and lava, respectively. Absent permutations inherit.
    pub liquid_masks: Option<[u8; 2]>,
    pub geometry: Option<Arc<str>>,
    /// Geometry's legacy `useBlockTypeLightAbsorption` flag; absent means false.
    pub geometry_use_block_type_light_absorption: bool,
    /// Geometry's `needsLegacyTopRotation` flag; absent means false.
    pub geometry_needs_legacy_top_rotation: bool,
    /// The pack's culling rules and optional layer for the geometry component.
    pub geometry_culling: Option<Arc<str>>,
    pub geometry_culling_layer: Option<Arc<str>>,
    /// `uv_lock` of the same geometry component.
    pub geometry_uv_lock: CustomUvLock,
    /// `bone_visibility` of the same geometry component: bone name and Molang expression.
    pub bone_visibility: Box<[(Arc<str>, Arc<str>)]>,
    pub materials: Option<Box<[CustomMaterialInstance]>>,
    pub transformation: Option<CustomTransformation>,
    /// `minecraft:light_dampening`, the sky/block light a full block filters (0..=15).
    pub light_dampening: Option<u8>,
    /// `minecraft:light_emission` (0..=15).
    pub light_emission: Option<u8>,
}

/// Bones whose textures keep their orientation when the block's transformation turns them.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum CustomUvLock {
    #[default]
    None,
    All,
    Bones(Box<[Arc<str>]>),
}

impl CustomUvLock {
    /// Whether the cubes of `bone` keep their texture orientation.
    #[must_use]
    pub fn locks(&self, bone: &str) -> bool {
        match self {
            Self::None => false,
            Self::All => true,
            Self::Bones(bones) => bones.iter().any(|locked| **locked == *bone),
        }
    }
}

impl CustomVisualComponents {
    /// Resolves absorption when an explicit component is absent.
    pub fn effective_light_dampening(&self) -> u8 {
        self.light_dampening
            .unwrap_or_else(|| {
                if self.geometry.is_some() && !self.geometry_use_block_type_light_absorption {
                    0
                } else {
                    15
                }
            })
            .min(15)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct CustomMaterialInstance {
    /// `*`, a face name, or a named instance a geometry face refers to.
    pub name: Arc<str>,
    /// Texture key; empty when the network tag is missing.
    pub texture: Arc<str>,
    pub render_method: protocol_ids::BlockRenderMethod,
    /// `tint_method`: `default_foliage`, `birch_foliage`, `evergreen_foliage`, `dry_foliage`, `grass`, `water`, or `none`.
    pub tint_method: Option<Arc<str>>,
    /// AO exponent; a missing or non-float tag is 0, which disables AO.
    pub ambient_occlusion: f32,
    /// The five network flag bits, read as [`Self::face_dimming`] and its siblings.
    pub packed_bools: u8,
}

impl CustomMaterialInstance {
    /// Mask the client applies to the network `packed_bools` byte.
    pub const PACKED_BOOLS_MASK: u8 = 0x1f;

    /// An instance with the authored component defaults: opaque, untinted, AO exponent 1 and
    /// face dimming. Network decoding instead uses the defaults for missing tags.
    #[must_use]
    pub fn with_authored_defaults(name: impl Into<Arc<str>>, texture: impl Into<Arc<str>>) -> Self {
        Self {
            name: name.into(),
            texture: texture.into(),
            render_method: protocol_ids::BlockRenderMethod::Opaque,
            tint_method: None,
            ambient_occlusion: 1.0,
            packed_bools: 1,
        }
    }

    /// Whether faces darken by direction (bit 0).
    #[must_use]
    pub const fn face_dimming(&self) -> bool {
        self.packed_bools & 1 != 0
    }

    /// Whether UV rotation is randomized per block (bit 1, `isotropic`).
    #[must_use]
    pub const fn isotropic(&self) -> bool {
        self.packed_bools & 2 != 0
    }

    /// Whether weighted texture variations may be selected (bit 2, set from the format version).
    #[must_use]
    pub const fn texture_variations(&self) -> bool {
        self.packed_bools & 4 != 0
    }

    /// Whether tint is multiplied by texture alpha (bit 3, `alpha_masked_tint`).
    #[must_use]
    pub const fn alpha_masked_tint(&self) -> bool {
        self.packed_bools & 8 != 0
    }
}

/// Scale, quarter turns about X, Y and Z, then translation in block units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CustomTransformation {
    pub rotation: [i32; 3],
    pub scale: [f32; 3],
    pub translation: [f32; 3],
    /// Points the turns and the scale leave fixed, in blocks from the block centre.
    pub rotation_pivot: [f32; 3],
    pub scale_pivot: [f32; 3],
}

impl Default for CustomTransformation {
    fn default() -> Self {
        Self {
            rotation: [0; 3],
            scale: [1.0; 3],
            translation: [0.0; 3],
            rotation_pivot: [0.0; 3],
            scale_pivot: [0.0; 3],
        }
    }
}

impl CustomTransformation {
    /// Transforms a point given in pixels from the block centre; geometry and boxes share it.
    #[must_use]
    pub fn apply(&self, mut point: [f32; 3]) -> [f32; 3] {
        let turns = self.rotation.map(|turn| turn.rem_euclid(4));
        let pivot = if turns == [0; 3] {
            [0.0; 3]
        } else {
            self.rotation_pivot
        };
        for (axis, value) in point.iter_mut().enumerate() {
            let scale = self.scale[axis];
            *value =
                *value * scale + self.scale_pivot[axis] * (1.0 - scale) * 16.0 - pivot[axis] * 16.0;
        }
        for (axis, turns) in turns.into_iter().enumerate() {
            for _ in 0..turns {
                point = block_transform::rotation::rotate_quarter(point, axis);
            }
        }
        for (axis, value) in point.iter_mut().enumerate() {
            *value += (pivot[axis] + self.translation[axis]) * 16.0;
        }
        point
    }

    /// Whether an unscaled unit cube still fills the block afterwards.
    #[must_use]
    pub fn preserves_unit_cube(&self) -> bool {
        let (low, high) = (self.apply([-8.0; 3]), self.apply([8.0; 3]));
        self.scale == [1.0; 3]
            && (0..3)
                .all(|axis| low[axis].min(high[axis]) == -8.0 && low[axis].max(high[axis]) == 8.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomPermutation {
    pub condition: Arc<str>,
    pub components: CustomVisualComponents,
    pub physical: CustomPhysicalComponents,
}

/// State components present in a permutation; absent fields inherit.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CustomPhysicalComponents {
    pub mining: Option<Arc<CustomBlockMining>>,
    pub random_offset: Option<block_transform::random_offset::RandomOffsetComponent>,
    pub collision: Option<CustomCollision>,
    pub selection: Option<CustomSelection>,
    /// Transforms the block's geometry, collision box and selection box together.
    pub transformation: Option<CustomTransformation>,
    pub friction: Option<f32>,
    pub climbable: Option<CustomClimbable>,
    /// Faces stopping inbound water and lava, respectively. Absent permutations inherit.
    pub liquid_masks: Option<[u8; 2]>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CustomCollision {
    pub enabled: bool,
    pub boxes: Option<Arc<[CustomBox]>>,
}

/// Effective physical components for one palette state.
#[derive(Debug, Clone, PartialEq)]
pub struct CustomBlockPhysics {
    pub random_offset: Option<block_transform::random_offset::RandomOffsetComponent>,
    /// Transform this state's boxes inherit, about the block centre.
    pub transformation: Option<CustomTransformation>,
    pub collides: bool,
    pub collision_boxes: Option<Arc<[CustomBox]>>,
    pub selection: CustomSelection,
    /// Effective `minecraft:friction` value, as on [`CustomBlock::friction`].
    pub friction: Option<f32>,
    pub climbable: Option<CustomClimbable>,
    /// Faces stopping inbound water and lava, respectively. Absent permutations inherit.
    pub liquid_masks: Option<[u8; 2]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomStateAxis {
    pub name: Arc<str>,
    pub values: Box<[CustomStateValue]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomStateValue {
    String(Arc<str>),
    Int(i64),
    Bool(bool),
}

impl CustomStateValue {
    /// The 32-bit NBT int a block state stores for an integer of any declared width.
    #[must_use]
    pub const fn stored_int(value: i64) -> i32 {
        value as i32
    }
}

/// One block state a hashed-id session can send: its network hash and its value
/// on each of the block's `state_axes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomHashedState {
    pub hash: u32,
    pub values: Arc<[CustomStateValue]>,
}

impl CustomBlock {
    /// Falls back to base shapes until physical state preparation has completed.
    #[must_use]
    pub fn physics_for_state(&self, index: u32) -> CustomBlockPhysics {
        self.state_physics
            .get(index as usize)
            .cloned()
            .unwrap_or_else(|| self.base_physics())
    }

    /// Borrows resolved mining data; `None` only before a mining permutation is prepared.
    pub fn mining_for_state(&self, index: u32) -> Option<&Arc<CustomBlockMining>> {
        if let Some(mining) = self.state_mining.get(index as usize) {
            Some(mining)
        } else if self
            .visual
            .permutations
            .iter()
            .any(|permutation| permutation.physical.mining.is_some())
        {
            None
        } else {
            Some(&self.mining)
        }
    }

    #[must_use]
    pub fn base_physics(&self) -> CustomBlockPhysics {
        CustomBlockPhysics {
            random_offset: self.visual.base.random_offset,
            transformation: self.visual.base.transformation,
            collides: self.collides,
            collision_boxes: self.collision_boxes.clone(),
            selection: self.selection,
            friction: self.friction,
            climbable: self.visual.base.climbable,
            liquid_masks: self.visual.base.liquid_masks,
        }
    }

    /// Every state in palette order with its network block hash, for sessions whose block
    /// ids are hashes.
    #[must_use]
    pub fn hashed_states(&self) -> shared_states::SharedStates {
        shared_states::resolve(self)
    }

    /// Compiles the canonical palette identities for one immutable definition.
    fn compile_states(&self) -> Arc<[CustomHashedState]> {
        let axes = &self.visual.state_axes;
        if self.visual.state_identity_incomplete || self.visual.materialization_disabled {
            return Arc::default();
        }
        let Some(total) = axis_combinations(axes) else {
            return Arc::default();
        };
        (0..total)
            .filter_map(|index| {
                let values = decode_state(axes, index)?;
                Some(CustomHashedState {
                    hash: block_state_network_hash(
                        &self.name,
                        axes.iter()
                            .map(|axis| axis.name.as_ref())
                            .zip(values.iter()),
                    ),
                    values: values.into(),
                })
            })
            .collect()
    }

    /// The value on each of `state_axes` of the state at `index` in the block's palette run;
    /// `None` when the axes do not account for every state.
    #[must_use]
    pub fn state_values(&self, index: u32) -> Option<Arc<[CustomStateValue]>> {
        let axes = &self.visual.state_axes;
        if self.visual.state_identity_incomplete || self.visual.materialization_disabled {
            return None;
        }
        if axis_combinations(axes)? != u64::from(self.state_count) {
            return None;
        }
        self.hashed_states()
            .get(index as usize)
            .map(|state| Arc::clone(&state.values))
    }

    /// Vanilla orders the sequential block palette by FNV-1 64 of the name, then the name.
    #[must_use]
    pub fn sort_key(&self) -> u64 {
        block_name_sort_key(&self.name)
    }
}

/// The number of states the axes span, or `None` past the per-block bound or for an empty axis.
fn axis_combinations(axes: &[CustomStateAxis]) -> Option<u64> {
    axes.iter()
        .try_fold(1_u64, |total, axis| {
            (!axis.values.is_empty()).then(|| total.saturating_mul(axis.values.len() as u64))
        })
        .filter(|&total| total <= MAX_STATES_PER_BLOCK)
}

/// Mixed-radix decode of a palette index: the first axis varies fastest.
fn decode_state(axes: &[CustomStateAxis], mut index: u64) -> Option<Box<[CustomStateValue]>> {
    let values = axes
        .iter()
        .map(|axis| {
            let len = axis.values.len() as u64;
            let pick = (index % len) as usize;
            index /= len;
            axis.values[pick].clone()
        })
        .collect();
    (index == 0).then_some(values)
}

/// Returns vanilla's sequential palette sort key for a block name.
#[must_use]
pub fn block_name_sort_key(name: &str) -> u64 {
    name.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        hash.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(byte)
    })
}

/// FNV-1a 32 of the little-endian NBT `{name, states}` with state keys sorted:
/// the id a hashed-palette server sends for a block state.
#[must_use]
pub fn block_state_network_hash<'a>(
    name: &str,
    states: impl IntoIterator<Item = (&'a str, &'a CustomStateValue)>,
) -> u32 {
    block_state_nbt_hash(
        name,
        states.into_iter().map(|(key, value)| {
            let (tag, payload) = match value {
                CustomStateValue::String(text) => {
                    let mut payload = Vec::with_capacity(text.len() + 2);
                    payload.extend_from_slice(&(text.len() as u16).to_le_bytes());
                    payload.extend_from_slice(text.as_bytes());
                    (8, payload)
                }
                CustomStateValue::Bool(flag) => (1, vec![u8::from(*flag)]),
                CustomStateValue::Int(number) => (
                    3,
                    CustomStateValue::stored_int(*number).to_le_bytes().to_vec(),
                ),
            };
            (key, tag, payload)
        }),
    )
}

/// FNV-1a 32 of the canonical little-endian NBT `{name, states}` for one block state.
pub(crate) fn block_state_nbt_hash<'a>(
    name: &str,
    states: impl IntoIterator<Item = (&'a str, u8, Vec<u8>)>,
) -> u32 {
    let mut states: Vec<_> = states.into_iter().collect();
    states.sort_by(|left, right| left.0.cmp(right.0));
    let mut data = vec![10, 0, 0];
    let push_string = |data: &mut Vec<u8>, text: &str| {
        data.extend_from_slice(&(text.len() as u16).to_le_bytes());
        data.extend_from_slice(text.as_bytes());
    };
    data.push(8);
    push_string(&mut data, "name");
    push_string(&mut data, name);
    data.push(10);
    push_string(&mut data, "states");
    for (key, tag, payload) in states {
        data.push(tag);
        push_string(&mut data, key);
        data.extend_from_slice(&payload);
    }
    data.extend_from_slice(&[0, 0]);
    data.iter().fold(0x811c_9dc5_u32, |hash, &byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    })
}

/// StartGame custom blocks in sequential palette order; malformed definitions are skipped.
/// Budget-rejected runs retain their names and counts without materialized states.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CustomBlocks {
    /// Materialized definitions form a prefix; budget-rejected runs follow it.
    pub blocks: Arc<[CustomBlock]>,
    /// Vanilla data-driven types admitted by the server's definitions.
    pub vanilla_blocks: Arc<[Arc<str>]>,
    pub skipped: usize,
}

impl CustomBlocks {
    pub(crate) fn from_start_game(start_game: &StartGame) -> Self {
        let properties = &start_game.block_properties;
        let names: Vec<_> = properties
            .iter()
            .map(|property| property.block_name.to_string_lossy())
            .collect();
        Self::from_definitions(
            names
                .iter()
                .zip(properties)
                .map(|(name, property)| (&**name, &property.block_definition.0[..])),
        )
    }

    /// Parses `(name, network NBT)` block definitions as StartGame carries them.
    /// Retains advertised vanilla definitions separately from custom visual overlays.
    #[must_use]
    pub fn from_definitions<'a>(
        definitions: impl IntoIterator<Item = (&'a str, &'a [u8])>,
    ) -> Self {
        let mut blocks = Vec::new();
        let mut vanilla_blocks = Vec::new();
        let mut skipped = 0;
        for (name, bytes) in definitions {
            if name.is_empty() {
                skipped += 1;
                continue;
            }
            let Some(document) = read_root(bytes) else {
                skipped += 1;
                continue;
            };
            if name
                .split_once(':')
                .is_some_and(|(namespace, _)| namespace == VANILLA_NAMESPACE)
            {
                vanilla_blocks.push(Arc::from(name));
                continue;
            }
            match parse_definition(document.root()) {
                Some(definition) => {
                    skipped += definition.skipped;
                    blocks.push(CustomBlock {
                        mining: definition.mining,
                        sound: definition.sound,
                        name: Arc::from(name),
                        tags: definition.tags,
                        tags_complete: definition.tags_complete,
                        state_count: definition.state_count,
                        collides: definition.collides,
                        collision_boxes: definition.collision_boxes,
                        selection: definition.selection,
                        friction: definition.friction,
                        player_interact: definition.player_interact,
                        visual: Arc::new(definition.visual),
                        state_physics_complete: false,
                        state_physics: Arc::default(),
                        state_mining: Default::default(),
                    });
                }
                None => skipped += 1,
            }
        }
        blocks.sort_by(|left, right| {
            (left.sort_key(), &left.name).cmp(&(right.sort_key(), &right.name))
        });
        let mut state_budget = shared_states::AdmissionBudget::default();
        let mut exhausted = false;
        for block in &mut blocks {
            let admitted =
                !exhausted && state_budget.admit(&block.name, &block.visual, block.state_count);
            if !admitted {
                exhausted = true;
                skipped += 1;
                block.tags = Arc::default();
                block.tags_complete = false;
                block.collision_boxes = None;
                block.visual = Arc::new(CustomBlockVisuals {
                    state_identity_incomplete: true,
                    materialization_disabled: true,
                    ..Default::default()
                });
            }
        }
        for block in &blocks {
            let _ = block.hashed_states();
        }
        Self {
            blocks: blocks.into(),
            vanilla_blocks: vanilla_blocks.into(),
            skipped,
        }
    }

    #[must_use]
    pub fn total_states(&self) -> u32 {
        self.blocks.iter().fold(0_u32, |total, block| {
            total.saturating_add(block.state_count)
        })
    }
}

struct Definition {
    mining: Arc<CustomBlockMining>,
    sound: Option<Arc<str>>,
    tags: Arc<[Arc<str>]>,
    tags_complete: bool,
    skipped: usize,
    state_count: u32,
    collides: bool,
    collision_boxes: Option<Arc<[CustomBox]>>,
    selection: CustomSelection,
    friction: Option<f32>,
    player_interact: bool,
    visual: CustomBlockVisuals,
}

/// Reads the wire tag list, counting unsupported entries without discarding the block.
fn block_tags(root: Nbt<'_>) -> (Arc<[Arc<str>]>, usize) {
    const MAX_TAGS: usize = 256;
    const MAX_TAG_BYTES: usize = 256;
    let entries = match root.field("blockTags") {
        Some(Nbt::List(entries)) => entries,
        Some(_) => return (Arc::default(), 1),
        None => return (Arc::default(), 0),
    };
    let mut skipped = entries.len().saturating_sub(MAX_TAGS);
    let mut tags: Vec<Arc<str>> = Vec::new();
    for entry in entries.iter().take(MAX_TAGS) {
        match entry
            .as_str()
            .filter(|tag| !tag.is_empty() && tag.len() <= MAX_TAG_BYTES)
        {
            Some(tag) if !tags.iter().any(|old| old.as_ref() == tag) => tags.push(tag.into()),
            Some(_) => {}
            None => skipped += 1,
        }
    }
    (tags.into(), skipped)
}

/// A definition's `traits`, listed or keyed by trait name, read in place.
#[derive(Clone, Copy)]
enum Traits<'a> {
    /// Missing or scalar.
    None,
    List(NbtList<'a>),
    Keyed(NbtCompound<'a>),
}

impl<'a> Traits<'a> {
    fn of(root: Nbt<'a>) -> Self {
        match root.field("traits") {
            Some(Nbt::List(traits)) => Self::List(traits),
            Some(Nbt::Compound(traits)) => Self::Keyed(traits),
            _ => Self::None,
        }
    }

    /// Each trait with the key naming it in a keyed container.
    fn iter(self) -> impl Iterator<Item = (Option<&'a str>, Nbt<'a>)> {
        let (list, keyed) = match self {
            Self::List(list) => (Some(list), None),
            Self::Keyed(keyed) => (None, Some(keyed)),
            Self::None => (None, None),
        };
        list.into_iter()
            .flatten()
            .map(|trait_| (None, trait_))
            .chain(
                keyed
                    .into_iter()
                    .flat_map(NbtCompound::iter)
                    .map(|(name, trait_)| (Some(name), trait_)),
            )
    }
}

fn parse_definition(root: Nbt<'_>) -> Option<Definition> {
    let traits = Traits::of(root);
    let states = states::state_axes(root, traits.iter());
    let state_axes = states.axes;
    let state_identity_incomplete = states.identity_incomplete;
    let mut placement =
        placement::traits(traits.iter().map(|(_, trait_)| trait_), states.trait_count);
    let components = root.field("components");
    let (mining, mining_skips) =
        mining::component(components.and_then(|set| set.field(mining::COMPONENT)));
    placement::components(&mut placement, components);
    let collision_component = components.and_then(|set| set.field("minecraft:collision_box"));
    let collides = collision_enabled(collision_component);
    let (collision_boxes, collision_skips) = collision_components(collision_component);
    let selection =
        selection_component(components.and_then(|set| set.field("minecraft:selection_box")));
    let (friction, friction_skips) =
        friction_component(components.and_then(|set| set.field("minecraft:friction")));
    let mut permutation_skips = 0;
    let mut physical_permutation_skips = 0;
    let permutations = root
        .list("permutations")
        .iter()
        .filter_map(|permutation| {
            let components = permutation.field("components");
            placement::components(&mut placement, components);
            // A missing condition evaluates as an empty expression, which never holds.
            let Some(Nbt::String(condition)) = permutation.field("condition") else {
                permutation_skips += 1;
                return None;
            };
            let (physical, skipped, mining_skips) = physical_components(components);
            permutation_skips += skipped + mining_skips;
            physical_permutation_skips += skipped;
            Some(CustomPermutation {
                condition: condition.into(),
                components: visual_components(components),
                physical,
            })
        })
        .collect();
    let (tags, tag_skips) = block_tags(root);
    let physical_skips = collision_skips
        + friction_skips
        + climbable_skips(components)
        + usize::from(
            components
                .and_then(|set| set.field("minecraft:random_offset"))
                .is_some_and(|value| random_offset_component(value).is_none()),
        )
        + usize::from(
            components
                .and_then(|set| set.field("minecraft:transformation"))
                .is_some_and(|_| transformation_component(components).is_none()),
        );
    Some(Definition {
        mining: mining.unwrap_or_default(),
        sound: sound_component(components),
        tags,
        tags_complete: tag_skips == 0,
        skipped: tag_skips + mining_skips + physical_skips + permutation_skips,
        state_count: states.count,
        collides,
        collision_boxes,
        selection,
        friction,
        player_interact: std::iter::once(components)
            .chain(
                root.list("permutations")
                    .iter()
                    .map(|permutation| permutation.field("components")),
            )
            .any(player_interact),
        visual: CustomBlockVisuals {
            placement,
            base: visual_components(components),
            item_visual: components
                .and_then(|components| components.field("minecraft:item_visual"))
                .filter(|item| matches!(item, Nbt::Compound(_)))
                .map(|item| {
                    visual_descriptions(
                        None,
                        item.field("geometryDescription"),
                        item.field("materialInstancesDescription"),
                    )
                }),
            permutations,
            components_incomplete: physical_skips > 0 || physical_permutation_skips > 0,
            state_axes: state_axes.into_boxed_slice(),
            state_identity_incomplete,
            materialization_disabled: false,
        },
    })
}

/// Reads a nonempty material from a scalar or compound sound component.
fn sound_component(components: Option<Nbt<'_>>) -> Option<Arc<str>> {
    let component = components?.field("minecraft:sound")?;
    let sound = component
        .field("sound")
        .and_then(Nbt::as_str)
        .or_else(|| component.as_str())
        .filter(|sound| !sound.is_empty())?;
    Some(sound.into())
}

/// Whether using a block with these components interacts with it: a crafting table, an
/// `on_interact` component, or custom components declaring a player-interact handler (version 1
/// components declare every handler).
/// The client applies the handler flag to the whole type; a permutation's table is treated alike.
fn player_interact(components: Option<Nbt<'_>>) -> bool {
    let Some(components) = components else {
        return false;
    };
    let custom = components.field("minecraft:custom_components");
    let flag = |name: &str| {
        matches!(
            custom.and_then(|component| component.field(name)),
            Some(Nbt::Byte(value)) if value != 0
        )
    };
    matches!(
        components.field("minecraft:crafting_table"),
        Some(Nbt::Compound(_))
    ) || flag("hasPlayerInteract")
        || flag("isV1Component")
        || matches!(
            components.field("minecraft:on_interact"),
            Some(Nbt::Compound(_))
        )
}

/// Reads geometry, material instances, and transformation; odd values are
/// treated as absent so the block keeps its other visuals.
fn visual_components(components: Option<Nbt<'_>>) -> CustomVisualComponents {
    let Some(components) = components else {
        return CustomVisualComponents::default();
    };
    visual_descriptions(
        Some(components),
        components.field("minecraft:geometry"),
        components.field("minecraft:material_instances"),
    )
}

/// Reads geometry and material descriptions shared by placed and inventory visuals.
fn visual_descriptions(
    components: Option<Nbt<'_>>,
    geometry_component: Option<Nbt<'_>>,
    material_component: Option<Nbt<'_>>,
) -> CustomVisualComponents {
    let geometry = match geometry_component {
        Some(Nbt::String(identifier)) => Some(identifier.into()),
        Some(compound) => match compound.field("identifier") {
            Some(Nbt::String(identifier)) => Some(identifier.into()),
            _ => None,
        },
        None => None,
    };
    let bone_visibility =
        match geometry_component.and_then(|geometry| geometry.field("bone_visibility")) {
            // Versioned Molang nodes carry an expression field; scalar server variants remain valid.
            Some(Nbt::Compound(bones)) => bones
                .iter()
                .filter_map(|(bone, value)| {
                    let expression: Arc<str> = match value {
                        Nbt::String(expression) => expression.into(),
                        Nbt::Compound(_) => value.field("expression")?.as_str()?.into(),
                        value => value
                            .number()
                            .filter(|value| value.is_finite())?
                            .to_string()
                            .into(),
                    };
                    Some((bone.into(), expression))
                })
                .collect(),
            _ => Box::default(),
        };
    let geometry_name = |field: &str| {
        geometry_component
            .and_then(|geometry| geometry.field(field))
            .and_then(Nbt::as_str)
            .filter(|name| !name.is_empty())
            .map(Arc::from)
    };
    let geometry_uv_lock = match geometry_component.and_then(|geometry| geometry.field("uv_lock")) {
        Some(Nbt::Byte(value)) if value != 0 => CustomUvLock::All,
        Some(Nbt::List(bones)) => CustomUvLock::Bones(
            bones
                .iter()
                .filter_map(Nbt::as_str)
                .map(Arc::from)
                .collect(),
        ),
        _ => CustomUvLock::None,
    };
    let materials = materials::instances(material_component);
    let transformation = transformation_component(components);
    let nibble = |key: &str, field: &str| {
        components
            .and_then(|components| components.field(key))
            // Native descriptions serialize a compound with a named byte field.
            // Keep scalar definitions supported for servers using the JSON shape.
            .and_then(|component| component.field(field).unwrap_or(component).number())
            .filter(|value| value.is_finite())
            .map(|value| value.clamp(0.0, 15.0) as u8)
    };
    CustomVisualComponents {
        random_offset: components
            .and_then(|components| components.field("minecraft:random_offset"))
            .and_then(random_offset_component),
        climbable: components.and_then(climbable_component),
        liquid_masks: components.and_then(physical::liquid_masks),
        geometry,
        geometry_use_block_type_light_absorption: matches!(
            geometry_component.and_then(|geometry| geometry.field("useBlockTypeLightAbsorption")),
            Some(Nbt::Byte(value)) if value != 0
        ),
        geometry_needs_legacy_top_rotation: matches!(
            geometry_component.and_then(|geometry| geometry.field("needsLegacyTopRotation")),
            Some(Nbt::Byte(value)) if value != 0
        ),
        geometry_culling: geometry_name("culling"),
        geometry_culling_layer: geometry_name("culling_layer")
            .filter(|layer: &Arc<str>| **layer != *"minecraft:culling_layer.undefined"),
        geometry_uv_lock,
        bone_visibility,
        materials,
        transformation,
        light_dampening: nibble("minecraft:light_dampening", "lightLevel")
            .or_else(|| nibble("minecraft:block_light_filter", "lightLevel")),
        light_emission: nibble("minecraft:light_emission", "emission"),
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod compatibility_tests;

#[cfg(test)]
mod lighting_tests;

#[cfg(test)]
mod collision_tests;

#[cfg(test)]
mod random_offset_tests;
