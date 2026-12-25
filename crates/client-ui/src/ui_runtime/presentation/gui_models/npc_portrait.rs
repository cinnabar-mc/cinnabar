//! The NPC an open dialogue shows, captured with the artwork its render controllers select.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
};

use actor_animation::{ActorPortraitPose, RenderTextureLayer};
use client_world::{ActorPresentationRevision, ui_read::ActorPortraitUi};
use glam::{Affine3A, Vec3};
use render_model::{ActorArtworkPages, ActorRigGeometry, EntityRigId, UiTexturePage};
use ui::UiVisual;
use ui_engine::engine::{
    Canvas,
    screen::{CustomDraw, CustomRenderer, PaintError},
};
use ui_screens::npc::portrait::{self, Placement};

use super::{
    super::UiPresentationRuntime,
    live_player::{ModelGeometry, render_bone},
};

#[derive(Default)]
pub(in crate::ui_runtime::presentation) struct NpcPortrait {
    source: Option<Source>,
    pub(super) model: Option<Model>,
    /// Meshes by catalog and geometry index, kept while the dialogue shows its NPC.
    geometries: BTreeMap<([u8; 32], usize), ActorRigGeometry>,
    /// Catalog textures by index space and source, kept while the artwork is unchanged.
    textures: BTreeMap<(bool, u32), UiTexturePage>,
    /// The textures `model` draws, which follow the other selected model artwork.
    pub(in crate::ui_runtime::presentation) pages: Vec<UiTexturePage>,
    /// The control the current frame reserved for the model.
    pub(in crate::ui_runtime::presentation) placed: Option<Placed>,
}

/// What a capture read; an equal source would capture the same model.
struct Source {
    revision: ActorPresentationRevision,
    artwork: ActorArtworkPages,
}

/// A posed NPC standing at its feet, in blocks.
#[derive(PartialEq)]
pub(super) struct Model {
    bounds: [f32; 3],
    offsets: protocol::NpcPortraitOffsets,
    pub(super) layers: Vec<Layer>,
}

pub(super) struct Layer {
    pub(super) model: ModelGeometry,
    pub(super) style: RenderTextureLayer,
    /// Index into [`NpcPortrait::pages`].
    pub(super) page: usize,
}

impl PartialEq for Layer {
    fn eq(&self, other: &Self) -> bool {
        let vertices = |layer: &Self| {
            let geometry = layer.model.geometry.as_ref();
            geometry.map(|geometry| Arc::as_ptr(&geometry.vertices).cast::<u8>())
        };
        vertices(self) == vertices(other)
            && self.model.transforms == other.model.transforms
            && self.style == other.style
            && self.page == other.page
    }
}

/// A reserved portrait control.
#[derive(Clone, Copy)]
pub(in crate::ui_runtime::presentation) struct Placed {
    pub(super) node: u32,
    /// The control's extent in GUI units.
    pub(super) size: [f32; 2],
    pub(super) placement: Placement,
    pub(super) color: [u8; 4],
}

/// Reserves the dialogue's portrait control for the captured NPC, which the frame draws once
/// every node it must fit beside is known.
pub(in crate::ui_runtime::presentation) struct PortraitRenderer<'a> {
    model: Option<&'a Model>,
    pub(in crate::ui_runtime::presentation) placed: Option<Placed>,
}

impl CustomRenderer for PortraitRenderer<'_> {
    fn paint(
        &mut self,
        node: &CustomDraw<'_>,
        canvas: &mut Canvas<'_>,
    ) -> Result<bool, PaintError> {
        if node.renderer != json_ui::vanilla::Renderer::ActorPortraitRenderer.as_str() {
            return Ok(false);
        }
        let (px, [left, top, right, bottom]) = (canvas.px(), node.dest);
        let size = [(right - left) / px, (bottom - top) / px];
        let gui_scale = canvas.metrics().gui_scale;
        if let Some(model) = self.model
            && let Some(placement) = portrait::place(size, gui_scale, model.bounds, &model.offsets)
        {
            self.placed = Some(Placed {
                node: canvas.next_id(),
                size,
                placement,
                color: node.alpha([255; 4]),
            });
            canvas.push(UiVisual::None, node.dest)?;
        }
        Ok(true)
    }
}

