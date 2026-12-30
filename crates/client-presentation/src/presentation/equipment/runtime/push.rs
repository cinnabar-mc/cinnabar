//! Per-category equipment layer builders for a drawn body.

use {
    super::{placement_cache::Placed, *},
    render_model::equipment::{
        BoneChannels, ItemDisplay, SpriteGrip, held_block_display_for_hand,
        held_sprite_display_for_hand,
    },
};

impl EquipmentRuntime {
    /// Literal placement shared by the single-bone draw and its reach measurement.
    pub(super) fn literal_channels(
        &self,
        identifier: &str,
        binding: &assets::EquipmentBinding,
        off_hand: bool,
    ) -> Option<BoneChannels> {
        match self.effective_category(identifier, binding.category) {
            EquipmentCategory::Held | EquipmentCategory::ArmorAndHeld { .. } => binding
                .third_person
                .literal()
                .map(|transform| BoneChannels {
                    translation: transform.translation.map(|value| value.get()),
                    rotation: transform.rotation.map(|value| value.get()),
                    scale: transform.scale.map(|value| value.get()),
                }),
            EquipmentCategory::Shield => {
                let pose = if off_hand {
                    "wield_third_person@off_hand"
                } else {
                    "wield_third_person@main_hand"
                };
                binding
                    .pose(pose)
                    .and_then(|pose| pose.bones.first())
                    .map(|bone| {
                        let channel = |value: Option<[assets::ItemDisplayScalar; 3]>, rest: f32| {
                            value.map_or([rest; 3], |value| value.map(|scalar| scalar.get()))
                        };
                        BoneChannels {
                            translation: channel(bone.translation, 0.0),
                            rotation: channel(bone.rotation, 0.0),
                            scale: channel(bone.scale, 1.0),
                        }
                    })
            }
            _ => None,
        }
    }

    /// Whether the selected item drew or explicitly hid itself. Only missing draws need a
    /// diagnostic after trying the ordinary mesh.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_held(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        layer: u8,
        bones: &BodyBones,
        source: Option<&pack::BindingSource>,
        (equipment, animation): (&ActorEquipmentInput, Option<EquipmentAnimation<'_>>),
        scale: f32,
        layers: &mut Vec<EquipmentPresentation>,
    ) -> bool {
        let before = layers.len();
        if !self.show_custom_item_models && source.is_some_and(|source| source.from_pack) {
            if let Some(grip) = equipment.java.filter(|_| layer == LAYER_MAIN_HAND) {
                self.push_java_held(body, item, bones, grip, scale, layers, true);
            } else {
                let hand = if layer == LAYER_OFF_HAND {
                    bones.left_item
                } else {
                    bones.right_item
                };
                self.push_icon_attached(body, item, layer, hand, scale, layers);
            }
            return layers.len() > before;
        }
        if let Some(source) = source {
            let binding = &source.catalog.bindings()[source.index];
            let authored = layer != LAYER_MAIN_HAND
                || equipment.java.is_none()
                || java::keep_authored_hand(&item.identifier, binding.category, source.from_pack);
            let literal = equipment.java.is_some() && binding.third_person.literal().is_some();
            if authored
                && (source.from_pack || !literal)
                && let Some(animation) = animation
            {
                match self.held_attachable_from_source(
                    body,
                    item,
                    source,
                    animation.owner,
                    animation.rig,
                    animation.held_input(equipment, layer == LAYER_OFF_HAND),
                    None,
                    literal,
                ) {
                    Ok(animated) => {
                        layers.push(animated.presentation);
                        layers.extend(animated.overlays);
                        return true;
                    }
                    Err(Undrawn::Hidden) => return true,
                    Err(Undrawn::Unavailable) => {}
                }
            }
            let hand = if layer == LAYER_OFF_HAND {
                bones.left_item
            } else {
                bones.right_item
            };
            if self.push_attachable(body, item, layer, hand, source, scale, layers) {
                return true;
            }
        }
        let java = equipment.java.filter(|_| layer == LAYER_MAIN_HAND);
        let hand = if java.is_some() {
            bones.right_arm
        } else if layer == LAYER_OFF_HAND {
            bones.left_item
        } else {
            bones.right_item
        };
        // Authored selections, staged artwork, block reloads and offset tables stay live.
        let sprite = source.is_none()
            && item.kind == HeldKind::Sprite
            && item.use_facts.held_placement == render_api::HeldItemPlacement::Retail;
        let dial = if sprite { self.dial_frame(item) } else { None };
        if sprite
            && let Some(index) = hand
            && let Some(draw) = self
                .poses
                .sprite(body, layer, index, (item, dial), java, scale)
        {
            layers.push(draw);
            return true;
        }
        if let Some(grip) = java {
            self.push_java_held(body, item, bones, grip, scale, layers, false);
        } else {
            self.push_attached(body, item, layer, hand, None, scale, layers);
        }
        if sprite
            && let Some(draw) = layers.get(before)
            && HeldBlockEntity::from_item(&item.identifier).is_none()
        {
            self.poses.remember_sprite((item, dial), java, scale, draw);
        }
        layers.len() > before
    }

