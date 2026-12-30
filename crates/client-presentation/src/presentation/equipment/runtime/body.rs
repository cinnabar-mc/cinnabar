//! Body-slot attachables, and attachables that name no worn slot, retain their authored
//! owner binding and controller output.

use super::*;

/// Whether catalog model `index` is the one `binding` names, which the scene registers up front.
/// Geometries are sorted, so equal names are neighbours and only the first is registered.
pub(super) fn is_default_model(
    assets: &RuntimeEntityAssets,
    binding: &assets::EquipmentBinding,
    index: u32,
) -> bool {
    let named = |index: usize| {
        assets
            .geometries()
            .get(index)
            .is_some_and(|geometry| geometry.identifier == binding.geometry.identifier)
    };
    let index = index as usize;
    binding.geometry.resolution == EntityDependencyResolution::Catalog
        && named(index)
        && !index.checked_sub(1).is_some_and(named)
}

impl EquipmentRuntime {
    /// Draws the body slot with the same owner context and root placement as other attachables.
    pub(super) fn push_body(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        equipment: &ActorEquipmentInput,
        animation: EquipmentAnimation<'_>,
        layers: &mut Vec<EquipmentPresentation>,
    ) {
        let variables = [(
            assets::entity::EngineVariable::IsEnchanted.name(),
            f32::from(item.enchanted),
        )];
        let input = actor_animation::AttachableAnimationInput {
            worn_slot: actor_animation::AttachableAnimationInput::BODY_SLOT,
            ..animation.worn_input(equipment, ArmorSlot::Helmet, &variables)
        };
        let Some(source) = self.selected_binding_source(item, animation, input) else {
            return;
        };
        self.push_worn_attachable(
            body,
            &source,
            input,
            animation,
            super::super::BODY_EQUIPMENT_LAYER,
            layers,
        );
    }