impl NpcPortrait {
    /// A renderer reserving this capture's control.
    pub(in crate::ui_runtime::presentation) fn renderer(&self) -> PortraitRenderer<'_> {
        PortraitRenderer {
            model: self.model.as_ref(),
            placed: None,
        }
    }

    /// Poses `npc` with the pages its layers draw; `None` when it has no portrait.
    fn capture(
        &mut self,
        npc: ActorPortraitUi<'_>,
        artwork: &ActorArtworkPages,
    ) -> Option<(Model, Vec<UiTexturePage>)> {
        let actor = npc.actor();
        let offsets = actor.npc_portrait_offsets()?;
        // Players stand at another UI origin and wear session skins, which this does not draw.
        if matches!(actor.kind, protocol::ActorKind::Player { .. }) {
            return None;
        }
        let (low, high) = actor.bounding_box()?;
        let rig = npc.rig()?;
        let (catalog, base) = rig.geometry_source()?;
        let manifest = catalog.source_manifest_sha256();
        let ActorPortraitPose { pose, render } = npc.pose()?;
        let frame = Affine3A::from_scale(
            Vec3::from_array(rig.axis_scale) * (rig.scale * actor.render_scale()),
        );
        let mut pages: Vec<UiTexturePage> = Vec::new();
        let mut layers = Vec::new();
        // A material samples its later texture slots in the first slot's draw.
        for style in render.into_iter().filter(|layer| layer.texture_slot == 0) {
            let Some(page) = self.texture(&style, artwork) else {
                continue;
            };
            let index = style.geometry.map_or(base, |geometry| geometry as usize);
            let geometry = match self.geometries.entry((manifest, index)) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let id = EntityRigId(rig.rig.0);
                    let Ok(geometry) = render_model::entity_geometry(catalog, index, id) else {
                        continue;
                    };
                    entry.insert(geometry)
                }
            };
            let bones = if style.pose.is_empty() {
                pose.as_slice()
            } else {
                &style.pose
            };
            let Some(bones) = bones.iter().map(render_bone).collect::<Option<Vec<_>>>() else {
                continue;
            };
            let mut model = ModelGeometry::default();
            model.capture(geometry, &bones, frame);
            if model.geometry.is_none() {
                continue;
            }
            for &bone in style.hidden_bones.iter() {
                if let Some(transform) = model.transforms.get_mut(bone as usize) {
                    *transform = Affine3A::from_scale(Vec3::ZERO);
                }
            }
            let page = pages
                .iter()
                .position(|placed| *placed == page)
                .unwrap_or_else(|| {
                    pages.push(page);
                    pages.len() - 1
                });
            layers.push(Layer { model, style, page });
        }
        let model = Model {
            bounds: std::array::from_fn(|axis| high[axis] - low[axis]),
            offsets,
            layers,
        };
        Some((model, pages))
    }

    /// The catalog texture `layer` samples, as a UI page of its own.
    fn texture(
        &mut self,
        layer: &RenderTextureLayer,
        artwork: &ActorArtworkPages,
    ) -> Option<UiTexturePage> {
        let key = (layer.pack, layer.source);
        if let Some(page) = self.textures.get(&key) {
            return Some(page.clone());
        }
        let location = artwork.source_location(layer.pack, layer.source)?;
        // Page zero holds player skins; the catalog's own pages follow it.
        let source = artwork
            .pages()
            .get(usize::from(location.page).checked_sub(1)?)?;
        let (width, height) = source.dimensions();
        let bytes = usize::from(width) * usize::from(height) * 4;
        let start = location.layer as usize * bytes;
        let pixels = source.rgba8.get(start..start + bytes)?;
        let size = [u32::from(width), u32::from(height)];
        let page = UiTexturePage::owned(size, Arc::from(&*pixels)).ok()?;
        self.textures.insert(key, page.clone());
        Some(page)
    }
}

impl UiPresentationRuntime {
    /// Captures the NPC the open dialogue shows, or forgets it without one. Returns whether what
    /// the dialogue draws changed.
    pub fn observe_npc_portrait(
        &mut self,
        npc: Option<ActorPortraitUi<'_>>,
        artwork: &ActorArtworkPages,
    ) -> bool {
        let portrait = &mut self.gui_models.npc_portrait;
        let Some((npc, revision)) = npc.and_then(|npc| Some((npc, npc.presentation_revision()?)))
        else {
            let previous = std::mem::take(portrait);
            if !previous.pages.is_empty() {
                self.rebuild_dynamic_textures();
            }
            return previous.model.is_some();
        };
        let same_artwork = portrait
            .source
            .as_ref()
            .is_some_and(|source| source.artwork.shares_storage_with(artwork));
        if same_artwork
            && portrait
                .source
                .as_ref()
                .is_some_and(|source| source.revision == revision)
        {
            return false;
        }
        if !same_artwork {
            portrait.textures.clear();
        }
        portrait.source = Some(Source {
            revision,
            artwork: artwork.clone(),
        });
        let (model, pages) = portrait
            .capture(npc, artwork)
            .map_or((None, Vec::new()), |(model, pages)| (Some(model), pages));
        let repaged = portrait.pages != pages;
        let changed = repaged || portrait.model != model;
        portrait.model = model;
        if repaged {
            portrait.pages = pages;
            self.rebuild_dynamic_textures();
            let first = self.npc_portrait_page();
            let placed = self.images.textures.pages();
            let portrait = &mut self.gui_models.npc_portrait;
            let admitted = portrait
                .pages
                .iter()
                .enumerate()
                .all(|(index, page)| placed.get(first + index) == Some(page));
            if !admitted {
                // A rejected page left here would fail every later rebuild too.
                portrait.pages.clear();
                portrait.model = None;
            }
        }
        changed
    }

    /// The UI page of the portrait's first texture.
    pub(super) fn npc_portrait_page(&self) -> usize {
        self.images.textures.dynamic_start()
            + render_model::UI_SELECTED_MODEL_PAGE_OFFSET
            + self.gui_models.player_layers.pages.len()
            + self.gui_models.live_equipment.pages.len()
    }
}

#[cfg(test)]
mod tests;
