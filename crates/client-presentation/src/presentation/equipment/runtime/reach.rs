//! Pose-independent reach of drawn equipment, so terrain can hide an equipped player safely.

use super::*;
use assets::EquipmentBinding;
use bevy::math::Vec3;
use bevy::platform::collections::HashMap;
use render_model::{
    HELD_SPRITE_BOUNDS,
    equipment::{ItemDisplay, held_block_display_for_hand},
};
use std::collections::BTreeSet;

/// Farthest the built-in bow, crossbow, shield and trident models draw from the hand, in blocks.
const BUILT_IN_HELD_REACH: f32 = 3.5;
/// Farthest the built-in elytra wings open from the body bone, in blocks.
const BUILT_IN_WING_REACH: f32 = 2.5;
/// The cube a block without its own model is held as.
const BLOCK_BOUNDS: [[f32; 3]; 2] = [[-0.5; 3], [0.5; 3]];

/// Each drawn bone of an item's worn models with how far its vertices sit from its pivot. `None`
/// when terrain cannot hide the item, whatever its size.
pub(super) type BoneReaches = Option<Arc<[(Box<str>, f32)]>>;

/// Retain one variant per item and slot so changing metadata cannot grow a session's cache.
#[derive(Default)]
pub(super) struct FrameReaches {
    held: HashMap<(Arc<str>, bool), (HeldFacts, f32)>,
    worn: HashMap<(Arc<str>, u8), WornMeasurement>,
    #[cfg(test)]
    measured: usize,
}

impl FrameReaches {
    /// Replaced artwork or item models invalidate both measurements.
    pub(super) fn clear(&mut self) {
        self.held.clear();
        self.worn.clear();
    }
}

/// Everything about a stack besides its identifier that its held reach reads.
#[derive(Clone, Copy, PartialEq)]
struct HeldFacts {
    metadata: u32,
    kind: HeldKind,
    grip: assets::item::grip::ItemGrip,
    placement: render_api::HeldItemPlacement,
    java_hand: bool,
    dial: Option<u32>,
}

/// Each body geometry resolves the armor's bone names once.
struct WornMeasurement {
    kind: HeldKind,
    reach: WornReach,
    by_rig: HashMap<u32, (actor_animation::OwnerBoneNames, f32)>,
}

impl WornMeasurement {
    /// Custom skins can share a rig id while supplying different skeletons.
    fn on(&mut self, rig: &actor_animation::ActorRigSnapshot<'_>) -> f32 {
        if self.reach.armor.is_none() {
            return self.reach.fixed;
        }
        if rig.bone_names.is_empty() {
            return self.reach.on(&[]);
        }
        let (names, reach) = self.by_rig.entry(rig.rig.0).or_default();
        if !names.matches(rig.bone_names, rig.presentation_revision) {
            names.retain(rig.bone_names, rig.presentation_revision);
            *reach = self.reach.on(rig.bone_names);
        }
        *reach
    }
}

/// One worn item's reach before the wearer's skeleton is known.
#[derive(Clone, PartialEq)]
struct WornReach {
    /// Reach that does not depend on the wearer's bones.
    fixed: f32,
    /// Its armor models' reach from each bone they follow.
    armor: BoneReaches,
}

impl WornReach {
    /// Armor follows the wearer's bones by name; one the wearer lacks is posed by the
    /// attachable's own controller, so its place is unknown here.
    fn on(&self, bones: &[Box<str>]) -> f32 {
        self.armor
            .iter()
            .flat_map(|armor| armor.iter())
            .map(|(name, reach)| {
                if bones.iter().any(|bone| bone.eq_ignore_ascii_case(name)) {
                    *reach
                } else {
                    f32::INFINITY
                }
            })
            .fold(self.fixed, f32::max)
    }
}

/// How far any vertex sits from the bone that carries it.
pub(super) fn mesh_reach(geometry: &ActorRigGeometry) -> f32 {
    geometry.bone_reaches().into_iter().fold(0.0, f32::max)
}