    /// Draws an attachable whose item names no worn slot in the armor slot that holds it, as
    /// native does for a server cosmetic. Its own controllers see that slot.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn push_slot_attachable(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        source: &pack::BindingSource,
        equipment: &ActorEquipmentInput,
        animation: EquipmentAnimation<'_>,
        (slot, layer): (ArmorSlot, u8),
        layers: &mut Vec<EquipmentPresentation>,
    ) {
        let variables = [(
            assets::entity::EngineVariable::IsEnchanted.name(),
            f32::from(item.has_glint()),
        )];
        let input = animation.worn_input(equipment, slot, &variables);
        self.push_worn_attachable(body, source, input, animation, layer, layers);
    }

    /// Draws one worn attachable on `layer`: its controllers' geometry, texture and authored
    /// pose, with each root bound to its owner bone.
    fn push_worn_attachable(
        &mut self,
        body: &ActorRigSubmission,
        source: &pack::BindingSource,
        input: actor_animation::AttachableAnimationInput<'_>,
        animation: EquipmentAnimation<'_>,
        layer: u8,
        layers: &mut Vec<EquipmentPresentation>,
    ) {
        let Some((_, bones)) = self.body_bones_for(body.input.rig) else {
            return;
        };
        let binding = &source.catalog.bindings()[source.index];
        let (assets, runtime) = if source.from_pack {
            let Some(pack) = self.pack.as_mut() else {
                return;
            };
            (Arc::clone(&pack.assets), &mut pack.attachables)
        } else {
            (Arc::clone(&self.assets), &mut self.attachables)
        };
        let Some(evaluated) = runtime.evaluate(
            binding.attachable_identifier(),
            animation.owner,
            animation.rig,
            input,
        ) else {
            return;
        };
        let Some(selected) = evaluated
            .render
            .iter()
            .find(|layer| layer.texture_slot == 0)
        else {
            return;
        };
        let geometry_index = selected.geometry.unwrap_or(evaluated.geometry);
        let local = if selected.pose.is_empty() {
            evaluated.pose
        } else {
            &selected.pose
        };
        let scale = evaluated.axis_scale.map(|axis| axis * evaluated.scale);
        let Some(poses) = self.poses.attachments.sample(
            body,
            (true, input.worn_slot),
            self.poses.memo.frame,
            placement_cache::Inputs {
                assets: &assets,
                bones: &bones,
                owner_names: animation.rig.bone_names,
                owner_revision: animation.rig.presentation_revision,
                owner_layers: animation.rig.render,
                geometry: (geometry_index, evaluated.geometry),
                local,
                paired: false,
                hidden: &selected.hidden_bones,
                scale,
                alpha: || {
                    placement_cache::alpha(
                        body,
                        animation.rig.render,
                        &evaluated,
                        geometry_index,
                        local.len(),
                        input.frame_alpha,
                    )
                },
            },
            |_, index| {
                if selected.hidden_bones.contains(&(index as u32)) {
                    return Some(placement_cache::Placed::Fixed(hidden_bone()));
                }
                let root = evaluated.bone_parent(geometry_index, index)?;
                actor_animation::attachment::compose_parent(
                    actor_animation::attachment::parent_for_root(
                        actor_animation::attachment::OwnerSkeleton::body(
                            &body.input.previous_bones,
                            &body.input.current_bones,
                            &bones.names,
                        )
                        .with_layers(animation.rig),
                        input,
                        root,
                        scale,
                    )?,
                    local[index],
                )
                .map(|bone| placement_cache::Placed::under(root, bone))
            },
        ) else {
            return;
        };
        let style = style::LayerStyle::from_layer(selected);
        let Some(texture_source) = assets.sources().get(selected.source as usize) else {
            return;
        };
        let texture = texture_source
            .path
            .strip_suffix(".png")
            .or_else(|| texture_source.path.strip_suffix(".tga"))
            .unwrap_or(&texture_source.path);
        let Some((artwork, texture_index, location)) = self.draw_artwork(texture, source) else {
            return;
        };
        let rig = if self.has_texture_meshes(&assets, source.from_pack, geometry_index) {
            // Texture meshes are extruded from the selected texture's pixels.
            let key = (
                source.from_pack,
                geometry_index,
                (location.page(), location.layer()),
            );
            let texture = &artwork.textures()[texture_index];
            let Some(rig) = self.attachable_mesh(&assets, key, texture) else {
                return;
            };
            rig
        } else {
            let Some(geometry) = assets.geometries().get(geometry_index as usize) else {
                return;
            };
            let Some(geometry) = self.armor_geometry_for(&geometry.identifier, source.from_pack)
            else {
                return;
            };
            let registered = if source.from_pack {
                is_default_model(&assets, binding, geometry_index)
            } else {
                self.rigs.startup.contains(&geometry.rig)
            };
            if !registered && !self.rigs.selected.contains(&geometry.rig) {
                let Some(mesh) = render_model::equipment_geometry(
                    &assets,
                    geometry_index as usize,
                    geometry.rig,
                ) else {
                    return;
                };
                self.pending.push(mesh);
                self.rigs.selected.insert(geometry.rig);
            }
            geometry.rig
        };
        let mut presentation = layer_presentation(body, layer, rig, poses, location, 0);
        style.apply(&mut presentation.submission);
        layers.push(presentation);
    }

    /// Whether geometry `geometry_index` has texture meshes, resolved once per installed pack.
    fn has_texture_meshes(
        &mut self,
        assets: &assets::RuntimeEntityAssets,
        from_pack: bool,
        geometry_index: u32,
    ) -> bool {
        *self
            .rigs
            .texture_meshes
            .entry((from_pack, geometry_index))
            .or_insert_with(|| {
                render_model::resolve_geometry_bones(assets, geometry_index as usize)
                    .is_ok_and(|bones| bones.iter().any(|bone| !bone.texture_meshes.is_empty()))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Skipping the catalog search must not change which models the scene has to register.
    #[test]
    fn the_default_model_test_agrees_with_a_catalog_search() {
        let model = |name: &str| {
            serde_json::json!({
                "description": {"identifier": name, "texture_width": 16, "texture_height": 16},
                "bones": [{"name": "body", "pivot": [0, 0, 0],
                    "cubes": [{"origin": [0, 0, 0], "size": [1, 1, 1], "uv": [0, 0]}]}]
            })
        };
        let models = [
            "geometry.fixture.a",
            "geometry.fixture.b",
            "geometry.fixture.c",
        ];
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(16, 16, image::Rgba([255; 4]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut files: Vec<(Box<str>, Vec<u8>)> = vec![
            (
                "models/entity/fixture.json".into(),
                serde_json::json!({
                    "format_version": "1.12.0", "minecraft:geometry": models.map(model)
                })
                .to_string()
                .into_bytes(),
            ),
            (
                "render_controllers/fixture.json".into(),
                br#"{"format_version":"1.8.0","render_controllers":{"controller.render.fixture":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"]}}}"#.to_vec(),
            ),
            ("textures/fixture.png".into(), png.into_inner()),
        ];
        for (item, geometry) in ["fixture:a", "fixture:b", "fixture:c"].iter().zip(models) {
            files.push((
                format!("attachables/{}.json", item.replace(':', "_")).into(),
                serde_json::json!({
                    "format_version": "1.10.0", "minecraft:attachable": {"description": {
                        "identifier": item, "materials": {"default": "entity_alphatest"},
                        "textures": {"default": "textures/fixture"},
                        "geometry": {"default": geometry},
                        "render_controllers": ["controller.render.fixture"]
                    }}
                })
                .to_string()
                .into_bytes(),
            ));
        }
        let (assets, catalog) = crate::presentation::equipment::tests::pack_catalog(files);
        let mut defaults = 0;
        for binding in catalog.bindings() {
            let searched = find_geometry_index(&assets, &binding.geometry.identifier)
                .filter(|_| binding.geometry.resolution == EntityDependencyResolution::Catalog);
            for index in 0..=assets.geometries().len() as u32 {
                let default = is_default_model(&assets, binding, index);
                assert_eq!(default, searched == Some(index));
                defaults += usize::from(default);
            }
        }
        assert_eq!(defaults, models.len());
    }
}