    /// Draws a pack item's ordinary icon on an item bone, bypassing authored geometry.
    pub(super) fn push_icon_attached(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        layer: u8,
        bone: Option<usize>,
        scale: f32,
        layers: &mut Vec<EquipmentPresentation>,
    ) {
        let Some(hand) = bone else {
            return;
        };
        let Some((mesh, location, span)) = self.held_icon_mesh(item) else {
            return;
        };
        let display = self.held_sprite_display(item, layer == LAYER_OFF_HAND, scale, |runtime| {
            runtime.held_icon_dimensions(item)
        });
        let Some(poses) = self.poses.held_poses(body, layer, hand, display) else {
            return;
        };
        layers.push(held_glint(
            layer_presentation(body, layer, mesh, poses, location, 0),
            item,
            span,
        ));
    }

    /// A held item whose attachable ships its own single-bone geometry and a literal
    /// third-person placement (trident, shield). `false` when the item is not one, or its
    /// placement is Molang-driven (then the sprite/cube path draws it).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_attachable(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        layer: u8,
        hand: Option<usize>,
        source: &pack::BindingSource,
        scale: f32,
        layers: &mut Vec<EquipmentPresentation>,
    ) -> bool {
        let Some(hand) = hand else {
            return false;
        };
        let off_hand = layer == LAYER_OFF_HAND;
        let pack::BindingSource {
            ref catalog,
            from_pack,
            index,
            ..
        } = *source;
        let binding = &catalog.bindings()[index];
        let Some((_, _, location)) = self.draw_artwork(&binding.texture.identifier, source) else {
            return false;
        };
        let channels = self.literal_channels(&item.identifier, binding, off_hand);
        let Some(channels) = channels else {
            return false;
        };
        let Some(geometry) = self.armor_geometry_for(&binding.geometry.identifier, from_pack)
        else {
            return false;
        };
        // Only single-bone models are placed; a hierarchy needs its parent chain composed.
        let ([pivot], [has_binding_expression]) =
            (&geometry.pivots[..], &geometry.binding_expressions[..])
        else {
            return false;
        };
        let (Some(previous), Some(current)) = (
            body.input.previous_bones.get(hand),
            body.input.current_bones.get(hand),
        ) else {
            return false;
        };
        let (Some(previous), Some(current)) = (
            attachable::attach(
                scaled_parent(*previous, scale),
                *pivot,
                channels,
                *has_binding_expression,
            ),
            attachable::attach(
                scaled_parent(*current, scale),
                *pivot,
                channels,
                *has_binding_expression,
            ),
        ) else {
            return false;
        };
        let poses = self
            .poses
            .memo
            .share(body, layer, [&[previous], &[current]]);
        layers.push(attachable_glint(
            layer_presentation(body, layer, geometry.rig, poses, location, 0),
            item,
        ));
        true
    }

    /// The held item's generated mesh and artwork, whether it holds like a block (a cube, a
    /// block's template or a block-entity model, placed by the held-block display), and the UV
    /// span of its atlas region that the item glint covers. A server pack's icon replaces the
    /// vanilla one, as it does in the inventory, and a custom block item with a cube sheet is
    /// held as that cube. With `icon_fallback`, a block with no plain cube sheet takes its icon
    /// sprite instead.
    pub(super) fn held_mesh(
        &mut self,
        item: &WornItem,
        icon_fallback: bool,
    ) -> Option<(EntityRigId, ActorArtworkLocation, bool, [f32; 2])> {
        use crate::session_artwork::{ItemArtwork, item_artwork};
        item_artwork(self, |runtime, source| {
            let (index, key, placement, location) = match source {
                ItemArtwork::SessionCube => {
                    let (index, placement, location) =
                        runtime.session_held_block(&item.identifier)?;
                    (index, MeshKey::SessionBlock(index), placement, location)
                }
                ItemArtwork::SessionSprite => {
                    let (identifier, metadata) = runtime.session_icon_key(item);
                    let (index, placement, location) =
                        runtime.session_sprite(identifier, metadata)?;
                    (index, MeshKey::Session(index), placement, location)
                }
                ItemArtwork::StartupCube => {
                    if let Some(&(rig, location, span)) =
                        HeldBlockEntity::from_item(&item.identifier)
                            .and_then(|kind| runtime.block_entities.held.models.get(&kind))
                    {
                        return Some((rig, location, true, span));
                    }
                    let visual = runtime.held_block_visual(item.kind)?;
                    let (index, placement, location) = runtime.block_placement(visual)?;
                    (index, MeshKey::Block(visual), placement, location)
                }
                ItemArtwork::StartupSprite => {
                    match item.kind {
                        HeldKind::Other => return None,
                        HeldKind::Block(_) | HeldKind::RetainedBlock { .. } if !icon_fallback => {
                            return None;
                        }
                        _ => {}
                    }
                    let (index, placement, location) = runtime.held_icon_parts(item)?;
                    (index, MeshKey::Sprite(index), placement, location)
                }
            };
            let mesh = runtime.mesh_for(key, index, placement)?;
            let block = matches!(key, MeshKey::Block(_) | MeshKey::SessionBlock(_));
            let span = glint_span(placement.uv_rect(), block);
            Some((mesh, location, block, span))
        })
    }

    /// Resolves an ordinary icon even when the item also has a block or custom model route.
    pub(super) fn held_icon_mesh(
        &mut self,
        item: &WornItem,
    ) -> Option<(EntityRigId, ActorArtworkLocation, [f32; 2])> {
        let (identifier, metadata) = self.session_icon_key(item);
        if let Some((index, placement, location)) = self.session_sprite(identifier, metadata) {
            let mesh = self.mesh_for(MeshKey::Session(index), index, placement)?;
            return Some((mesh, location, glint_span(placement.uv_rect(), false)));
        }
        let (index, placement, location) = self.held_icon_parts(item)?;
        let mesh = self.mesh_for(MeshKey::Sprite(index), index, placement)?;
        Some((mesh, location, glint_span(placement.uv_rect(), false)))
    }

    /// Resolves an item's startup sprite and its admitted atlas placement together.
    fn held_icon_parts(&self, item: &WornItem) -> Option<(usize, Placement, ActorArtworkLocation)> {
        let index = self.held_icon_index(item)?;
        let placement = self.artwork.placements.get(index).copied().flatten()?;
        let location = self
            .artwork
            .atlas_locations
            .get(placement.layer)
            .copied()
            .flatten()?;
        Some((index, placement, location))
    }

    /// Third-person placement of a flat sprite on its item bone: its render offsets, or the retail
    /// grip. `scale` is the actor's held item scale. `dimensions` is the texel size of the sprite
    /// being drawn.
    pub(super) fn held_sprite_display(
        &self,
        item: &WornItem,
        off_hand: bool,
        scale: f32,
        dimensions: impl FnOnce(&Self) -> Option<[u16; 2]>,
    ) -> ItemDisplay {
        let placement = held_sprite_placement(item, false);
        let grip = SpriteGrip::from(item.grip);
        let side = if off_hand {
            render_api::HeldItemHandSide::Off
        } else {
            render_api::HeldItemHandSide::Main
        };
        let offset = (placement != render_api::HeldItemPlacement::Retail)
            .then(|| dimensions(self))
            .flatten()
            .and_then(|dimensions| {
                render_model::equipment::offset_held_display(
                    placement, grip, side, dimensions, scale,
                )
            });
        offset.unwrap_or_else(|| {
            let mut retail = held_sprite_display_for_hand(grip, off_hand);
            retail.scale *= scale;
            retail
        })
    }

    /// Texel size of the sprite `held_icon_mesh` draws for this item.
    pub(super) fn held_icon_dimensions(&self, item: &WornItem) -> Option<[u16; 2]> {
        let (identifier, metadata) = self.session_icon_key(item);
        let sprite = self
            .session_sprite(identifier, metadata)
            .and_then(|(index, _, _)| self.session_sprite_pixels(index))
            .or_else(|| {
                self.held_icon_index(item)
                    .and_then(|index| self.icons.sprites().get(index))
            })?;
        Some([sprite.width, sprite.height])
    }

    /// Texel size of the sprite `held_mesh_with_use` draws for the same input: the selected native
    /// frame when the item has native artwork.
    pub(super) fn held_mesh_dimensions(
        &self,
        item: &WornItem,
        input: actor_animation::AttachableAnimationInput<'_>,
    ) -> Option<[u16; 2]> {
        self.native_sprite_dimensions_with_use(item, input)
            .or_else(|| self.held_icon_dimensions(item))
    }

    /// A held or worn sprite/cube on `bone`, placed by `display` or the kind's held placement.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_attached(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        layer: u8,
        bone: Option<usize>,
        override_display: Option<ItemDisplay>,
        scale: f32,
        layers: &mut Vec<EquipmentPresentation>,
    ) {
        let Some(hand) = bone else {
            return;
        };
        let Some((mesh, location, block, span)) = self.held_mesh(item, override_display.is_none())
        else {
            return;
        };
        let display = match override_display {
            None if !block => {
                self.held_sprite_display(item, layer == LAYER_OFF_HAND, scale, |runtime| {
                    runtime.held_icon_dimensions(item)
                })
            }
            override_display => {
                let mut display = override_display
                    .unwrap_or_else(|| held_block_display_for_hand(layer == LAYER_OFF_HAND));
                display.scale *= scale;
                display
            }
        };
        let Some(poses) = self.poses.held_poses(body, layer, hand, display) else {
            return;
        };
        layers.push(held_glint(
            layer_presentation(body, layer, mesh, poses, location, 0),
            item,
            span,
        ));
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_armor(
        &mut self,
        body: &ActorRigSubmission,
        bones: &Arc<BodyBones>,
        body_geometry: u32,
        (slot, layer): (ArmorSlot, u8),
        item: &WornItem,
        source: pack::BindingSource,
        (equipment, animation, profile): (
            &ActorEquipmentInput,
            Option<EquipmentAnimation<'_>>,
            render_api::CombatVisuals,
        ),
        layers: &mut Vec<EquipmentPresentation>,
    ) {
        let pack::BindingSource {
            ref catalog,
            from_pack,
            index,
            ..
        } = source;
        let binding = &catalog.bindings()[index];
        // A custom item's `minecraft:wearable` slot names where its attachable is worn.
        let category = self.effective_category(&item.identifier, binding.category);
        if !matches!(
            category,
            EquipmentCategory::Armor { slot: admitted }
                | EquipmentCategory::ArmorAndHeld { slot: admitted }
                if admitted == slot
        ) {
            return;
        }
        let selected = match animation.map(|animation| {
            self.worn_render_on(
                item,
                slot,
                equipment,
                animation,
                from_pack,
                binding,
                body,
                (body_geometry, bones),
            )
        }) {
            Some(Ok(None)) => return,
            Some(Ok(selected)) => selected,
            _ => None,
        };
        let shows_trim =
            accepts_trim(item, binding) && selected.as_ref().is_none_or(|worn| worn.layer.trimmed);
        let cache_slot = (body.input.identity.runtime_id, layer);
        let selection = resolved::Selection::new(
            body,
            &source,
            selected
                .as_ref()
                .map(|draw| (draw.geometry, draw.layer.source, draw.layer.trimmed)),
        );
        let mut external = None;
        let (mesh, map) = if let Some(hit) =
            self.poses
                .resolved
                .armor(cache_slot, selection, bones, self.poses.memo.frame)
        {
            hit
        } else {
            let texture = selected
                .as_ref()
                .and_then(|selected| selected.texture(binding))
                .unwrap_or(&binding.texture.identifier);
            let Some((artwork, texture_index, location)) = self.draw_artwork(texture, &source)
            else {
                return;
            };
            let geometry_identifier = selected
                .as_ref()
                .and_then(types::WornRender::geometry)
                .unwrap_or(&binding.geometry.identifier);
            let direct = self.armor_geometry_for(geometry_identifier, from_pack);
            let cacheable = direct.is_some();
            external = if direct.is_none()
                && binding.geometry.resolution == EntityDependencyResolution::External
            {
                if let Some(animation) = animation {
                    match self.external_armor_model(
                        geometry_identifier,
                        (item, equipment, animation, slot),
                        body,
                        bones,
                    ) {
                        Ok(None) => return,
                        Ok(model) => model,
                        Err(()) => None,
                    }
                } else {
                    None
                }
            } else {
                None
            };
            let geometry = direct
                .map(|geometry| (geometry_identifier, geometry))
                .or_else(|| {
                    external
                        .as_ref()
                        .map(|model| (model.identifier.as_ref(), Arc::clone(&model.geometry)))
                })
                .or_else(|| {
                    if from_pack
                        || selected.is_some()
                        || !matches!(
                            binding.category,
                            EquipmentCategory::Armor { slot: admitted }
                                | EquipmentCategory::ArmorAndHeld { slot: admitted }
                                if admitted == slot
                        )
                        || binding.geometry.resolution != EntityDependencyResolution::External
                    {
                        return None;
                    }
                    // Native external models keep a static startup mesh without its owner scripts.
                    catalog
                        .bindings_for(&item.identifier)
                        .iter()
                        .rev()
                        .find_map(|fallback| {
                            self.armor_geometry_for(&fallback.geometry.identifier, false)
                                .map(|geometry| (fallback.geometry.identifier.as_ref(), geometry))
                        })
                });
            let Some((geometry_identifier, geometry)) = geometry else {
                // An external family may have no model for this owner. Keep its admitted startup draw.
                if from_pack
                    && let Some(index) = source.startup
                    && let Some(catalog) = self.catalog.as_ref().map(Arc::clone)
                {
                    self.push_armor(
                        body,
                        bones,
                        body_geometry,
                        (slot, layer),
                        item,
                        pack::BindingSource {
                            catalog,
                            from_pack: false,
                            index,
                            startup: Some(index),
                        },
                        (equipment, animation, profile),
                        layers,
                    );
                }
                return;
            };
            if selected.is_some()
                && geometry_identifier != binding.geometry.identifier.as_ref()
                && self.rigs.selected.insert(geometry.rig)
            {
                let assets = if from_pack {
                    &self.pack.as_ref().unwrap().assets
                } else {
                    &self.assets
                };
                if let Some(index) = find_geometry_index(assets, geometry_identifier)
                    && let Some(mesh) =
                        render_model::equipment_geometry(assets, index as usize, geometry.rig)
                {
                    self.pending.push(mesh);
                }
            }
            let geometry = bones
                .bends
                .then(|| self.folded_armor(&geometry))
                .flatten()
                .unwrap_or(geometry);
            let map = Arc::clone(
                self.worn
                    .armor_maps
                    .entry((body_geometry, geometry.rig))
                    .or_insert_with(|| geometry.on_body(&bones.names).into()),
            );
            let resolved = (
                resolved::Mesh {
                    rig: geometry.rig,
                    location,
                    artwork,
                    texture: texture_index,
                },
                map,
            );
            if cacheable {
                self.poses.resolved.remember_armor(
                    cache_slot,
                    selection,
                    bones,
                    &resolved,
                    self.poses.memo.frame,
                );
            }
            resolved
        };
        let tint = binding.color_mask_rgb(item.dye_rgb).map_or(0, pack_tint);
        let posed = selected
            .as_ref()
            .or_else(|| external.as_ref().and_then(|model| model.render.as_ref()));
        let poses = self.poses.armor_poses(body, layer, map, posed);
        let mut presentation =
            layer_presentation(body, layer, mesh.rig, poses, mesh.location, tint);
        let legacy = profile == render_api::CombatVisuals::Legacy112;
        if legacy {
            presentation.submission.material = presentation
                .submission
                .material
                .legacy_worn(item.has_glint());
        }
        // 1.12 gives stock armor one material; modern stock armor draws its controller's own.
        if (from_pack || !legacy)
            && let Some(selected) = selected
        {
            presentation.submission.material.glint = render_model::ActorGlint {
                profile,
                ..Default::default()
            };
            super::style::LayerStyle::from_layer(&selected.layer)
                .apply(&mut presentation.submission);
        }
        // Modern authored states mask through their own bit; stock leather authors none.
        let material = &mut presentation.submission.material;
        material.color_mask = binding.color_mask == assets::EquipmentColorMask::Dye
            && (legacy || material.state.is_none());
        if shows_trim {
            self.trims.remember_worn(
                presentation.submission.input.identity,
                trims::WornSource {
                    catalog: Arc::clone(catalog),
                    binding: index,
                    artwork: mesh.artwork,
                    texture: mesh.texture,
                },
            );
        }
        layers.push(presentation);
    }

    /// [`Self::worn_render_on`] for callers that hold only the body's bones.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn worn_render(
        &mut self,
        item: &WornItem,
        slot: ArmorSlot,
        equipment: &ActorEquipmentInput,
        animation: EquipmentAnimation<'_>,
        from_pack: bool,
        binding: &assets::EquipmentBinding,
        body: &ActorRigSubmission,
        bones: &Arc<BodyBones>,
    ) -> Result<Option<types::WornRender>, ()> {
        let (body_geometry, _) = self.body_bones_for(body.input.rig).ok_or(())?;
        self.worn_render_on(
            item,
            slot,
            equipment,
            animation,
            from_pack,
            binding,
            body,
            (body_geometry, bones),
        )
    }

    /// Returns selected worn artwork and shading; the binding supplies missing state.
    /// `body_geometry` keys the armor maps of the body that owns `bones`.
    #[allow(clippy::too_many_arguments)]
    fn worn_render_on(
        &mut self,
        item: &WornItem,
        slot: ArmorSlot,
        equipment: &ActorEquipmentInput,
        animation: EquipmentAnimation<'_>,
        from_pack: bool,
        binding: &assets::EquipmentBinding,
        body: &ActorRigSubmission,
        (body_geometry, bones): (u32, &Arc<BodyBones>),
    ) -> Result<Option<types::WornRender>, ()> {
        let variables = [
            (
                assets::entity::EngineVariable::IsEnchanted.name(),
                f32::from(item.has_glint()),
            ),
            (
                assets::entity::EngineVariable::HasTrim.name(),
                f32::from(accepts_trim(item, binding)),
            ),
        ];
        let mut input = animation.worn_input(equipment, slot, &variables);
        let (assets, runtime) = if from_pack {
            let pack = self.pack.as_mut().ok_or(())?;
            (Arc::clone(&pack.assets), &mut pack.attachables)
        } else {
            (Arc::clone(&self.assets), &mut self.attachables)
        };
        if let Some(index) = assets.attachable_rig_binding(binding.attachable_identifier())
            && let Some(clocks) = *self
                .worn
                .clocks
                .entry((from_pack, index))
                .or_insert_with(|| placement_cache::WornClocks::inspect(&assets, index))
        {
            clocks.apply(&mut input);
        }
        let evaluated = runtime
            .evaluate(
                binding.attachable_identifier(),
                animation.owner,
                animation.rig,
                input,
            )
            .ok_or(())?;
        let Some(layer) = evaluated
            .render
            .iter()
            .find(|layer| layer.texture_slot == 0)
        else {
            return Ok(None);
        };
        let geometry_index = layer.geometry.unwrap_or(evaluated.geometry);
        let local = if layer.pose.is_empty() {
            evaluated.pose
        } else {
            &layer.pose
        };
        let skeleton = if from_pack {
            render_model::pack_equipment_rig_id(evaluated.geometry)
        } else {
            equipment_rig_id(evaluated.geometry)
        };
        let armor_maps = &mut self.worn.armor_maps;
        // Which of the attachable's own bones the body also has, read once a placement changes.
        let mut shared_bones: Option<ArmorBoneMap> = None;
        let mut body_has = |index: usize| {
            let map = shared_bones.get_or_insert_with(|| {
                Arc::clone(
                    armor_maps
                        .entry((body_geometry, skeleton))
                        .or_insert_with(|| {
                            folded_armor::ArmorBones::authored(bone_map(
                                evaluated.bone_names,
                                &bones.names,
                            ))
                            .into()
                        }),
                )
            });
            debug_assert_eq!(map.body.len(), evaluated.bone_names.len());
            map.body.get(index).is_some_and(Option::is_some)
        };
        let owner_skeleton = actor_animation::attachment::OwnerSkeleton::body(
            &body.input.previous_bones,
            &body.input.current_bones,
            &bones.names,
        )
        .with_layers(animation.rig);
        let off_body: Vec<u32> = (0..local.len())
            .filter(|&index| {
                from_pack && evaluated.leaves_body(geometry_index, index, owner_skeleton)
            })
            .map(|index| index as u32)
            .collect();
        let pose = self
            .poses
            .attachments
            .sample(
                body,
                (true, input.worn_slot),
                self.poses.memo.frame,
                placement_cache::Inputs {
                    assets: &assets,
                    bones,
                    owner_names: animation.rig.bone_names,
                    owner_revision: animation.rig.presentation_revision,
                    owner_layers: animation.rig.render,
                    geometry: (geometry_index, evaluated.geometry),
                    local,
                    paired: false,
                    hidden: &layer.hidden_bones,
                    scale: evaluated.axis_scale.map(|axis| axis * evaluated.scale),
                    alpha: Some(input.frame_alpha),
                },
                |_, index| {
                    let local = &local[index];
                    if layer.hidden_bones.contains(&(index as u32))
                        || (geometry_index == evaluated.geometry
                            && !off_body.contains(&(index as u32))
                            && body_has(index))
                    {
                        return Some(Placed::Fixed(hidden_bone()));
                    }
                    let Some(root) = evaluated.bone_parent(geometry_index, index) else {
                        return Some(Placed::Fixed(hidden_bone()));
                    };
                    let Some(parent) = actor_animation::attachment::parent_for_root(
                        owner_skeleton,
                        input,
                        root,
                        evaluated.axis_scale.map(|axis| axis * evaluated.scale),
                    ) else {
                        return Some(Placed::under(root, hidden_bone()));
                    };
                    Some(Placed::under(
                        root,
                        actor_animation::attachment::compose_parent(parent, *local)
                            .unwrap_or_else(hidden_bone),
                    ))
                },
            )
            .ok_or(())?[0]
            .clone();
        let render = types::WornRender {
            geometry: geometry_index,
            layer: layer.clone(),
            pose,
            off_body,
            assets,
        };
        // A draw whose catalog cannot name its model or texture falls back to the binding's own.
        if render.geometry().is_none() || render.texture(binding).is_none() {
            return Err(());
        }
        Ok(Some(render))
    }

    /// A worn head riding the body's head bone.
    pub(super) fn push_skull(
        &mut self,
        body: &ActorRigSubmission,
        kind: SkullKind,
        layer: u8,
        head: Option<usize>,
        layers: &mut Vec<EquipmentPresentation>,
    ) {
        let Some(&(rig, location)) = self.block_entities.skulls.get(&kind_index(kind)) else {
            return;
        };
        let Some(head) = head else {
            return;
        };
        let (Some(previous), Some(current)) = (
            body.input.previous_bones.get(head),
            body.input.current_bones.get(head),
        ) else {
            return;
        };
        let poses = self
            .poses
            .memo
            .share(body, layer, [&[*previous], &[*current]]);
        layers.push(layer_presentation(body, layer, rig, poses, location, 0));
    }
}