/// Every model a definition's controllers can select.
fn model_names<'a>(
    assets: &'a RuntimeEntityAssets,
    binding: &'a EquipmentBinding,
) -> impl Iterator<Item = &'a str> {
    let candidates = assets
        .attachable_rig_binding(binding.attachable_identifier())
        .map(|rig| {
            let rig = &assets.rig_bindings()[rig];
            &assets.rig_geometries()[rig.first_geometry as usize..]
                [..usize::from(rig.geometry_count)]
        })
        .unwrap_or_default();
    std::iter::once(binding.geometry.identifier.as_ref())
        .chain(binding.resources.geometry.values().map(AsRef::as_ref))
        .chain(candidates.iter().map(|candidate| {
            assets.geometries()[candidate.geometry as usize]
                .identifier
                .as_ref()
        }))
}

impl EquipmentRuntime {
    /// How far `input` can draw from the wearer's bones in any pose, in unscaled blocks. Infinite
    /// when a model has no known extent, as for a server pack's animated models.
    pub(crate) fn reach(
        &mut self,
        input: &ActorEquipmentInput,
        rig: &actor_animation::ActorRigSnapshot<'_>,
    ) -> f32 {
        // An authored held scale is sampled again after admission.
        if input.body.is_some() || (input.main.is_some() && rig.held_item_scale.is_some()) {
            return f32::INFINITY;
        }
        let mut reach = 0.0_f32;
        for (item, off_hand) in [(&input.main, false), (&input.off, true)] {
            if let Some(item) = item {
                reach = reach.max(self.held_reach(item, off_hand, input.java.is_some()));
            }
        }
        let slots = [
            ArmorSlot::Helmet,
            ArmorSlot::Chestplate,
            ArmorSlot::Leggings,
            ArmorSlot::Boots,
        ];
        for (slot, item) in slots.into_iter().zip(&input.armor) {
            if let Some(item) = item {
                reach = reach.max(self.worn_reach(item, slot, rig));
            }
        }
        reach
    }

    /// Held and worn items measured since the runtime was built.
    #[cfg(test)]
    pub(in crate::presentation::equipment) fn measured_reaches(&self) -> usize {
        self.worn.frame_reaches.measured
    }

    /// Dial animation can change a held sprite's dimensions independently of its stack.
    fn held_reach(&mut self, item: &WornItem, off_hand: bool, java_hand: bool) -> f32 {
        let facts = HeldFacts {
            metadata: item.metadata,
            kind: item.kind,
            grip: item.grip,
            placement: item.use_facts.held_placement,
            java_hand,
            dial: assets::icon::dial::dial_strip(&item.identifier)
                .and_then(|strip| self.dial_frames.frame(strip.kind)),
        };
        let key = (Arc::clone(&item.identifier), off_hand);
        if let Some(&(known, reach)) = self.worn.frame_reaches.held.get(&key)
            && known == facts
        {
            debug_assert_eq!(reach, self.measure_held(item, off_hand, java_hand));
            return reach;
        }
        let reach = self.measure_held(item, off_hand, java_hand);
        let reaches = &mut self.worn.frame_reaches;
        reaches.held.insert(key, (facts, reach));
        #[cfg(test)]
        {
            reaches.measured += 1;
        }
        reach
    }

    /// Covers every route a held stack can take, since the route is chosen after admission.
    fn measure_held(&mut self, item: &WornItem, off_hand: bool, java_hand: bool) -> f32 {
        let identifier = item.identifier.as_ref();
        let authored_pack = if self.uses_native_item_mesh(identifier, java_hand) {
            BUILT_IN_HELD_REACH
        } else if self.show_custom_item_models {
            self.pack_held_reach(identifier)
        } else {
            0.0
        };
        let sprite = self.held_sprite_display(item, off_hand, 1.0, |runtime| {
            runtime.held_icon_dimensions(item)
        });
        let block = self.block_bounds(item);
        let block_reach = |display: ItemDisplay| block.map_or(0.0, |bounds| display.reach(bounds));
        let mut reach = sprite
            .reach(HELD_SPRITE_BOUNDS)
            .max(authored_pack)
            .max(block_reach(held_block_display_for_hand(off_hand)));
        if java_hand && !off_hand {
            for blocking in [false, true] {
                let display =
                    |block| java::third_person_display(item, block, JavaGrip { blocking });
                reach = reach
                    .max(display(false).reach(HELD_SPRITE_BOUNDS))
                    .max(block_reach(display(true)));
            }
        }
        let authored = self.catalog.as_ref().is_some_and(|catalog| {
            catalog.bindings_for(identifier).iter().any(|binding| {
                self.effective_category(identifier, binding.category)
                    .draws_in_hand()
            })
        });
        if authored {
            reach.max(BUILT_IN_HELD_REACH)
        } else {
            reach
        }
    }

