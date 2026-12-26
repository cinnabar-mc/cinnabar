use assets::entity::EngineVariable as V;
use std::borrow::Cow;

use render_api::{SkinAnimation, SkinAnimationKind, SkinGeometrySource};

use super::{pose::LocalDelta, *};

/// One animated persona geometry and texture beside the player's base model.
#[derive(Clone, Debug)]
pub struct SkinRenderLayer {
    pub image: SkinAnimation,
    pub geometry: Arc<assets::SkinGeometry>,
    /// Immutable prepared mesh for this exact animated layer.
    pub mesh: Option<render_model::ActorRigGeometry>,
    pub previous: Arc<[BoneTransform]>,
    pub current: Arc<[BoneTransform]>,
    pub rest: Arc<[BoneTransform]>,
    pub hidden_bones: Arc<[u32]>,
    pub uv_anim: [f32; 4],
}

#[derive(Debug)]
pub(super) struct SkinLayerSkeleton {
    image: SkinAnimation,
    geometry: Arc<assets::SkinGeometry>,
    pub(super) mesh: Option<render_model::ActorRigGeometry>,
    pub(super) bones: Vec<RuntimeBone>,
    pub(super) names: Vec<Box<str>>,
    pub(super) biped: render_model::BipedBones,
    body_indices: Vec<Option<u32>>,
    composition: Arc<pose::Composition>,
    uses_body: bool,
    pub(super) rest: Arc<[BoneTransform]>,
}

impl SkinLayerSkeleton {
    /// Bytes of vertices and parsed polygons this layer keeps allocated.
    pub(super) fn retained_bytes(&self) -> usize {
        self.mesh
            .as_ref()
            .map_or(0, |mesh| size_of_val(mesh.vertices.as_ref()))
            + self.geometry.poly_mesh_bytes()
            + self.composition.heap_bytes()
            + size_of::<pose::Composition>()
            + 2 * size_of::<usize>()
    }

    /// Whether `layer` was posed on this skeleton.
    pub(super) fn poses(&self, layer: &SkinRenderLayer) -> bool {
        self.image.kind == layer.image.kind && self.geometry.digest == layer.geometry.digest
    }

    /// Composes one body's named animation endpoint on this persona skeleton.
    fn compose(
        &self,
        drivers: &[Option<usize>],
        local: &[LocalDelta],
    ) -> Option<Arc<[BoneTransform]>> {
        self.composition
            .compose(&self.bones, |index| {
                drivers
                    .get(index)
                    .copied()
                    .flatten()
                    .and_then(|driver| local.get(driver).copied())
                    .unwrap_or_default()
            })
            .map(Arc::from)
    }
}

/// Resolves each animation image's own named geometry once per skin update.
pub(super) fn parse(
    source: &SkinGeometrySource,
    body: &Arc<assets::SkinGeometry>,
    body_names: &[Box<str>],
) -> Vec<SkinLayerSkeleton> {
    source
        .animations
        .iter()
        .filter_map(|image| {
            let key = image.kind.geometry_key();
            let name = assets::skin_geometry_layer_name(&source.resource_patch, key)?;
            let uses_body = body.identifier.eq_ignore_ascii_case(&name);
            let geometry = if uses_body {
                Arc::clone(body)
            } else {
                Arc::new(
                    assets::parse_skin_geometry_layer(
                        &source.resource_patch,
                        &source.geometry_data,
                        key,
                    )
                    .ok()??,
                )
            };
            let (bones, names) = skeleton(&geometry.bones)?;
            let composition = Arc::new(pose::Composition::new(&bones)?);
            let rest = composition
                .compose(&bones, |_| LocalDelta::default())?
                .into();
            Some(SkinLayerSkeleton {
                composition,
                uses_body,
                biped: render_model::BipedBones::new(&names),
                body_indices: names
                    .iter()
                    .map(|name| {
                        body_names
                            .iter()
                            .position(|body| body == name)
                            .map(|index| index as u32)
                    })
                    .collect(),
                image: image.clone(),
                mesh: render_model::skin_geometry(&geometry, render_model::DIAGNOSTIC_RIG_ID).ok(),
                geometry,
                bones,
                names,
                rest,
            })
        })
        .collect()
}