/// Scales a held model about its parent origin without moving the owner's hand.
fn scaled_parent(mut parent: RenderBoneTransform, scale: f32) -> RenderBoneTransform {
    parent.translation_scale[3] *= scale;
    parent
}

/// Returns one sprite's UV span, or one face's span within a block's six-face sheet.
fn glint_span([u0, v0, u1, v1]: [f32; 4], block: bool) -> [f32; 2] {
    let mut span = [u1 - u0, v1 - v0];
    if block {
        for (span, divisions) in span.iter_mut().zip(assets::BLOCK_ITEM_SHEET_GRID) {
            *span /= f32::from(divisions);
        }
    }
    span
}

/// Draws `presentation` with vanilla's item glint over its `span` of the atlas when the held
/// stack glints; the frame clock is applied at publication.
pub(super) fn held_glint(
    presentation: EquipmentPresentation,
    item: &WornItem,
    span: [f32; 2],
) -> EquipmentPresentation {
    with_glint(
        presentation,
        item,
        render_model::ActorGlint::item(0.0, span),
    )
}

/// An attachable's own model takes the item glint raster at the actor glint's unit UV scale,
/// as its render controller's glint material draws it.
pub(super) fn attachable_glint(
    presentation: EquipmentPresentation,
    item: &WornItem,
) -> EquipmentPresentation {
    with_glint(
        presentation,
        item,
        render_model::ActorGlint {
            profile: render_api::CombatVisuals::Modern,
            texture: render_model::GlintTexture::Item,
            ..Default::default()
        },
    )
}