    /// Catalog changes discard these measurements with the pack.
    fn pack_held_reach(&mut self, identifier: &str) -> f32 {
        let Some(pack) = &self.pack else { return 0.0 };
        let Some(catalog) = &pack.catalog else {
            return 0.0;
        };
        if let Some(&reach) = pack.held_reaches.get(identifier) {
            return reach;
        }
        let bindings = catalog.bindings_for(identifier);
        if bindings.is_empty() {
            return 0.0;
        }
        let reach = bindings
            .iter()
            .filter(|binding| {
                self.effective_category(identifier, binding.category)
                    .draws_in_hand()
            })
            .try_fold(0.0_f32, |extent, binding| {
                Some(extent.max(self.held_definition_reach(pack, identifier, binding)?))
            })
            .unwrap_or(f32::INFINITY);
        self.pack
            .as_mut()
            .unwrap()
            .held_reaches
            .insert(identifier.into(), reach);
        reach
    }

    /// Includes inactive geometry choices and both hands' single-bone fallback transforms.
    fn held_definition_reach(
        &self,
        pack: &pack::PackEquipment,
        identifier: &str,
        binding: &EquipmentBinding,
    ) -> Option<f32> {
        let assets = &pack.assets;
        let index = assets.attachable_rig_binding(binding.attachable_identifier())?;
        let rig = &assets.rig_bindings()[index];
        if assets.may_draw_behind_terrain(index) || rig.scale_expressions.is_some() {
            return None;
        }
        let mut models = BTreeSet::new();
        let choices = &assets.rig_geometries()[rig.first_geometry as usize..]
            [..usize::from(rig.geometry_count)];
        for choice in choices {
            models.insert(choice.geometry);
        }
        for layer in assets.render_layers(index) {
            for choice in &assets.render_data().geometries[layer.first_geometry as usize..]
                [..usize::from(layer.geometry_count)]
            {
                models.insert(choice.geometry);
            }
        }
        if models.is_empty() {
            return None;
        }
        let literal = [false, true].map(|hand| self.literal_channels(identifier, binding, hand));
        let fallback = if literal.iter().any(Option::is_some) {
            let geometry = find_geometry_index(assets, &binding.geometry.identifier)?;
            models.insert(geometry);
            Some(geometry)
        } else {
            None
        };
        let mut reach = 0.0_f32;
        for geometry in models {
            let (offset, radius) = held_model(pack, index, geometry)?;
            let mut motion = MotionExtent {
                translation: 0.0,
                scale: 1.0,
                geometry,
            };
            for choice in choices {
                motion.include(assets, choice)?;
            }
            reach = reach
                .max((offset + motion.translation + radius) * motion.scale * rig.scale.get().abs());
            if fallback == Some(geometry) {
                for channels in literal.iter().flatten() {
                    let scale = Vec3::from_array(channels.scale).abs().max_element();
                    reach = reach.max(
                        offset
                            + Vec3::from_array(channels.translation).length() / 16.0
                            + radius * scale,
                    );
                }
            }
        }
        reach.is_finite().then_some(reach)
    }

    /// Measures an item once, then projects it onto each wearer's skeleton.
    fn worn_reach(
        &mut self,
        item: &WornItem,
        slot: ArmorSlot,
        rig: &actor_animation::ActorRigSnapshot<'_>,
    ) -> f32 {
        let key = (Arc::clone(&item.identifier), slot as u8);
        if let Some(known) = self.worn.frame_reaches.worn.get_mut(&key)
            && known.kind == item.kind
        {
            let reach = known.on(rig);
            debug_assert_eq!(reach, self.measure_worn(item, slot).on(rig.bone_names));
            return reach;
        }
        let mut measured = WornMeasurement {
            kind: item.kind,
            reach: self.measure_worn(item, slot),
            by_rig: Default::default(),
        };
        let reach = measured.on(rig);
        let reaches = &mut self.worn.frame_reaches;
        reaches.worn.insert(key, measured);
        #[cfg(test)]
        {
            reaches.measured += 1;
        }
        reach
    }