/// Looks up the compiled pack blink controller that vanilla adds for animated faces.
pub(super) fn blink_controller(layout: &VariableLayout, state: &ActorRigState) -> Option<usize> {
    state
        .skin_skeleton()?
        .prepared
        .layers
        .iter()
        .any(|layer| layer.image.kind == SkinAnimationKind::Face)
        .then_some(())?;
    layout.blink_controller
}

/// Supplies the frame counts and expression mode read by vanilla's persona controllers.
pub(super) fn seed(
    state: &ActorRigState,
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
) {
    let Some(skin) = state.skin_skeleton() else {
        return;
    };
    for layer in &skin.prepared.layers {
        let variable = match layer.image.kind {
            SkinAnimationKind::Face => V::AnimationFramesFace.name(),
            SkinAnimationKind::Body32 => V::AnimationFrames32x32.name(),
            SkinAnimationKind::Body128 => V::AnimationFrames128x128.name(),
        };
        variables.set(
            evaluator.layout.slot(evaluator.assets, variable),
            layer.image.frames as f32,
        );
        if layer.image.kind == SkinAnimationKind::Face {
            variables.set(
                evaluator
                    .layout
                    .slot(evaluator.assets, V::UseBlinkingAnimation.name()),
                f32::from(layer.image.blinking),
            );
        }
    }
}

/// Poses persona layers from the body's current and optional distinct previous local deltas.
pub(super) fn evaluate(
    state: &ActorRigState,
    evaluator: &Evaluator<'_>,
    variables: &MolangVariables,
    (local, previous): (&[LocalDelta], Option<&[LocalDelta]>),
    render: Option<&[RenderTextureLayer]>,
) -> Vec<SkinRenderLayer> {
    let Some(skin) = state.skin_skeleton() else {
        return Vec::new();
    };
    let blinking = variables
        .get(
            evaluator
                .layout
                .slot(evaluator.assets, V::IsBlinking.name()),
        )
        .unwrap_or(0.0);
    skin.prepared
        .layers
        .iter()
        .zip(&skin.layer_drivers)
        .filter_map(|(layer, drivers)| {
            let current = layer.compose(drivers, local)?;
            let previous = match previous {
                Some(local) => layer.compose(drivers, local)?,
                None => Arc::clone(&current),
            };
            let (hidden_bones, uv_anim) = metadata(layer, evaluator, render, blinking);
            Some(SkinRenderLayer {
                image: layer.image.clone(),
                geometry: Arc::clone(&layer.geometry),
                mesh: layer.mesh.clone(),
                previous,
                current,
                rest: Arc::clone(&layer.rest),
                hidden_bones,
                uv_anim,
            })
        })
        .collect()
}

/// Derives atlas and visibility values from the immutable body-to-persona bone map.
fn metadata(
    layer: &SkinLayerSkeleton,
    evaluator: &Evaluator<'_>,
    render: Option<&[RenderTextureLayer]>,
    blinking: f32,
) -> (Arc<[u32]>, [f32; 4]) {
    let hidden = layer
        .names
        .iter()
        .zip(&layer.body_indices)
        .enumerate()
        .filter_map(|(index, (name, body_index))| {
            if layer.uses_body
                && layer.image.kind == SkinAnimationKind::Face
                && !matches!(name.as_ref(), "head" | "hat")
            {
                return Some(index as u32);
            }
            if !evaluator.context.is_local_first_person && matches!(name.as_ref(), "head" | "hat") {
                return None;
            }
            let body_index = (*body_index)?;
            // Controllers drawing their own model hide bones of that model, not the body's.
            render
                .and_then(|layers| layers.iter().find(|layer| layer.geometry.is_none()))
                .is_some_and(|body| body.hidden_bones.binary_search(&body_index).is_ok())
                .then_some(index as u32)
        })
        .collect::<Arc<[_]>>();
    (
        hidden,
        [
            0.0,
            layer.image.uv_offset(
                evaluator.life_tick as f32 * ANIMATION_TICK_SECONDS,
                blinking,
            ),
            1.0,
            if layer.uses_body {
                1.0 / layer.image.frames as f32
            } else {
                1.0
            },
        ],
    )
}

