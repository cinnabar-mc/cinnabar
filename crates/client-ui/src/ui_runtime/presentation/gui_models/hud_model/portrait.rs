//! Draws a dialogue's captured NPC in the control its screen reserved.

use ui_screens::npc::portrait::Placement;

use super::super::npc_portrait::{Layer, Placed};
use super::*;

impl UiPresentationRuntime {
    /// Fills the reserved portrait control with the captured NPC. One this frame has no room for
    /// leaves the window empty.
    pub(in super::super) fn apply_npc_portrait(&self, nodes: &mut [UiNode]) {
        let portrait = &self.gui_models.npc_portrait;
        let (Some(placed), Some(npc)) = (portrait.placed, portrait.model.as_ref()) else {
            return;
        };
        let Some(index) = nodes.iter().position(|node| node.id().get() == placed.node) else {
            return;
        };
        let mut model = self
            .gui_models
            .portrait_model
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let pages = portrait
            .pages
            .iter()
            .map(render_model::UiTexturePage::dimensions);
        let icons: Vec<_> = pages
            .zip(self.npc_portrait_page()..)
            .map(|([width, height], page)| IconRef {
                page: page as u16,
                uv: [0, 0, width as u16, height as u16],
                color_mask: None,
                glint: false,
            })
            .collect();
        let mesh = model.portrait(&npc.layers, &icons, &placed, |indices, batches| {
            ui::UiTree::check_visual_budget_with_mesh(
                nodes.iter().map(UiNode::visual),
                indices,
                batches,
                1,
            )
            .is_ok_and(|bound| bound <= ui::UiLimits::MAX_DRAW_BATCHES)
        });
        let Some(mesh) = mesh else { return };
        model.add_scope(placed.node);
        nodes[index] = nodes[index].clone().with_visual(ui::UiVisual::TintedMesh {
            mesh,
            color: placed.color,
        });
    }
}

impl HudModel {
    /// Projects `layers` into `placed`, whose bounds the mesh's unit square covers.
    fn portrait(
        &mut self,
        layers: &[Layer],
        icons: &[IconRef],
        placed: &Placed,
        admit: impl Fn(usize, usize) -> bool,
    ) -> Option<Arc<UiMesh>> {
        let ([width, height], [x, y]) = (placed.size, placed.placement.feet);
        let screen = Mat4::from_translation(Vec3::new(x / width, y / height, 0.0))
            * Mat4::from_scale(Vec3::new(width.recip(), -height.recip(), 1.0));
        let view = view(&placed.placement);
        self.begin();
        for layer in layers {
            let geometry = layer.model.geometry.as_ref()?;
            let transforms = &layer.model.transforms;
            let start = self.bones.len();
            self.layer(
                &geometry.vertices,
                transforms
                    .iter()
                    .map(|bone| screen * Mat4::from(view * *bone)),
                transforms.iter().map(|bone| {
                    if layer.style.ignore_lighting {
                        Mat3::ZERO
                    } else {
                        normal_frame(Mat3::from((view * *bone).matrix3), true)
                    }
                }),
                *icons.get(layer.page)?,
                None,
                layer.style.overlay,
            )?;
            self.style_last_layer(start, &layer.style);
        }
        self.finish(None, |_, _, indices, batches| admit(indices, batches))
    }
}

/// Block space to GUI units toward the viewer's right, up and toward the viewer. A model's front
/// is its negative Z, which an unturned portrait shows.
fn view(placement: &Placement) -> Affine3A {
    let [pitch, yaw, roll] = placement.rotate.map(f32::to_radians);
    let [right, up, toward] = placement.block;
    Affine3A::from_scale(Vec3::new(-right, up, -toward))
        * Affine3A::from_rotation_z(roll)
        * Affine3A::from_rotation_y(yaw)
        * Affine3A::from_rotation_x(-pitch)
}

#[cfg(test)]
mod tests;