    /// Covers every definition of a worn item, since its owner condition is tested after admission.
    fn measure_worn(&mut self, item: &WornItem, slot: ArmorSlot) -> WornReach {
        let fixed = |fixed| WornReach { fixed, armor: None };
        let identifier = item.identifier.as_ref();
        let mut reach = 0.0_f32;
        if slot == ArmorSlot::Helmet {
            if skull_kind(identifier).is_some() {
                return fixed(self.worn.skull_reach);
            }
            if matches!(
                item.kind,
                HeldKind::Block(_) | HeldKind::RetainedBlock { .. }
            ) {
                let bounds = self.block_bounds(item).unwrap_or(BLOCK_BOUNDS);
                reach = head_block_display()
                    .reach(bounds)
                    .max(head_block_display().reach(HELD_SPRITE_BOUNDS));
            }
        }
        let pack = self.pack.as_ref().and_then(|pack| pack.catalog.as_ref());
        let mut armor = false;
        for (catalog, built_in) in pack
            .map(|catalog| (catalog, false))
            .into_iter()
            .chain(self.catalog.as_ref().map(|catalog| (catalog, true)))
        {
            for binding in catalog.bindings_for(identifier) {
                match self.effective_category(identifier, binding.category) {
                    EquipmentCategory::Armor { .. } | EquipmentCategory::ArmorAndHeld { .. } => {
                        armor = true;
                    }
                    EquipmentCategory::Elytra if built_in => reach = reach.max(BUILT_IN_WING_REACH),
                    _ => return fixed(f32::INFINITY),
                }
            }
        }
        if !armor {
            return fixed(reach);
        }
        match self.armor_reaches(identifier) {
            None => fixed(f32::INFINITY),
            armor => WornReach {
                fixed: reach,
                armor,
            },
        }
    }

    /// The item's armor models, measured once per installed pack.
    fn armor_reaches(&mut self, identifier: &str) -> BoneReaches {
        if let Some(measured) = self.worn.reaches.get(identifier) {
            return measured.clone();
        }
        let measured = self.measure_armor(identifier);
        self.worn
            .reaches
            .insert(identifier.into(), measured.clone());
        measured
    }

    /// Measures every model the item's armor definitions can draw, resolving names as drawing does.
    fn measure_armor(&self, identifier: &str) -> BoneReaches {
        let mut models = BTreeSet::new();
        if let Some(pack) = &self.pack
            && let Some(catalog) = &pack.catalog
        {
            for binding in catalog.bindings_for(identifier) {
                // Only pack armor draws with its authored depth test.
                if pack
                    .assets
                    .attachable_rig_binding(binding.attachable_identifier())
                    .is_some_and(|rig| pack.assets.may_draw_behind_terrain(rig))
                {
                    return None;
                }
                models.extend(model_names(&pack.assets, binding).map(|name| (true, name)));
            }
        }
        if let Some(catalog) = &self.catalog {
            for binding in catalog.bindings_for(identifier) {
                models.extend(model_names(&self.assets, binding).map(|name| (false, name)));
            }
            // A definition naming an external model family draws that family's own variants.
            let families: BTreeSet<&str> = models
                .iter()
                .flat_map(|(_, name)| self.worn.external_armor.items(name))
                .map(AsRef::as_ref)
                .collect();
            for item in families {
                for binding in catalog.bindings_for(item) {
                    models.extend(model_names(&self.assets, binding).map(|name| (false, name)));
                }
            }
        }
        let mut reaches = BTreeMap::<Box<str>, f32>::new();
        for (from_pack, name) in models {
            let canonical = canonical_armor_geometry_identifier(name);
            let pack = self.pack.as_ref().filter(|_| from_pack);
            let found = pack
                .map(|pack| &pack.assets)
                .into_iter()
                .chain([&self.assets])
                .find_map(|assets| {
                    let index = find_geometry_index(assets, name)
                        .or_else(|| find_geometry_index(assets, canonical))?;
                    Some((assets, index))
                });
            // A model absent from both catalogs, or without vertices, never draws.
            let Some((names, mesh)) = found.and_then(|(assets, index)| {
                let mesh = render_model::equipment_geometry(
                    assets,
                    index as usize,
                    equipment_rig_id(index),
                )?;
                Some((geometry_bone_names(assets, index as usize)?, mesh))
            }) else {
                continue;
            };
            for (name, reach) in names.into_iter().zip(mesh.bone_reaches()) {
                if reach > 0.0 {
                    let known = reaches.entry(name).or_default();
                    *known = known.max(reach);
                }
            }
        }
        Some(reaches.into_iter().collect())
    }

