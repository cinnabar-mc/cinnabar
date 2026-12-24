//! Evaluated shading shared by held and worn attachable submissions.

use actor_animation::RenderTextureLayer;
use render_model::ActorRigSubmission;

/// Whether a controller draws one of a dissolve's two passes.
pub(super) fn dissolves(material: assets::EntityRenderMaterial) -> bool {
    matches!(
        material,
        assets::EntityRenderMaterial::DissolveDepth | assets::EntityRenderMaterial::DissolveColor
    )
}

/// Copies only draw style, leaving the evaluated layer's pose and artwork borrowed.
#[derive(Clone, Copy)]
pub(super) struct LayerStyle {
    material: assets::EntityRenderMaterial,
    material_state: Option<assets::EntityRenderMaterialState>,
    render_state: Option<render_api::render_state::RenderState>,
    color: [f32; 4],
    overlay: [f32; 4],
    uv_anim: [f32; 4],
    ignore_lighting: bool,
    light_color_multiplier: f32,
}

impl LayerStyle {
    /// Retains the selected controller layer's shading without retaining its pose.
    pub(super) fn from_layer(layer: &RenderTextureLayer) -> Self {
        Self {
            material: layer.material,
            material_state: layer.material_state,
            render_state: layer.render_state,
            color: layer.color,
            overlay: layer.overlay,
            uv_anim: layer.uv_anim,
            ignore_lighting: layer.ignore_lighting,
            light_color_multiplier: layer.light_color_multiplier,
        }
    }

    /// Keeps single-draw held models visible when authored dissolve passes need a companion.
    /// Apply their overlay policy before selecting the drawable ordinary-material fallback.
    pub(super) fn apply_held(self, submission: &mut ActorRigSubmission) {
        self.apply(submission);
        if dissolves(self.material) {
            submission.material.kind = assets::EntityRenderMaterial::Default;
        }
    }

    /// Applies style and retains its overlay policy through later material substitutions.
    /// Preserves stack glint, dye fallback and inherited world light.
    pub(super) fn apply(self, submission: &mut ActorRigSubmission) {
        submission.material.kind = self.material;
        submission.material.state = self.material_state;
        submission.material.render_state = self.render_state;
        let allows_overlay = submission.material.allows_overlay();
        submission.material.suppress_overlay = !allows_overlay;
        submission.material.dissolve_multiplier = self.overlay[3];
        submission.material.light_color_multiplier = self.light_color_multiplier;
        if self.color != [1.0; 4] {
            submission.tint = render_model::pack_overlay_rgba8(self.color);
        }
        submission.overlay_rgba8 = if allows_overlay {
            render_model::pack_overlay_rgba8(self.overlay)
        } else {
            0
        };
        submission.uv_anim = self.uv_anim;
        if self.ignore_lighting {
            submission.light = render_model::pack_actor_light_without_lightmap();
        }
    }
}
