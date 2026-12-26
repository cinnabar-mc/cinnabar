use assets::{NetworkIdMode, RuntimeAssets};
use world::MeshNeighbourhood;

use super::{DirectInputs, MeshLightSampler, bake_template};
use crate::{BlockClassifier, CellOverlay, PackedQuadLighting, overlays::overlay_quad_mask};

/// Source of a quad when a model can cover a stored cube exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuadGeometry {
    /// Resolve the corners against block storage. Plain position arrays use this path.
    Stored([[i16; 3]; 4]),
    /// Preserve corner shading for authored geometry outside block storage.
    Authored([[i16; 3]; 4]),
}

impl From<[[i16; 3]; 4]> for QuadGeometry {
    fn from(value: [[i16; 3]; 4]) -> Self {
        Self::Stored(value)
    }
}

/// Identifies the model supplying a template even when several faces coincide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TemplateContributor {
    /// A stored block with the model turn selected by the caller.
    Block {
        block: [i32; 3],
        network_value: u32,
        rotation: u32,
    },
    /// A model supplied through [`crate::MeshOptions::overlays`], including its turn.
    Overlay(CellOverlay),
}

/// Bakes one template using its contributor's own emission. Stored models bake all
/// quads in the requested template. Overlays use the overlay pass's visibility mask.
/// Returns `None` for a mismatched template or a stored model without a fixed
/// [`assets::model_template_span`]. Pass [`super::FullBrightLightSampler`] for full brightness.
#[must_use]
pub fn bake_template_lighting_for_contributor<S: MeshLightSampler + ?Sized>(
    classifier: &BlockClassifier,
    assets: &RuntimeAssets,
    network_id_mode: NetworkIdMode,
    neighbourhood: &MeshNeighbourhood<'_>,
    light_sampler: &S,
    contributor: TemplateContributor,
    template_id: u32,
) -> Option<Vec<PackedQuadLighting>> {
    let inputs = DirectInputs {
        classifier,
        assets,
        network_id_mode,
        neighbourhood,
        sampler: light_sampler,
    };
    match contributor {
        TemplateContributor::Block {
            block,
            network_value,
            rotation,
        } => {
            if !inputs
                .template_contributors(block, template_id)
                .any(|id| id == network_value)
            {
                return None;
            }
            inputs.bake_part(
                block,
                template_id,
                rotation,
                u32::MAX,
                inputs.emits(network_value),
            )
        }
        TemplateContributor::Overlay(overlay) => {
            let model = overlay.resolve(assets, network_id_mode)?;
            let offset = template_id.checked_sub(model.template_id)?;
            let template = model.parts.get(offset as usize)?;
            inputs.bake_part(
                overlay.local.map(i32::from),
                template_id,
                model.turn,
                overlay_quad_mask(template),
                model.emitting,
            )
        }
    }
}

impl<S: MeshLightSampler + ?Sized> DirectInputs<'_, '_, S> {
    /// Finds the stored states whose model spans contain this template.
    pub(super) fn template_contributors(
        &self,
        block: [i32; 3],
        template_id: u32,
    ) -> impl Iterator<Item = u32> {
        let templates = self.assets.model_templates();
        self.contributors(block)
            .model_entries()
            .into_iter()
            .flatten()
            .filter(move |entry| {
                let first = entry.model_template;
                template_id.checked_sub(first).is_some_and(|offset| {
                    assets::model_template_span(templates, first).is_some_and(|span| offset < span)
                })
            })
            .map(|entry| entry.network_value)
    }

    /// Uses the chunk baker's quad order and lighting rules for one model part.
    pub(super) fn bake_part(
        &self,
        block: [i32; 3],
        template_id: u32,
        rotation: u32,
        visible: u32,
        emitting: bool,
    ) -> Option<Vec<PackedQuadLighting>> {
        let mut lighting = Vec::new();
        bake_template(
            self,
            self.assets,
            block,
            template_id,
            rotation,
            visible,
            emitting,
            &mut lighting,
        )
        .then_some(lighting)
    }
}