/// Adds shine when actual enchantments or intrinsic facts request it.
fn with_glint(
    mut presentation: EquipmentPresentation,
    item: &WornItem,
    glint: render_model::ActorGlint,
) -> EquipmentPresentation {
    if item.has_glint() {
        presentation.submission.material = render_model::ActorMaterial {
            glint,
            ..presentation.submission.material
        };
    }
    presentation
}

/// The item's placement when drawn as a flat sprite; a cube keeps its own retail placement.
pub(super) fn held_sprite_placement(item: &WornItem, block: bool) -> render_api::HeldItemPlacement {
    if block {
        render_api::HeldItemPlacement::Retail
    } else {
        item.use_facts.held_placement
    }
}

/// Whether a worn piece may show its trim. Trim patterns follow the adult layout, so the dedicated
/// baby models draw their plain texture.
fn accepts_trim(item: &WornItem, binding: &assets::EquipmentBinding) -> bool {
    item.trim.is_some()
        && !binding
            .geometry
            .identifier
            .starts_with(assets::equipment::BABY_ARMOUR_GEOMETRY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_sheet_glint_covers_one_face_at_the_sprite_scale() {
        let face_span = 0.125;
        let [columns, rows] = assets::BLOCK_ITEM_SHEET_GRID.map(f32::from);
        let rect = [0.0, 0.0, face_span * columns, face_span * rows];
        let glint = render_model::ActorGlint::item(0.0, glint_span(rect, true));
        assert_eq!(
            glint.uv_scale,
            [render_model::ITEM_GLINT_UV_SCALE / face_span; 2]
        );
        assert_eq!(glint_span(rect, false), [rect[2], rect[3]]);
    }
}
