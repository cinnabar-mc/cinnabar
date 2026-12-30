//! State-aware material replacement and block-specific texture rebinding.

use assets::MATERIAL_FLAG_ALPHA_CUTOUT;

use super::*;

/// AO exponent bits of a material that names none.
const DEFAULT_AO: u32 = assets::compiled::DEFAULT_AO_EXPONENT.to_bits();

impl Builder<'_> {
    /// Replaces selectors only for new catalog entries; raster-only packs replace their leaves.
    pub(super) fn override_vanilla_materials(&mut self, keys: &MaterialKeys) {
        let mut routes = keys
            .keys()
            .flat_map(|key| keys.materials(key).iter().map(move |&id| (id, key)))
            .chain(
                keys.material_sources()
                    .map(|(id, source)| (id, source.key.as_ref())),
            )
            .collect::<Vec<_>>();
        routes.sort_unstable();
        routes.dedup();
        let mut claimed = HashSet::new();
        for (id, key) in routes {
            if id == DIAGNOSTIC_MATERIAL || claimed.contains(&id) {
                continue;
            }
            let source = keys.material_source(id);
            let variant = source.map_or(keys.flipbook_selector(id).0, |source| source.variant);
            let base = self
                .base_assets
                .and_then(|base| base.materials().get(id as usize))
                .copied();
            if self.catalog.redefined(key, variant) {
                // Weighted leaves become unused when their selector is replaced.
                if base.is_some_and(|material| material.variation_weight != 0) {
                    continue;
                }
                let flags = base.map_or(0, |material| material.flags);
                if let Some(replacement) =
                    self.terrain_material(Some(keys), key, variant, (flags, DEFAULT_AO))
                {
                    let replacement = self.overlay.materials[replacement as usize];
                    claimed.insert(id);
                    self.overlay.material_overrides.push(MaterialOverride {
                        material: id,
                        texture: replacement.texture,
                        animation: replacement.animation,
                        variation: Some((replacement.variation_start, replacement.variation_count)),
                    });
                }
            } else {
                let route = source.map_or_else(
                    || TextureRoute::Catalog {
                        key: key.to_owned(),
                        variant,
                        choice: keys.flipbook_selector(id).1,
                    },
                    |source| TextureRoute::Path {
                        variant: source.variant,
                        key: key.to_owned(),
                        path: source.path.to_string(),
                        choice: keys.flipbook_selector(id).1,
                    },
                );
                if let Some(slot) = self.route_slot(route) {
                    claimed.insert(id);
                    self.overlay.material_overrides.push(MaterialOverride {
                        material: id,
                        texture: TextureRef::new(slot.page, slot.layer).expect("bounded layer"),
                        animation: slot.animation,
                        variation: None,
                    });
                }
            }
        }
    }

    /// Rebinds faces per visual so blocks that share a material stay independent.
    pub(super) fn override_vanilla_bindings(
        &mut self,
        keys: &MaterialKeys,
        bindings: &legacy::TextureBindings,
    ) {
        let Some(base) = self.base_assets else {
            return;
        };
        let overridden = self
            .overlay
            .material_overrides
            .iter()
            .map(|replacement| (replacement.material, replacement.animation))
            .collect::<HashMap<_, _>>();
        for source in keys.block_sources() {
            let block = base.resolve(assets::NetworkIdMode::Sequential, source.visual);
            if let Some(template) = block.model_template() {
                if matches!(
                    base.model_templates()[template as usize].flags,
                    assets::MODEL_TEMPLATE_FLAG_FENCE_WOOD
                        | assets::MODEL_TEMPLATE_FLAG_FENCE_NETHER
                ) && assets::facts::block_render_fact(&source.name).kind
                    != assets::facts::BlockRenderKind::BambooFence
                {
                    self.rebind_fence(keys, bindings, source);
                }
                continue;
            }
            if !source.cube_binding_eligible
                || !block.is_known()
                || block.kind() != VisualKind::Cube
                || block.variant() != 0
                || block.flags().contains(assets::BlockFlags::LEAF_MODEL)
                || assets::BlockFace::ALL.into_iter().any(|face| {
                    base.material(block.face(face).material_id()).flags
                        & assets::MATERIAL_FLAG_TINT_MASK
                        != 0
                })
            {
                continue;
            }
            let world_bindings = assets::BlockFace::ALL.map(|face| {
                let index = face as usize;
                let id = block.face(face).material_id();
                let material = base.material(id);
                let binding = bindings.binding(
                    &source.name,
                    &source.binding_name,
                    source.source_faces[index] as usize,
                    false,
                )?;
                let rotation = if binding.per_face {
                    u32::from(source.source_rotations[index])
                } else {
                    0
                };
                let flags = (material.flags & !assets::MATERIAL_FLAG_UV_ROTATION_MASK) | rotation;
                (flags != material.flags
                    || keys
                        .material_source(id)
                        .is_none_or(|original| original.key.as_ref() != binding.key))
                .then_some((binding.key, flags))
            });
            let carried_keys = assets::BlockFace::ALL.map(|face| {
                let index = face as usize;
                let material = block.face(face).material_id();
                bindings
                    .texture(&source.name, &source.binding_name, index, true)
                    .or(source.carried_keys[index].as_deref())
                    .or_else(|| bindings.texture(&source.name, &source.binding_name, index, false))
                    .or(source.carried_fallback_keys[index].as_deref())
                    .or_else(|| {
                        keys.material_source(material)
                            .map(|source| source.key.as_ref())
                    })
            });
            let affected = assets::BlockFace::ALL.into_iter().any(|face| {
                let index = face as usize;
                let id = block.face(face).material_id();
                let material = base.material(id);
                let base_carried = source.carried_keys[index]
                    .as_deref()
                    .or(source.carried_fallback_keys[index].as_deref())
                    .or_else(|| keys.material_source(id).map(|source| source.key.as_ref()));
                overridden.contains_key(&id)
                    || (material.variation_start
                        ..material.variation_start + material.variation_count)
                        .any(|id| overridden.contains_key(&id))
                    || world_bindings[index].is_some()
                    || carried_keys[index] != base_carried
            });
            let carried_changed = !affected
                && assets::BlockFace::ALL.into_iter().any(|face| {
                    let index = face as usize;
                    let variant = keys
                        .material_source(block.face(face).material_id())
                        .map_or(0, |source| source.variant);
                    carried_keys[index]
                        .into_iter()
                        .any(|key| self.carried_changed(key, variant))
                });
            if !affected && !carried_changed {
                continue;
            }
            let rebinds_world = world_bindings.iter().any(Option::is_some);
            if carried_keys.iter().enumerate().any(|(index, &key)| {
                let material = block.face(assets::BlockFace::ALL[index]).material_id();
                let original = keys.material_source(material);
                let variant = original.map_or(0, |source| source.variant);
                // The shared static terrain image already includes its fixed tint.
                // An animated material cannot supply the six-face held sheet.
                let inherits_terrain = || {
                    !rebinds_world
                        && original.is_some_and(|source| Some(source.key.as_ref()) == key)
                        && overridden.get(&material) == Some(&NO_ANIMATION)
                };
                key.and_then(|key| self.catalog.choices(key, variant))
                    .is_some_and(|choices| {
                        choices.iter().any(|choice| {
                            choice.overlay_color || (choice.tint.is_some() && !inherits_terrain())
                        })
                    })
            }) {
                continue;
            }
            let mut faces = [None; 6];

            for face in assets::BlockFace::ALL {
                let index = face as usize;
                let material = block.face(face).material_id();
                let variant = keys
                    .material_source(material)
                    .map_or(0, |source| source.variant);
                if let Some((key, flags)) = world_bindings[index] {
                    let ao = base.material(material).ao_exponent;
                    faces[index] = self.terrain_material(Some(keys), key, variant, (flags, ao));
                }
            }
            if faces.iter().any(Option::is_some) {
                self.overlay.face_overrides.push((source.visual, faces));
            }
            let checkpoint = self.texture_checkpoint();
            let carried = assets::BlockFace::ALL.map(|face| {
                let index = face as usize;
                let material = block.face(face).material_id();
                let variant = keys
                    .material_source(material)
                    .map_or(0, |source| source.variant);
                let material = base.material(material);
                let flags = material.flags & !assets::MATERIAL_FLAG_UV_ROTATION_MASK;
                let raster = (flags, material.ao_exponent);
                self.terrain_material(Some(keys), carried_keys[index]?, variant, raster)
            });
            if carried.iter().all(Option::is_some) {
                self.vanilla_carried.push(CarriedBlock {
                    visual: source.visual,
                    faces: carried.map(Option::unwrap),
                });
            } else {
                self.rollback_textures(checkpoint);
            }
        }
    }

    /// Rebinds the art of barrier, light-block and structure-void markers that a pack remaps.
    ///
    /// Markers are invisible terrain, so the cube route above skips them. As the offline
    /// compiler does, sprites take the up face's world art, or carried art when no pack gives
    /// the block world art, and structure-void boxes take each face's own art.
    pub(super) fn override_marker_bindings(
        &mut self,
        keys: &MaterialKeys,
        bindings: &legacy::TextureBindings,
    ) {
        let Some(base) = self.base_assets else {
            return;
        };
        for source in keys.block_sources() {
            let block = base.resolve(assets::NetworkIdMode::Sequential, source.visual);
            let Some(marker) = assets::TerrainMarker::from_variant(block.kind(), block.variant())
            else {
                continue;
            };
            let mut faces = [None; 6];
            for face in assets::BlockFace::ALL {
                let art_face = if marker.is_camera_facing() {
                    assets::BlockFace::Up
                } else {
                    face
                } as usize;
                // World art wins over carried art, including world art the session packs
                // inherit from the base pack, as the offline compiler resolves it.
                let world = |key: &&str| *key != pack_compile_input::pack::MISSING_TILE_TEXTURE_KEY;
                let Some(key) = bindings
                    .texture(&source.name, &source.binding_name, art_face, false)
                    .filter(world)
                    .or(source.carried_fallback_keys[art_face]
                        .as_deref()
                        .filter(world))
                    .or_else(|| {
                        bindings.texture(&source.name, &source.binding_name, art_face, true)
                    })
                else {
                    continue;
                };
                let id = block.face(face).material_id();
                let original = keys.material_source(id);
                if original.is_some_and(|original| original.key.as_ref() == key) {
                    continue;
                }
                let variant = original.map_or(0, |original| original.variant);
                let raster = if id == DIAGNOSTIC_MATERIAL {
                    (MATERIAL_FLAG_ALPHA_CUTOUT, DEFAULT_AO)
                } else {
                    let material = base.material(id);
                    (material.flags, material.ao_exponent)
                };
                faces[face as usize] = self.terrain_material(Some(keys), key, variant, raster);
            }
            if faces.iter().any(Option::is_some) {
                self.overlay.face_overrides.push((source.visual, faces));
            }
        }
    }

    /// Tests optional carried routes without copying unrelated carrier pixels into the overlay.
    fn carried_changed(&mut self, key: &str, variant: u32) -> bool {
        if self.catalog.redefined(key, variant) {
            return true;
        }
        let count = self
            .catalog
            .choices(key, variant)
            .map_or(0, |choices| choices.len());
        let checkpoint = self.texture_checkpoint();
        let changed = (0..count).any(|choice| {
            self.route_slot(TextureRoute::Catalog {
                key: key.to_owned(),
                variant,
                choice: choice as u32,
            })
            .is_some()
        });
        self.rollback_textures(checkpoint);
        changed
    }

    /// Builds one state selector with independent, normalized positional alternatives, drawn
    /// with `(flags, AO exponent bits)`. `keys` lets carrier rasters donate missing art;
    /// pack-only keys pass `None`.
    pub(super) fn terrain_material(
        &mut self,
        keys: Option<&MaterialKeys>,
        key: &str,
        variant: u32,
        (flags, ao_exponent): (u32, u32),
    ) -> Option<u32> {
        let variant = self.catalog.resolved_variant(key, variant)?;
        let cache_key = (key.to_owned(), variant, flags, ao_exponent);
        if let Some(&id) = self.terrain_materials.get(&cache_key) {
            return Some(id);
        }
        let choices = self.catalog.choices(key, variant)?.to_vec();
        let added = choices.len() + usize::from(choices.len() > 1);
        if !self.can_admit_materials(added) {
            return None;
        }
        let checkpoint = self.texture_checkpoint();
        let leaves = choices
            .iter()
            .enumerate()
            .map(|(index, choice)| {
                let slot = self.request_slot(
                    TextureRoute::Catalog {
                        key: key.to_owned(),
                        variant,
                        choice: index as u32,
                    },
                    keys,
                )?;
                Some(Material {
                    texture: TextureRef::new(slot.page, slot.layer).expect("bounded layer"),
                    flags,
                    ao_exponent,
                    animation: slot.animation,
                    variation_weight: if choices.len() == 1 {
                        0
                    } else {
                        choice.weight.to_bits()
                    },
                    ..Material::unvaried()
                })
            })
            .collect::<Option<Vec<_>>>();
        let Some(leaves) = leaves else {
            self.rollback_textures(checkpoint);
            return None;
        };
        let start = self.overlay.materials.len() as u32;
        let mut selector = leaves[0];
        self.overlay.materials.extend(leaves);
        let id = if choices.len() > 1 {
            selector.variation_start = start;
            selector.variation_count = choices.len() as u32;
            selector.variation_weight = 0;
            let id = self.overlay.materials.len() as u32;
            self.overlay.materials.push(selector);
            id
        } else {
            start
        };
        self.terrain_materials.insert(cache_key, id);
        Some(id)
    }
}