    /// The box holding every block model `item` can be held as; `None` for a plain item.
    fn block_bounds(&self, item: &WornItem) -> Option<[[f32; 3]; 2]> {
        let model = |vertices: Option<&[render_model::ActorRigVertex]>| {
            vertices
                .into_iter()
                .flatten()
                .map(|vertex| [vertex.position; 2])
                .fold(BLOCK_BOUNDS, join)
        };
        let session = self
            .session_held_block(
                &item.identifier,
                item.metadata,
                item.variant.block_runtime_id,
            )
            .map(|(index, ..)| model(self.session_block_model(index)));
        let (identifier, _) = super::session::worn_visual_identity(item);
        let entity = HeldBlockEntity::from_item(identifier)
            .and_then(|kind| self.block_entities.held.models.get(&kind))
            .and_then(|(rig, ..)| {
                let mut models = self.block_entities.held.geometries.iter();
                models.find(|geometry| geometry.id == *rig)
            })
            .map(|geometry| {
                geometry
                    .vertices
                    .iter()
                    .map(|vertex| {
                        let pivot = geometry.bone_pivots[vertex.bone_index as usize];
                        let offset: [f32; 3] =
                            std::array::from_fn(|axis| vertex.position[axis] - pivot[axis]);
                        [offset; 2]
                    })
                    .fold(BLOCK_BOUNDS, join)
            });
        let placed = self
            .held_block_visual(item.kind)
            .map(|visual| model(self.block_model(visual)));
        [session, entity, placed].into_iter().flatten().reduce(join)
    }
}

/// The smallest box holding both boxes.
fn join(a: [[f32; 3]; 2], b: [[f32; 3]; 2]) -> [[f32; 3]; 2] {
    [
        std::array::from_fn(|axis| a[0][axis].min(b[0][axis])),
        std::array::from_fn(|axis| a[1][axis].max(b[1][axis])),
    ]
}

/// Translation and scale that can accumulate along any one chain. Rotations preserve length.
struct MotionExtent {
    translation: f32,
    scale: f32,
    geometry: u32,
}

impl MotionExtent {
    /// A single-state controller without transitions can only apply its listed clips once.
    fn include(
        &mut self,
        assets: &RuntimeEntityAssets,
        choice: &assets::EntityRigGeometryBinding,
    ) -> Option<()> {
        for entry in &assets.rig_animations()[choice.first_animation as usize..]
            [..usize::from(choice.animation_count)]
        {
            self.clip(assets, entry.clip, entry.weight)?;
        }
        for entry in &assets.rig_controllers()[choice.first_controller as usize..]
            [..usize::from(choice.controller_count)]
        {
            let controller = &assets.controllers()[entry.controller as usize];
            let state = &assets.controller_states()[controller.first_state as usize];
            if entry.weight.is_some() || controller.state_count != 1 || state.transition_count != 0
            {
                return None;
            }
            for animation in &assets.controller_animations()[state.first_animation as usize..]
                [..usize::from(state.animation_count)]
            {
                let assets::EntityControllerAnimationTarget::Clip(clip) = animation.target else {
                    return None;
                };
                self.clip(assets, clip, animation.weight)?;
            }
        }
        Some(())
    }

    /// Only constant displacements and scales contribute a known maximum.
    fn clip(
        &mut self,
        assets: &RuntimeEntityAssets,
        index: u32,
        weight: Option<u32>,
    ) -> Option<()> {
        use assets::EntityAnimationProperty as Property;
        if weight.is_some() {
            return None;
        }
        let symbol = assets.animation_clips()[index as usize].symbol;
        let index = assets
            .clip_for_geometry(symbol, self.geometry)
            .unwrap_or(index);
        let clip = &assets.animation_clips()[index as usize];
        for channel in &assets.animation_channels()[clip.first_channel as usize..]
            [..clip.channel_count as usize]
        {
            if channel.property == Property::Rotation {
                continue;
            }
            if channel.keyframe_count != 1 {
                return None;
            }
            let key = &assets.animation_keyframes()[channel.first_keyframe as usize];
            let mut values = key.value.map(|v| v.get().abs());
            for (axis, expression) in key.expressions.into_iter().enumerate() {
                if let Some(index) = expression {
                    values[axis] = literal_limit(assets, index)?;
                }
            }
            let value = Vec3::from_array(values);
            match channel.property {
                Property::Translation => self.translation += value.length() / 16.0,
                Property::Scale => self.scale *= value.max_element().max(1.0),
                Property::Rotation => unreachable!(),
            }
        }
        Some(())
    }
}

