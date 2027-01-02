use std::sync::Arc;

use render_model::ActorVertex;

mod layers;
pub(in crate::ui_runtime::presentation) use layers::Layer;

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
use browser::spawn as spawn_model;
#[cfg(not(target_arch = "wasm32"))]
use native::spawn as spawn_model;

use super::{PlayerPreviewPose, PreviewEquipment, PreviewView, Rig, skin::validated_ui_skin};

#[derive(Clone, Copy, Default)]
pub(super) enum ArmPose {
    #[default]
    Rest,
    Forward,
    Raised,
}

impl ArmPose {
    /// Resolves the resting pose once when preparing the model.
    fn from_patch(patch: &str) -> Self {
        use launcher::dressing_room::{ARMS_OUT_FRONT_CLIP, RAISED_ARM_CLIP};
        let clips = assets::skin_animations(patch);
        match clips.iter().find(|(key, _)| key.as_ref() == "move.arms") {
            Some((_, clip)) if clip.as_ref() == ARMS_OUT_FRONT_CLIP => Self::Forward,
            Some((_, clip)) if clip.as_ref() == RAISED_ARM_CLIP => Self::Raised,
            _ => Self::Rest,
        }
    }

    /// Applies the skin's shoulder rotation before crouching, holding and idle sway.
    pub(super) fn position(self, vertex: ActorVertex) -> [f32; 3] {
        use super::{SHOULDER_PIVOTS, rotate_x, rotate_z};
        match (self, vertex.part) {
            (Self::Forward, part @ (2 | 3)) => {
                let pivot = SHOULDER_PIVOTS[part as usize - 2];
                rotate_x(vertex.position, -std::f32::consts::FRAC_PI_2, pivot)
            }
            (Self::Raised, 2) => {
                let pivot = SHOULDER_PIVOTS[0];
                let raised = rotate_x(vertex.position, std::f32::consts::PI, pivot);
                rotate_z(raised, 17.2f32.to_radians(), pivot)
            }
            _ => vertex.position,
        }
    }
}

#[derive(Default)]
pub(crate) struct MenuPreviewModel {
    source: Option<Arc<render_api::SkinGeometrySource>>,
    /// The launcher skin's texels, which this model's texture coordinates address.
    skin: Option<SelectedSkin>,
    arm_pose: ArmPose,
    pub(crate) vertices: Option<Arc<[ActorVertex]>>,
    pub(in crate::ui_runtime::presentation) layers: Arc<[Layer]>,
    pub(crate) cape: Option<render_api::CapeImage>,
    pub(crate) cosmetics: Vec<cosmetics::Item>,
    pub(crate) cape_key: Option<String>,
    pub(super) bounds: Option<super::fitting::OrbitBounds>,
    body_bounds: Option<super::fitting::OrbitBounds>,
    pending: Option<PendingModel>,
    completed: Option<PreparedModel>,
    rejected: Option<Arc<render_api::SkinGeometrySource>>,
}

struct SelectedSkin {
    source: render_api::SkinRgba8,
    /// `None` for a canvas the preview cannot show.
    page: Option<render_model::UiTexturePage>,
}

impl SelectedSkin {
    fn new(skin: &render_api::StandardSkin) -> Self {
        let pixels = validated_ui_skin(&render_model::ActorSkinPixels {
            width: skin.width,
            height: skin.height,
            rgba8: skin.rgba8.clone(),
        });
        Self {
            source: skin.rgba8.clone(),
            page: pixels.and_then(|pixels| {
                let side = (pixels.len() / 4).isqrt() as u32;
                render_model::UiTexturePage::owned([side; 2], pixels).ok()
            }),
        }
    }
}

