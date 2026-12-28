//! The HUD and live controls pose held items on the captured actor. Every view of that actor
//! draws its worn models. Standalone previews retain static models.
use super::{
    super::{
        UiPresentationRuntime,
        player_preview::{
            PreviewEquipment, equipment::PreviewWornModel, selection::EquipmentSelection,
        },
    },
    live_player::{LivePlayer, ModelGeometry},
};
use actor_animation::{
    ActorRigSnapshot, AttachableAnimationInput, AttachableRigSnapshot, BoneTransform,
    RenderTextureLayer,
    attachment::{OwnerSkeleton, compose_parent, parent_for_root},
};
use assets::{
    RuntimeEntityAssets, RuntimeEquipmentCatalog,
    entity::{EngineVariable, material},
};
use render_model::{ActorRigGeometry, EntityRigId, RenderBoneTransform, UiTexturePage};
use std::sync::Arc;
use ui::IconRef;

#[derive(Default)]
pub(in super::super) struct LiveEquipment {
    pub(in super::super) input: Option<AttachableAnimationInput<'static>>,
    /// A successful inactive draw suppresses the ordinary preview fallback.
    pub(super) hands: [Option<Vec<EquipmentLayer>>; 2],
    /// Wings of the worn elytra, on the captured body bone.
    pub(super) elytra: Vec<EquipmentLayer>,
    /// Each armor slot's own model; `None` leaves the slot to the armor boxes.
    pub(super) armor: [Option<Vec<EquipmentLayer>>; 4],
    pub(in super::super) pages: Vec<UiTexturePage>,
}

pub(super) struct EquipmentLayer {
    key: ([u8; 32], u32, Box<str>),
    page: UiTexturePage,
    pub(super) model: ModelGeometry,
    pub(super) layer: RenderTextureLayer,
    pub(super) icon: IconRef,
    /// Bones of worn armor that turn with the captured head.
    pub(super) head_bones: Vec<bool>,
}

/// The catalogs, captured actor and texture pages every attachable of one frame shares.
struct Capture<'a> {
    base: Option<&'a RuntimeEquipmentCatalog>,
    pack: Option<&'a RuntimeEquipmentCatalog>,
    live: &'a LivePlayer,
    /// Catalog index of the first of `pages`.
    first: usize,
    growth: usize,
    pages: Vec<UiTexturePage>,
}