/// A branch can choose a literal. Variables are safe only when consumed as conditions.
fn literal_limit(assets: &RuntimeEntityAssets, index: u32) -> Option<f32> {
    use assets::MolangOp;
    let expression = &assets.molang_expressions()[index as usize];
    let mut limit = 0.0_f32;
    let ops =
        &assets.molang_ops()[expression.first_op as usize..][..usize::from(expression.op_count)];
    for (pc, op) in ops.iter().enumerate() {
        match *op {
            MolangOp::Push(value) => limit = limit.max(value.get().abs()),
            MolangOp::LoadVariable(_)
                if matches!(
                    ops.get(pc + 1),
                    Some(MolangOp::JumpIfFalse(_) | MolangOp::JumpIfTrue(_) | MolangOp::Truthy)
                ) => {}
            MolangOp::Negate
            | MolangOp::Jump(_)
            | MolangOp::JumpIfFalse(_)
            | MolangOp::JumpIfTrue(_)
            | MolangOp::Return
            | MolangOp::Truthy => limit = limit.max(1.0),
            _ => return None,
        }
    }
    Some(limit)
}

/// The maximum chain of pivot offsets and farthest vertex from a pivot, in blocks.
fn held_model(pack: &pack::PackEquipment, index: usize, geometry: u32) -> Option<(f32, f32)> {
    let assets = &pack.assets;
    let bones = render_model::resolve_geometry_bones(assets, geometry as usize).ok()?;
    let mut offset = 0.0_f32;
    let mut raster = false;
    let pivot = |bone: &assets::EntityGeometryBone| {
        Vec3::from_array(bone.pivot.map_or([0.0; 3], |p| p.map(|v| v.get())))
    };
    for bone in &bones {
        let parent = match &bone.parent {
            Some(name) => pivot(
                bones
                    .iter()
                    .find(|other| other.name.eq_ignore_ascii_case(name))?,
            ),
            None => Vec3::ZERO,
        };
        let delta = pivot(bone) - parent;
        let mut distance = delta.length();
        if bone.binding.is_some() && bone.parent.is_none() {
            distance = distance
                .max((delta - Vec3::Y * assets::gui_item::SHIELD_MODEL_PART_HEIGHT).length());
        }
        offset += distance / 16.0;
        raster |= !bone.texture_meshes.is_empty();
    }
    let id = equipment_rig_id(geometry);
    if !raster {
        let mesh = render_model::equipment_geometry(assets, geometry as usize, id)?;
        return Some((offset, mesh_reach(&mesh)));
    }
    // Extrusion depth and occupied pixels depend on the selected artwork.
    let data = assets.render_data();
    let mut textures = BTreeSet::new();
    for layer in assets.render_layers(index) {
        for slot in &data.slots[layer.first_slot as usize..][..usize::from(layer.slot_count)] {
            for candidate in &data.candidates[slot.first_candidate as usize..]
                [..usize::from(slot.candidate_count)]
            {
                let path = &assets.sources()[candidate.source as usize].path;
                let name = path
                    .strip_suffix(".png")
                    .or_else(|| path.strip_suffix(".tga"))
                    .unwrap_or(path);
                textures.insert(pack.texture_locations.get(name)?.texture_index);
            }
        }
    }
    if textures.is_empty() {
        return None;
    }
    let mut radius = 0.0_f32;
    for texture in textures {
        let mesh = render_model::attachable_geometry(
            assets,
            geometry as usize,
            id,
            pack.catalog.as_ref()?.textures().get(texture)?,
        )
        .ok()?;
        radius = radius.max(mesh_reach(&mesh));
    }
    Some((offset, radius))
}