/// Refreshes persona appearance without replacing either completed animation endpoint.
pub(super) fn refresh<'s>(
    state: &'s ActorRigState,
    evaluator: &Evaluator<'_>,
    variables: &MolangVariables,
    render: &[RenderTextureLayer],
    budget: &mut EvalBudget<'_>,
) -> Result<Cow<'s, [SkinRenderLayer]>, EvalError> {
    let Some(skin) = state.skin_skeleton() else {
        return Ok(Cow::Borrowed(&state.skin.layers));
    };
    let blinking = variables
        .get(
            evaluator
                .layout
                .slot(evaluator.assets, V::IsBlinking.name()),
        )
        .unwrap_or(0.0);
    let mut refreshed: Option<Vec<SkinRenderLayer>> = None;
    for (index, old) in state.skin.layers.iter().enumerate() {
        let Some(layer) = skin.prepared.layers.iter().find(|layer| layer.poses(old)) else {
            continue;
        };
        for _ in &layer.names {
            budget.charge_work()?;
        }
        let (hidden_bones, uv_anim) = metadata(layer, evaluator, Some(render), blinking);
        if old.hidden_bones != hidden_bones || old.uv_anim != uv_anim {
            let target = &mut refreshed.get_or_insert_with(|| state.skin.layers.clone())[index];
            target.hidden_bones = hidden_bones;
            target.uv_anim = uv_anim;
        }
    }
    Ok(refreshed.map_or(Cow::Borrowed(&state.skin.layers), Cow::Owned))
}

/// Charges for both persona endpoints before composing the sampled body's pose pair.
pub(super) fn sample(
    state: &ActorRigState,
    evaluator: &Evaluator<'_>,
    variables: &MolangVariables,
    local: (&[LocalDelta], Option<&[LocalDelta]>),
    render: Option<&[RenderTextureLayer]>,
    budget: &mut EvalBudget<'_>,
) -> Result<Vec<SkinRenderLayer>, EvalError> {
    let work: usize = state.skin_skeleton().map_or(0, |skin| {
        skin.prepared
            .layers
            .iter()
            .map(|layer| layer.bones.len())
            .sum()
    });
    let work = work * if local.1.is_some() { 2 } else { 1 };
    if work > budget.work_left {
        return Err(EvalError::ActorBudget);
    }
    budget.work_left -= work;
    Ok(evaluate(state, evaluator, variables, local, render))
}

/// Advances endpoints only on a tick, keeping view refreshes and replaced models separate.
pub(super) fn carry(
    previous: &[SkinRenderLayer],
    next: &mut [SkinRenderLayer],
    reset: bool,
    advance_history: bool,
) {
    if reset {
        return;
    }
    for layer in next {
        if let Some(old) = previous.iter().find(|old| {
            old.image.kind == layer.image.kind && old.geometry.digest == layer.geometry.digest
        }) {
            layer.previous = Arc::clone(if advance_history {
                &old.current
            } else {
                &old.previous
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persona_atlas_advances_at_pack_rate_and_uses_the_controller_blink_value() {
        let mut image = SkinAnimation {
            kind: SkinAnimationKind::Face,
            width: 32,
            height: 64,
            rgba8: Arc::from([]),
            frames: 2,
            blinking: false,
        };
        assert_eq!(image.uv_offset(1.0 / 7.0, 0.0), 0.5);
        assert_eq!(image.uv_offset(2.0 / 7.0, 0.0), 0.0);
        image.blinking = true;
        assert_eq!(image.uv_offset(0.0, 1.0), 0.5);
        assert_eq!(image.uv_offset(1.0 / 7.0, 0.0), 0.0);
    }
}