impl Capture<'_> {
    /// Evaluates the attachable `gear` wears in armor `slot`. Wings draw every controller layer
    /// that has artwork; armor draws its first, as in the world, and nothing when no controller
    /// passes. `None` when the attachable cannot be evaluated or its layer cannot draw.
    fn worn(
        &mut self,
        selection: &mut EquipmentSelection,
        model: &PreviewWornModel,
        slot: usize,
        wings: bool,
        local: client_world::ui_read::LocalPlayerUi<'_>,
        gear: &PreviewEquipment,
        input: AttachableAnimationInput<'_>,
        previous: &[EquipmentLayer],
    ) -> Option<Vec<EquipmentLayer>> {
        let actor = local.actor()?;
        let rig = ActorRigSnapshot {
            render: &[],
            ..local.ui_rig()?
        };
        let glint = gear.armor_glint[slot];
        let variables = [
            (EngineVariable::IsEnchanted.name(), f32::from(glint)),
            (
                EngineVariable::HasTrim.name(),
                f32::from(model.trimmed.is_some()),
            ),
        ];
        let [main_hand, off_hand] = gear
            .hands
            .each_ref()
            .map(|hand| hand.as_ref().map(|item| &*item.identifier));
        let input = AttachableAnimationInput {
            first_person: false,
            is_in_ui: true,
            is_paperdoll: false,
            is_local_player: true,
            worn: true,
            worn_slot: slot as u8,
            owner_main_hand: main_hand,
            owner_off_hand: off_hand,
            owner_variables: &variables,
            ..input
        };
        let assets = selection.entities(model.from_pack)?;
        let evaluated =
            selection.evaluate(model.from_pack, &model.attachable, actor, &rig, input)?;
        let armor = (!wings).then_some(model);
        // Later texture slots are samplers of the first slot's draw.
        let mut draws = evaluated
            .render
            .iter()
            .filter(|layer| layer.texture_slot == 0)
            .take(if wings { usize::MAX } else { 1 })
            .map(|layer| {
                self.layer(
                    &assets, &evaluated, layer, &rig, input, glint, armor, previous,
                )
            })
            .filter(|draw| armor.is_some() || draw.is_some())
            .collect::<Option<Vec<_>>>()?;
        for draw in &mut draws {
            let layer = &mut draw.layer;
            let allows_overlay = render_model::ActorMaterial {
                kind: layer.material,
                state: layer.material_state,
                ..Default::default()
            }
            .allows_overlay();
            if layer.material_state.is_none() || layer.render_state.is_none() {
                layer.material_state = Some(material::ELYTRA_MATERIAL_STATE);
                layer.render_state = Some(material::UNAUTHORED_RENDER_STATE);
            }
            // Armor keeps an overlay its controller authored.
            if !allows_overlay {
                layer.overlay = [0.0; 4];
            } else if wings || layer.overlay[3] == 0.0 {
                layer.overlay = self.live.overlay_color;
            }
        }
        Some(draws)
    }

    /// Places worn armor's bones as the world does and marks those turning with the head. A bone
    /// the body also has copies the body's unless the piece is `slotless`, any other hangs from
    /// its root's owner bone, and one whose owner bone is missing hides.
    fn armor_pose(
        &self,
        evaluated: &AttachableRigSnapshot<'_>,
        geometry: u32,
        pose: &[BoneTransform],
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        scale: [f32; 3],
        slotless: bool,
    ) -> (Vec<RenderBoneTransform>, Vec<bool>) {
        const HIDDEN: RenderBoneTransform = RenderBoneTransform {
            rotation: [0.0, 0.0, 0.0, 1.0],
            translation_scale: [0.0; 4],
            axis_scale: render_model::UNIT_AXIS_SCALE,
        };
        let bones = &self.live.bones;
        let owner = OwnerSkeleton::body(bones, bones, rig.bone_names);
        pose.iter()
            .enumerate()
            .map(|(index, local)| {
                let root = evaluated.bone_parent(geometry, index);
                let body = if slotless {
                    None
                } else {
                    evaluated.body_bone(geometry, index, owner)
                };
                let placed = match body {
                    Some(body) => bones.get(body).copied(),
                    None => root
                        .and_then(|root| parent_for_root(owner, input, root, scale))
                        .and_then(|parent| compose_parent(parent, *local)),
                };
                let followed = body.or_else(|| {
                    let name = root?.owner_bone(input)?;
                    rig.bone_names
                        .iter()
                        .position(|bone| bone.eq_ignore_ascii_case(name))
                });
                let turns = followed.and_then(|bone| self.live.head_bones.get(bone).copied());
                (placed.unwrap_or(HIDDEN), turns.unwrap_or(false))
            })
            .unzip()
    }

    /// Poses one evaluated layer on the owner's bones and places its texture, reusing the geometry
    /// and page a `previous` layer drew it with. `armor` is the worn piece the layer belongs to,
    /// if it is one. `None` when the layer cannot draw.
    fn layer(
        &mut self,
        assets: &RuntimeEntityAssets,
        evaluated: &AttachableRigSnapshot<'_>,
        layer: &RenderTextureLayer,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        glint: bool,
        armor: Option<&PreviewWornModel>,
        previous: &[EquipmentLayer],
    ) -> Option<EquipmentLayer> {
        let geometry = layer.geometry.unwrap_or(evaluated.geometry);
        let path = assets.sources().get(layer.source as usize)?.path.as_ref();
        let texture_id = path
            .strip_suffix(".png")
            .or_else(|| path.strip_suffix(".tga"))
            .unwrap_or(path);
        // A trim replaces the texture its controller would have named with the piece's own.
        let texture_id = armor
            .and_then(|armor| armor.trimmed.as_deref())
            .filter(|_| layer.trimmed)
            .unwrap_or(texture_id);
        let texture = self
            .pack
            .and_then(|catalog| catalog.texture(texture_id))
            .or_else(|| self.base.and_then(|catalog| catalog.texture(texture_id)))?;
        let key = (
            assets.source_manifest_sha256(),
            geometry,
            texture.identifier.clone(),
        );
        let cached = previous.iter().find(|draw| draw.key == key);
        let geometry_source: ActorRigGeometry = cached
            .and_then(|draw| draw.model.geometry.clone())
            .or_else(|| {
                render_model::attachable_geometry(
                    assets,
                    geometry as usize,
                    EntityRigId(rig.rig.0),
                    texture,
                )
                .ok()
            })?;
        let pose = if layer.pose.is_empty() {
            evaluated.pose
        } else {
            &layer.pose
        };
        let scale = evaluated
            .axis_scale
            .map(|axis| axis * evaluated.scale * input.main_hand_scale());
        let (pose, head_bones) = if let Some(armor) = armor {
            self.armor_pose(evaluated, geometry, pose, rig, input, scale, armor.slotless)
        } else {
            let bones = &self.live.bones;
            let pose = pose
                .iter()
                .enumerate()
                .map(|(index, bone)| {
                    compose_parent(
                        parent_for_root(
                            OwnerSkeleton::body(bones, bones, rig.bone_names),
                            input,
                            evaluated.bone_parent(geometry, index)?,
                            scale,
                        )?,
                        *bone,
                    )
                })
                .collect::<Option<Vec<_>>>()?;
            (pose, Vec::new())
        };
        let mut model = ModelGeometry::default();
        model.capture(&geometry_source, &pose, self.live.frame);
        model.geometry.as_ref()?;
        let page = cached.map(|draw| draw.page.clone()).or_else(|| {
            UiTexturePage::owned(
                [texture.width.into(), texture.height.into()],
                Arc::clone(&texture.rgba8),
            )
            .ok()
        })?;
        Some(EquipmentLayer {
            key,
            icon: IconRef {
                page: self.place(&page)?,
                uv: [0, 0, texture.width, texture.height],
                color_mask: armor.and_then(|armor| armor.tint),
                glint,
            },
            page,
            model,
            layer: layer.clone(),
            head_bones,
        })
    }

    /// Catalog index of `page`, admitting it once within the page and byte budgets.
    fn place(&mut self, page: &UiTexturePage) -> Option<u16> {
        let index = self
            .pages
            .iter()
            .position(|old| old == page)
            .unwrap_or(self.pages.len());
        if self.first + index >= render_model::MAX_UI_TEXTURE_PAGES as usize {
            return None;
        }
        if index == self.pages.len() {
            let growth = self.growth + render_model::ui_native_sheet_growth(page.byte_len());
            if growth > render_model::MAX_UI_NATIVE_SHEET_BYTES {
                return None;
            }
            self.growth = growth;
            self.pages.push(page.clone());
        }
        Some((self.first + index) as u16)
    }
}