/// One changed source in flight; stale results are discarded before publication.
struct PendingModel {
    source: Option<Arc<render_api::SkinGeometrySource>>,
    receiver: crossbeam_channel::Receiver<Option<PreparedModel>>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for PendingModel {
    /// Stops retained browser work when its runtime or request is discarded.
    fn drop(&mut self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

struct PreparedModel {
    layers: Arc<[Layer]>,
    arm_pose: ArmPose,
    source: Option<Arc<render_api::SkinGeometrySource>>,
    vertices: Arc<[ActorVertex]>,
    bounds: Option<super::fitting::OrbitBounds>,
}

/// Compares retained pointers without parsing or hashing on the frame thread.
fn same_source(
    a: Option<&Arc<render_api::SkinGeometrySource>>,
    b: Option<&Arc<render_api::SkinGeometrySource>>,
) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

impl MenuPreviewModel {
    /// Shares the menu pose with equipment while leaving the live HUD actor untouched.
    pub(in crate::ui_runtime::presentation) fn rig(
        &self,
        pose: PlayerPreviewPose,
        view: PreviewView,
        bob: f32,
        holding: [bool; 2],
    ) -> Rig {
        let mut rig = Rig::new(pose, view, bob, holding);
        if view != PreviewView::Hud {
            rig.arm_pose = self.arm_pose;
        }
        rig
    }

    /// Includes the prepared animation envelopes of attached cosmetics.
    pub(super) fn fitted_bounds(&self) -> super::fitting::OrbitBounds {
        let mut bounds = self.bounds.unwrap_or_else(super::fitting::standard);
        for &item in &self.cosmetics {
            let rig = render_model::hats::rig(item);
            if !rig.is_ground_effect()
                && rig.companion().is_none()
                && let Some(frame) = render_model::hats::thumbnail::prepared_frame(item)
            {
                bounds = bounds.with_box(frame.model_bounds());
            }
        }
        bounds
    }

    /// Shares the pair's layout with controls that normally use a fixed player scale.
    pub(in crate::ui_runtime::presentation) fn companion_bounds(
        &self,
    ) -> Option<super::fitting::OrbitBounds> {
        self.bounds?.has_companion().then(|| self.fitted_bounds())
    }

    /// Rebuilds the same envelope on both wardrobe and skin changes.
    fn refresh_bounds(&mut self) {
        let mut bounds = self.body_bounds.unwrap_or_else(super::fitting::standard);
        if self.cape.is_some() {
            bounds = bounds.with_static_geometry(super::cape::rest_vertices());
        }
        for &item in &self.cosmetics {
            if !render_model::hats::rig(item).is_ground_effect() {
                bounds = bounds.with_cosmetic(item);
            }
        }
        self.bounds = Some(bounds);
    }

    /// Keeps the current model while only texture or cape inputs change.
    fn body_matches(&self, skin: &render_api::StandardSkin) -> bool {
        same_source(self.source.as_ref(), skin.geometry.as_ref())
    }

    /// Whether the retained texels are `skin`'s.
    fn skin_matches(&self, skin: &render_api::StandardSkin) -> bool {
        self.skin
            .as_ref()
            .is_some_and(|retained| retained.source == skin.rgba8)
    }
}

impl super::UiPresentationRuntime {
    /// The launcher skin's page, while the player's own page holds another skin.
    pub(in crate::ui_runtime::presentation) fn selected_skin(
        &self,
    ) -> Option<&render_model::UiTexturePage> {
        let selected = self
            .preview
            .menu_preview_model
            .skin
            .as_ref()?
            .page
            .as_ref()?;
        let worn = self.gui_models.skin.as_ref();
        worn.is_none_or(|worn| worn.identity() != selected.identity())
            .then_some(selected)
    }

    /// Updates headwear without reloading skin geometry or regenerating skin textures.
    /// Whether the cosmetics changed.
    pub fn set_preview_cosmetics(&mut self, items: &[cosmetics::Item]) -> bool {
        if self.preview.menu_preview_model.cosmetics == items {
            return false;
        }
        self.preview.menu_preview_model.cosmetics = items.to_vec();
        self.preview.menu_preview_model.refresh_bounds();
        self.publication.last_frame = None;
        self.preview.player_preview_source_hash = None;
        self.sync_equipped_cosmetic_artwork();
        true
    }

    /// Whether [`Self::set_menu_preview_skin`] would change nothing and report the model ready:
    /// the model already shows `skin` with no other preparation left to cancel.
    pub fn menu_preview_skin_shown(&self, skin: &render_api::StandardSkin) -> bool {
        let cape = skin.cape.as_ref().filter(|cape| cape.is_valid());
        self.preview
            .menu_preview_model
            .pending
            .as_ref()
            .is_none_or(|pending| {
                same_source(pending.source.as_ref(), skin.geometry.as_ref())
                    || pending.cancelled.load(std::sync::atomic::Ordering::Relaxed)
            })
            && self.preview.menu_preview_model.body_matches(skin)
            && self.preview.menu_preview_model.skin_matches(skin)
            && super::cape::same(self.preview.menu_preview_model.cape.as_ref(), cape)
    }

    /// Publishes a worker-built model, retaining the previous preview while a changed source prepares.
    pub fn set_menu_preview_skin(&mut self, skin: &render_api::StandardSkin) -> bool {
        if let Some(pending) = &self.preview.menu_preview_model.pending
            && !same_source(pending.source.as_ref(), skin.geometry.as_ref())
        {
            pending
                .cancelled
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let cape = skin.cape.as_ref().filter(|cape| cape.is_valid());
        let body_matches = self.preview.menu_preview_model.body_matches(skin);
        let cape_matches = super::cape::same(self.preview.menu_preview_model.cape.as_ref(), cape);
        let skin_matches = self.preview.menu_preview_model.skin_matches(skin);
        if body_matches && cape_matches && skin_matches {
            return true;
        }
        let (vertices, body_bounds, layers, arm_pose) = if body_matches {
            (
                self.preview.menu_preview_model.vertices.clone(),
                self.preview.menu_preview_model.body_bounds,
                self.preview.menu_preview_model.layers.clone(),
                self.preview.menu_preview_model.arm_pose,
            )
        } else {
            let Some(prepared) = self.preview.menu_preview_model.prepare(skin) else {
                return false;
            };
            (
                Some(prepared.vertices),
                prepared.bounds,
                prepared.layers,
                prepared.arm_pose,
            )
        };
        let update_layers = !body_matches
            && (!layers.is_empty() || !self.preview.menu_preview_model.layers.is_empty());
        self.preview.menu_preview_model = MenuPreviewModel {
            layers,
            arm_pose,
            cosmetics: self.preview.menu_preview_model.cosmetics.clone(),
            source: skin.geometry.clone(),
            skin: if skin_matches {
                self.preview.menu_preview_model.skin.take()
            } else {
                Some(SelectedSkin::new(skin))
            },
            cape_key: if cape_matches {
                self.preview.menu_preview_model.cape_key.clone()
            } else {
                cape.map(super::super::menu_artwork::cape_texture_key)
            },
            cape: cape.cloned(),
            bounds: None,
            body_bounds,
            vertices,
            pending: self.preview.menu_preview_model.pending.take(),
            completed: None,
            rejected: None,
        };
        self.preview.menu_preview_model.refresh_bounds();
        if update_layers {
            self.sync_artwork_set(self.menu.menu_artwork_set.clone());
        }
        self.preview.player_preview_source_hash = None;
        self.publication.last_frame = None;
        if !skin_matches && self.gui_models.enabled {
            self.rebuild_dynamic_textures();
        }
        true
    }
}

impl MenuPreviewModel {
    /// Admits one source at a time and never waits for an unfinished preparation.
    fn prepare(&mut self, skin: &render_api::StandardSkin) -> Option<PreparedModel> {
        if same_source(self.rejected.as_ref(), skin.geometry.as_ref()) && self.rejected.is_some() {
            return None;
        }
        if let Some(pending) = &self.pending {
            match pending.receiver.try_recv() {
                Ok(prepared) => {
                    if prepared.is_none()
                        && !pending.cancelled.load(std::sync::atomic::Ordering::Relaxed)
                    {
                        self.rejected = pending.source.clone();
                    }
                    self.completed = prepared;
                    self.pending = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => return None,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.pending = None;
                }
            }
        }
        if let Some(prepared) = self.completed.take()
            && same_source(prepared.source.as_ref(), skin.geometry.as_ref())
        {
            return Some(prepared);
        }
        if self.rejected.is_some() && same_source(self.rejected.as_ref(), skin.geometry.as_ref()) {
            return None;
        }
        let source = skin.geometry.clone();
        let skin = skin.clone();
        let (sender, receiver) = crossbeam_channel::bounded(1);
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        if spawn_model(skin, sender, cancelled.clone()).is_err() {
            self.rejected = source;
            return None;
        }
        self.pending = Some(PendingModel {
            source,
            receiver,
            cancelled,
        });
        None
    }
}

/// Builds immutable preview vertices only on a worker or in a synchronous fixture.
fn model_vertices(skin: &render_api::StandardSkin) -> Option<Arc<[ActorVertex]>> {
    #[cfg(test)]
    BUILT_ON_THIS_THREAD.with(|built| built.set(built.get() + 1));
    let Some(source) = skin
        .geometry
        .as_ref()
        .filter(|source| source.geometry_data.trim() != "null")
    else {
        let mut vertices = render_model::standard_biped_vertices();
        vertices.extend(render_model::standard_biped_overlay_vertices());
        return Some(vertices.into());
    };
    let geometry =
        assets::parse_skin_geometry(&source.resource_patch, &source.geometry_data).ok()??;
    let rig = render_model::skin_geometry(&geometry, render_model::EntityRigId(0)).ok()?;
    let parts: Vec<_> = (0..geometry.bones.len())
        .map(|index| part(&geometry, index))
        .collect();
    Some(
        rig.vertices
            .iter()
            .map(|vertex| preview_vertex(vertex, &parts))
            .collect::<Vec<_>>()
            .into(),
    )
}

/// Converts the actor rig into the preview's facing and body-part convention.
fn preview_vertex(vertex: &render_model::ActorRigVertex, parts: &[u32]) -> ActorVertex {
    ActorVertex {
        position: [-vertex.position[0], vertex.position[1], -vertex.position[2]],
        uv: vertex.uv,
        part: parts[vertex.bone_index as usize],
    }
}

/// Maps a custom bone to its nearest named player part for the preview pose.
fn part(geometry: &assets::SkinGeometry, mut index: usize) -> u32 {
    for _ in 0..geometry.bones.len() {
        let bone = &geometry.bones[index];
        if let Some(part) = ["head", "body", "rightArm", "leftArm", "rightLeg", "leftLeg"]
            .iter()
            .position(|name| bone.name.eq_ignore_ascii_case(name))
        {
            return part as u32;
        }
        let Some(parent) = bone.parent.as_deref().and_then(|parent| {
            geometry
                .bones
                .iter()
                .position(|bone| bone.name.eq_ignore_ascii_case(parent))
        }) else {
            break;
        };
        index = parent;
    }
    1
}

/// Builds gallery artwork from the selected skin's original texels and model.
pub fn render_skin_thumbnail(skin: &render_api::StandardSkin) -> Option<Vec<u8>> {
    let pixels = validated_ui_skin(&render_model::ActorSkinPixels {
        width: skin.width,
        height: skin.height,
        rgba8: skin.rgba8.clone(),
    })?;
    Some(super::render_body_with_cape(
        &model_vertices(skin)?,
        &pixels,
        &Rig::new(
            PlayerPreviewPose::default(),
            super::MenuPreviewConfig::MENU.view([0.0; 2]),
            0.0,
            [false; 2],
        ),
        &PreviewEquipment::default(),
        skin.cape.as_ref(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn skin(arm_width: f32) -> render_api::StandardSkin {
        let arm_min = -4.0 - arm_width;
        let geometry = serde_json::json!({
            "format_version":"1.12.0",
            "minecraft:geometry":[{
                "description":{"identifier":"geometry.preview.fixture","texture_width":64,"texture_height":64},
                "bones":[
                    {"name":"head","pivot":[0,24,0],"cubes":[{"origin":[-4,24,-4],"size":[8,8,8],"uv":[0,0]}]},
                    {"name":"body","pivot":[0,24,0],"cubes":[{"origin":[-4,12,-2],"size":[8,12,4],"uv":[16,16]}]},
                    {"name":"rightArm","pivot":[-5,22,0],"cubes":[{"origin":[arm_min,12,-2],"size":[arm_width,12,4],"uv":[40,16]}]},
                    {"name":"leftArm","pivot":[5,22,0],"cubes":[{"origin":[4,12,-2],"size":[arm_width,12,4],"uv":[32,48]}]},
                    {"name":"rightLeg","pivot":[-2,12,0],"cubes":[{"origin":[-4,0,-2],"size":[4,12,4],"uv":[0,16]}]},
                    {"name":"leftLeg","pivot":[2,12,0],"cubes":[{"origin":[0,0,-2],"size":[4,12,4],"uv":[16,48]}]}
                ]
            }]
        });
        render_api::StandardSkin {
            width: 64,
            height: 64,
            rgba8: vec![255; 64 * 64 * 4].into(),
            cape: None,
            geometry: Some(Arc::new(render_api::SkinGeometrySource {
                resource_patch: r#"{"geometry":{"default":"geometry.preview.fixture"}}"#.into(),
                geometry_data: geometry.to_string().into(),
                animations: Arc::from([]),
            })),
        }
    }

    /// Awaits this fixture's own model job without relying on frame timing.
    fn select(runtime: &mut super::super::UiPresentationRuntime, skin: &render_api::StandardSkin) {
        while !runtime.set_menu_preview_skin(skin) {
            let pending = runtime
                .preview
                .menu_preview_model
                .pending
                .take()
                .expect("model worker");
            runtime.preview.menu_preview_model.completed = pending.receiver.recv().unwrap();
            assert!(runtime.set_menu_preview_skin(skin));
        }
    }

    #[test]
    fn menu_layers_advance_independently_and_clear_with_the_skin() {
        use render_api::{SkinAnimation, SkinAnimationKind};
        let mut runtime =
            super::super::UiPresentationRuntime::new(ui_engine::test_support::fixture_font())
                .unwrap();
        runtime.enable_player_preview();
        let plain = skin(4.0);
        let mut animated = plain.clone();
        let source = Arc::make_mut(animated.geometry.as_mut().unwrap());
        source.resource_patch = serde_json::json!({"geometry":{
            "default":"geometry.preview.fixture",
            "animated_face":"geometry.preview.fixture",
            "animated_32x32":"geometry.preview.fixture"
        }, "animations":{"move.arms":launcher::dressing_room::ARMS_OUT_FRONT_CLIP}})
        .to_string()
        .into();
        let mut pixels = [20, 30, 40, 255].repeat(32 * 32);
        pixels.extend([70, 80, 90, 255].repeat(32 * 32));
        let face = SkinAnimation {
            kind: SkinAnimationKind::Face,
            width: 32,
            height: 64,
            rgba8: pixels.into(),
            frames: 2,
            blinking: true,
        };
        let body = SkinAnimation {
            kind: SkinAnimationKind::Body32,
            blinking: false,
            ..face.clone()
        };
        source.animations = [face, body].into();
        select(&mut runtime, &animated);
        runtime.finish_menu_artwork();
        let layers = &runtime.preview.menu_preview_model.layers;
        assert_eq!(layers.len(), 2);
        assert!(layers[0].vertices.iter().all(|v| v.part == 0));
        let rig = runtime.preview.menu_preview_model.rig(
            PlayerPreviewPose::default(),
            PreviewView::default(),
            0.0,
            [false; 2],
        );
        for mesh in [
            runtime
                .preview
                .menu_preview_model
                .vertices
                .as_deref()
                .unwrap(),
            layers[1].vertices.as_slice(),
        ] {
            for arm in [2, 3] {
                assert!(
                    mesh.iter()
                        .any(|v| v.part == arm && rig.project(*v).world[2] > 0.5)
                );
            }
        }
        for (index, layer) in layers.iter().enumerate() {
            use crate::ui_runtime::presentation::frame_clock::FrameClock;
            let icon = runtime.menu_artwork_icon(&layer.key).unwrap();
            let first = layer.frame(icon, &FrameClock::new(0));
            let later = layer.frame(icon, &FrameClock::new(150));
            let second = if index == 0 {
                assert_eq!(first, later);
                layer.frame(icon, &FrameClock::new(3_900))
            } else {
                later
            };
            let page = &runtime.images.textures.pages()[usize::from(icon.page)];
            let sample = |frame: ui::IconRef| {
                let x = usize::from(frame.uv[0]);
                let y = usize::from(frame.uv[1]);
                page.pixels()[(y * page.dimensions()[0] as usize + x) * 4]
            };
            assert_eq!((sample(first), sample(second)), (20, 70));
            let mut clock = FrameClock::new(0);
            let mut shown = layer.frame(icon, &clock);
            for ms in 1..=8_000 {
                let expected = layer.frame(icon, &FrameClock::new(ms));
                assert_eq!(
                    clock.holds_at(ms),
                    shown == expected,
                    "layer {index}, {ms} ms"
                );
                if expected != shown {
                    clock.restart(ms);
                    shown = layer.frame(icon, &clock);
                    assert!(clock.holds_at(ms));
                }
            }
        }
        select(&mut runtime, &plain);
        assert!(runtime.preview.menu_preview_model.layers.is_empty());
    }

    #[test]
    fn changed_preview_models_prepare_off_the_frame_thread_and_keep_the_previous_model() {
        let mut runtime =
            super::super::UiPresentationRuntime::new(ui_engine::test_support::fixture_font())
                .unwrap();
        let before = BUILT_ON_THIS_THREAD.with(std::cell::Cell::get);
        let wide = skin(4.0);
        select(&mut runtime, &wide);
        let previous = runtime.preview.menu_preview_model.vertices.clone().unwrap();
        let slim = skin(3.0);
        assert!(!runtime.set_menu_preview_skin(&slim));
        assert!(Arc::ptr_eq(
            &previous,
            runtime
                .preview
                .menu_preview_model
                .vertices
                .as_ref()
                .unwrap()
        ));
        select(&mut runtime, &slim);
        assert!(!Arc::ptr_eq(
            &previous,
            runtime
                .preview
                .menu_preview_model
                .vertices
                .as_ref()
                .unwrap()
        ));
        assert_eq!(BUILT_ON_THIS_THREAD.with(std::cell::Cell::get), before);
        let ready = runtime.preview.menu_preview_model.vertices.clone().unwrap();
        select(&mut runtime, &slim);
        assert!(Arc::ptr_eq(
            &ready,
            runtime
                .preview
                .menu_preview_model
                .vertices
                .as_ref()
                .unwrap()
        ));
    }

    #[test]
    fn superseded_preview_work_never_replaces_the_latest_selected_model() {
        let mut runtime =
            super::super::UiPresentationRuntime::new(ui_engine::test_support::fixture_font())
                .unwrap();
        let initial = skin(4.0);
        select(&mut runtime, &initial);
        let previous = runtime.preview.menu_preview_model.vertices.clone().unwrap();
        let obsolete = skin(3.0);
        let latest = skin(2.0);
        assert!(!runtime.set_menu_preview_skin(&obsolete));
        test_time::eventually("latest selected preview replaces superseded work", || {
            let ready = runtime.set_menu_preview_skin(&latest);
            if !ready {
                assert!(Arc::ptr_eq(
                    &previous,
                    runtime
                        .preview
                        .menu_preview_model
                        .vertices
                        .as_ref()
                        .unwrap()
                ));
            }
            ready
        });
        assert_eq!(
            runtime.preview.menu_preview_model.vertices.as_deref(),
            model_vertices(&latest).as_deref()
        );
    }

    #[test]
    fn returning_to_the_displayed_skin_cancels_obsolete_preview_work() {
        let mut runtime =
            super::super::UiPresentationRuntime::new(ui_engine::test_support::fixture_font())
                .unwrap();
        let displayed = skin(4.0);
        select(&mut runtime, &displayed);
        assert!(!runtime.set_menu_preview_skin(&skin(3.0)));
        let cancelled = runtime
            .preview
            .menu_preview_model
            .pending
            .as_ref()
            .unwrap()
            .cancelled
            .clone();
        assert!(runtime.set_menu_preview_skin(&displayed));
        assert!(cancelled.load(std::sync::atomic::Ordering::Relaxed));
        assert!(
            runtime.menu_preview_skin_shown(&displayed),
            "cancelled work must not make every frame set the skin again"
        );
    }

    #[test]
    fn selected_skin_geometry_changes_the_gallery_outline() {
        let wide = render_skin_thumbnail(&skin(4.0)).unwrap();
        let slim = render_skin_thumbnail(&skin(3.0)).unwrap();
        assert!(wide != slim, "the selected model changes the rendered arms");
        let opaque = |image: &[u8]| {
            image
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[3] != 0)
                .count()
        };
        assert!(opaque(&slim) < opaque(&wide));
    }

    #[test]
    fn selected_cape_changes_the_character_thumbnail_without_changing_the_skin() {
        let bare = skin(4.0);
        let mut caped = bare.clone();
        caped.cape = Some(render_api::CapeImage {
            width: 64,
            height: 32,
            rgba8: [17, 229, 61, 255].repeat(64 * 32).into(),
        });
        let bare_thumbnail = render_skin_thumbnail(&bare).unwrap();
        let caped_thumbnail = render_skin_thumbnail(&caped).unwrap();
        assert!(
            bare_thumbnail != caped_thumbnail,
            "an attached cape contributes geometry with its own texels"
        );
        assert_eq!(bare.rgba8, caped.rgba8);
    }

    #[test]
    fn cape_changes_keep_the_body_model_and_unchanged_cape_keeps_the_render_cache() {
        let mut runtime =
            super::super::UiPresentationRuntime::new(ui_engine::test_support::fixture_font())
                .expect("diagnostic presentation");
        let mut skin = skin(4.0);
        select(&mut runtime, &skin);
        let body = runtime.preview.menu_preview_model.vertices.clone().unwrap();
        skin.cape = Some(render_api::CapeImage {
            width: 64,
            height: 32,
            rgba8: vec![255; 64 * 32 * 4].into(),
        });
        select(&mut runtime, &skin);
        assert!(Arc::ptr_eq(
            &body,
            runtime
                .preview
                .menu_preview_model
                .vertices
                .as_ref()
                .unwrap()
        ));
        assert!(runtime.preview.menu_preview_model.cape_key.is_some());
        runtime.preview.player_preview_source_hash = Some([17; 32]);
        select(&mut runtime, &skin.clone());
        assert_eq!(runtime.preview.player_preview_source_hash, Some([17; 32]));
        skin.cape = None;
        select(&mut runtime, &skin);
        assert!(runtime.preview.menu_preview_model.cape.is_none());
        assert!(runtime.preview.menu_preview_model.cape_key.is_none());
        assert!(Arc::ptr_eq(
            &body,
            runtime
                .preview
                .menu_preview_model
                .vertices
                .as_ref()
                .unwrap()
        ));
    }

    #[test]
    fn gesture_paper_doll_tracks_pointer_without_tilting_the_body() {
        let data = std::collections::BTreeMap::from([
            ("rotation".into(), serde_json::json!("gesture_x")),
            ("starting_rotation".into(), serde_json::json!(30.0)),
            ("camera_tilt_degrees".into(), serde_json::json!(-10.0)),
        ]);
        let (view, _) = super::super::renderer_frame(
            "paper_doll_renderer",
            &data,
            [100.0, 100.0, 300.0, 400.0],
            2.0,
            Some([0.0, 0.0]),
        );
        let [body, head, pitch, tilt] = view.angles();
        assert_eq!(
            body, 30.0,
            "pointer hover preserves the authored body rotation"
        );
        assert_eq!(
            tilt, -10.0,
            "pointer hover preserves the authored camera tilt"
        );
        assert_ne!(
            head, body,
            "the head turns independently toward the pointer"
        );
        assert_ne!(pitch, 0.0, "the head also follows the pointer vertically");
    }
}

#[cfg(test)]
thread_local! { static BUILT_ON_THIS_THREAD: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

#[cfg(test)]
mod ground_tests {
    use crate::ui_runtime::presentation::UiPresentationRuntime;
    #[test]
    fn equipping_a_ground_item_preserves_the_character_frame() {
        let mut runtime =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        let control = [0.0, 0.0, 200.0, 300.0];
        let expected = super::super::fitting::standard().frame(control, 15.0);
        runtime.set_preview_cosmetics(&[render_model::hats::fixture::ground_effect()]);
        assert_eq!(
            runtime
                .preview
                .menu_preview_model
                .bounds
                .unwrap()
                .frame(control, 15.0),
            expected
        );
    }
}
