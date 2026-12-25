//! Attachables evaluated on the captured actor: held items for live controls, and a worn elytra's
//! wings for every draw of that actor. Standalone previews retain static models.
use super::{
    super::UiPresentationRuntime,
    live_player::{LivePlayer, ModelGeometry},
};
use actor_animation::{
    ActorRigSnapshot, AttachableAnimationInput, AttachableRigSnapshot, RenderTextureLayer,
    attachment::{OwnerSkeleton, compose_parent, parent_for_root},
};
use assets::{RuntimeEntityAssets, RuntimeEquipmentCatalog};
use render_model::{ActorRigGeometry, EntityRigId, UiTexturePage};
use std::sync::Arc;
use ui::IconRef;

#[derive(Default)]
pub(in super::super) struct LiveEquipment {
    pub(in super::super) input: Option<AttachableAnimationInput<'static>>,
    /// A successful inactive draw suppresses the ordinary preview fallback.
    pub(super) hands: [Option<Vec<EquipmentLayer>>; 2],
    /// Wings of the worn elytra, on the captured body bone.
    pub(super) elytra: Vec<EquipmentLayer>,
    pub(in super::super) pages: Vec<UiTexturePage>,
}

pub(super) struct EquipmentLayer {
    key: ([u8; 32], u32, Box<str>),
    page: UiTexturePage,
    pub(super) model: ModelGeometry,
    pub(super) layer: RenderTextureLayer,
    pub(super) icon: IconRef,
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
    /// Poses one evaluated layer on the owner's bones and places its texture, reusing the geometry
    /// and page a `previous` layer drew it with. `None` when the layer cannot draw.
    fn layer(
        &mut self,
        assets: &RuntimeEntityAssets,
        evaluated: &AttachableRigSnapshot<'_>,
        layer: &RenderTextureLayer,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        glint: bool,
        previous: &[EquipmentLayer],
    ) -> Option<EquipmentLayer> {
        let geometry = layer.geometry.unwrap_or(evaluated.geometry);
        let path = assets.sources().get(layer.source as usize)?.path.as_ref();
        let texture_id = path
            .strip_suffix(".png")
            .or_else(|| path.strip_suffix(".tga"))
            .unwrap_or(path);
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
                color_mask: None,
                glint,
            },
            page,
            model,
            layer: layer.clone(),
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
    /// Evaluates selected held and elytra definitions with UI queries and the captured actor's
    /// bones.
    pub(super) fn capture_live_equipment(
        &mut self,
        local: Option<client_world::ui_read::LocalPlayerUi<'_>>,
    ) {
        let previous = std::mem::take(&mut self.gui_models.live_equipment.hands);
        let previous_elytra = std::mem::take(&mut self.gui_models.live_equipment.elytra);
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
        // Placed first, so changing held artwork never moves the wings' page.
        let elytra = local
            .and_then(|local| {
                let gear = &self.preview.player_preview_gear;
                let worn = gear.elytra.as_ref()?;
                let actor = local.actor()?;
                let rig = ActorRigSnapshot {
                    render: &[],
                    ..local.ui_rig()?
                };
                let glint = gear.armor_glint[assets::ArmorSlot::Chestplate as usize];
                let enchantment = [(
                    assets::entity::EngineVariable::IsEnchanted.name(),
                    f32::from(glint),
                )];
                let input = AttachableAnimationInput {
                    first_person: false,
                    is_in_ui: true,
                    is_paperdoll: false,
                    is_local_player: true,
                    worn: true,
                    worn_slot: assets::ArmorSlot::Chestplate as u8,
                    owner_main_hand: hands[0].as_ref().map(|item| item.identifier.as_ref()),
                    owner_off_hand: hands[1].as_ref().map(|item| item.identifier.as_ref()),
                    owner_variables: &enchantment,
                    ..self.gui_models.live_equipment.input.unwrap_or_default()
                };
                let selection = &mut self.preview.preview_equipment_selection;
                let assets = selection.entities(worn.from_pack)?;
                let evaluated =
                    selection.evaluate(worn.from_pack, &worn.attachable, actor, &rig, input)?;
                // Later texture slots are samplers of the first slot's draw.
                let layers = evaluated
                    .render
                    .iter()
                    .filter(|layer| layer.texture_slot == 0);
                let draws: Vec<_> = layers
                    .filter_map(|layer| {
                        let mut draw = capture.layer(
                            &assets,
                            &evaluated,
                            layer,
                            &rig,
                            input,
                            glint,
                            &previous_elytra,
                        )?;
                        let layer = &mut draw.layer;
                        if layer.material_state.is_none() || layer.render_state.is_none() {
                            use assets::entity::material;
                            layer.material_state = Some(material::ELYTRA_MATERIAL_STATE);
                            layer.render_state = Some(material::UNAUTHORED_RENDER_STATE);
                        }
                        layer.overlay = capture.live.overlay_color;
                        Some(draw)
                    })
                    .collect();
                Some(draws)
            })
            .unwrap_or_default();
        let mut draws = std::array::from_fn(|hand| {
            let item = hands[hand].as_ref()?;
            let local = local?;
            let actor = local.actor()?;
            // The preview draws only the body, so roots bind to and follow its bones alone.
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
            let inactive = evaluated.render.is_empty();
            let glint = item.glint.unwrap_or(false);
            let previous = previous[hand].as_deref().unwrap_or_default();
            let draws: Vec<_> = evaluated
                .render
                .iter()
                .filter_map(|layer| {
                    capture.layer(&assets, &evaluated, layer, &rig, input, glint, previous)
                })
                .collect();
            (inactive || !draws.is_empty()).then_some(draws)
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
            self.gui_models.live_equipment.pages.clear();
            self.gui_models.live_equipment.elytra.clear();
            for hand in &mut self.gui_models.live_equipment.hands {
                if hand.as_ref().is_some_and(|layers| !layers.is_empty()) {
                    *hand = None;
                }
            }
        }
    }
}