impl UiPresentationRuntime {
    /// Evaluates selected held and worn definitions with UI queries and the captured actor's
    /// bones.
    pub(super) fn capture_live_equipment(
        &mut self,
        local: Option<client_world::ui_read::LocalPlayerUi<'_>>,
    ) {
        let previous = std::mem::take(&mut self.gui_models.live_equipment.hands);
        let previous_elytra = std::mem::take(&mut self.gui_models.live_equipment.elytra);
        let previous_armor = std::mem::take(&mut self.gui_models.live_equipment.armor);
        let first = self.images.textures.dynamic_start()
            + render_model::UI_SELECTED_MODEL_PAGE_OFFSET
            + self.gui_models.player_layers.pages.len();
        let growth: usize = self
            .gui_models
            .player_layers
            .pages
            .iter()
            .map(|page| render_model::ui_native_sheet_growth(page.byte_len()))
            .sum();
        let hands = &self.preview.player_preview_gear.hands;
        let base = self.preview.equipment_catalog.as_deref();
        let pack = self.gui_models.pack_equipment.source.as_deref();
        let mut capture = Capture {
            base,
            pack,
            live: &self.gui_models.live_player,
            first,
            growth,
            pages: Vec::new(),
        };
        let gear = &self.preview.player_preview_gear;
        let input = self.gui_models.live_equipment.input.unwrap_or_default();
        let mut worn =
            |slot: usize, model: &PreviewWornModel, wings: bool, previous: &[EquipmentLayer]| {
                let selection = &mut self.preview.preview_equipment_selection;
                capture.worn(selection, model, slot, wings, local?, gear, input, previous)
            };
        // Placed first, so changing held artwork never moves the worn pages.
        let chest = assets::ArmorSlot::Chestplate as usize;
        let elytra = gear
            .elytra
            .as_ref()
            .and_then(|model| worn(chest, model, true, &previous_elytra))
            .unwrap_or_default();
        let armor = std::array::from_fn(|slot| {
            let previous = previous_armor[slot].as_deref().unwrap_or_default();
            worn(slot, gear.models[slot].as_ref()?, false, previous)
        });
        let mut draws = std::array::from_fn(|hand| {
            let item = hands[hand].as_ref()?;
            let local = local?;
            let actor = local.actor()?;
            // Bind to the player's posed skeleton, independent of additional controller models.
            let rig = ActorRigSnapshot {
                render: &[],
                ..local.ui_rig()?
            };
            let enchantment = [(
                assets::entity::EngineVariable::IsEnchanted.name(),
                f32::from(item.glint.unwrap_or(false)),
            )];
            let input = AttachableAnimationInput {
                first_person: false,
                is_in_ui: true,
                is_paperdoll: false,
                is_local_player: true,
                off_hand: hand == 1,
                held_item_scale: rig.held_item_scale,
                owner_main_hand: hands[0].as_ref().map(|item| item.identifier.as_ref()),
                owner_off_hand: hands[1].as_ref().map(|item| item.identifier.as_ref()),
                owner_variables: &enchantment,
                ..self
                    .gui_models
                    .live_equipment
                    .input
                    .unwrap_or_default()
                    .for_hand(hand == 1)
            };
            let mut budget = actor_animation::MAX_MOLANG_OPS_PER_ACTOR_TICK;
            let selected = self.preview.preview_equipment_selection.binding(
                base,
                pack,
                &item.identifier,
                item.glint.unwrap_or(false),
                Some(super::super::player_preview::PreviewEquipmentOwner { actor, rig, input }),
                None,
                &mut budget,
            )?;
            if selected.from_pack && !self.preview.player_preview_gear.show_custom_item_models {
                return None;
            }
            // A held helmet draws as its item, not as the armor it would be when worn. A
            // declared wearable slot makes the model armor, as it does in the world.
            let wearable = self.gui_models.trim_icons.wearable_slot(&item.identifier);
            if !selected
                .binding
                .category
                .with_wearable_slot(wearable)
                .draws_in_hand()
            {
                return None;
            }
            let assets = self
                .preview
                .preview_equipment_selection
                .entities(selected.from_pack)?;
            assets.attachable_rig_binding(selected.binding.attachable_identifier())?;
            let evaluated = self.preview.preview_equipment_selection.evaluate(
                selected.from_pack,
                selected.binding.attachable_identifier(),
                actor,
                &rig,
                input,
            )?;
            if evaluated.hides_model(assets.geometries()) {
                return Some(Vec::new());
            }
            let glint = item.glint.unwrap_or(false);
            let previous = previous[hand].as_deref().unwrap_or_default();
            let draws: Vec<_> = evaluated
                .render
                .iter()
                .filter(|layer| layer.texture_slot == 0)
                .filter_map(|layer| {
                    capture.layer(
                        &assets, &evaluated, layer, &rig, input, glint, None, previous,
                    )
                })
                .collect();
            (!draws.is_empty()).then_some(draws)
        });
        let pages = capture.pages;
        for (hand, layers) in draws.iter_mut().enumerate() {
            let Some(pattern) = hands[hand]
                .as_ref()
                .and_then(|item| item.shield_pattern.as_deref())
            else {
                continue;
            };
            for draw in layers.iter_mut().flatten() {
                let texture = pack
                    .and_then(|catalog| catalog.texture(&draw.key.2))
                    .or_else(|| base.and_then(|catalog| catalog.texture(&draw.key.2)));
                if let Some(icon) =
                    texture.and_then(|texture| self.shield_texture(pattern, texture))
                {
                    draw.icon = icon.with_glint(draw.icon.glint);
                }
            }
        }
        self.gui_models.live_equipment.hands = draws;
        self.gui_models.live_equipment.elytra = elytra;
        self.gui_models.live_equipment.armor = armor;
        if self.gui_models.live_equipment.pages != pages {
            self.gui_models.live_equipment.pages = pages;
            self.rebuild_dynamic_textures();
        }
        self.publish_shield_icons();
        if !self
            .gui_models
            .live_equipment
            .pages
            .iter()
            .enumerate()
            .all(|(index, page)| self.images.textures.pages().get(first + index) == Some(page))
        {
            // A rejected page left here would fail every later rebuild too.
            let live = &mut self.gui_models.live_equipment;
            live.pages.clear();
            live.elytra.clear();
            for draws in live.hands.iter_mut().chain(&mut live.armor) {
                if draws.as_ref().is_some_and(|layers| !layers.is_empty()) {
                    *draws = None;
                }
            }
        }
    }
}
