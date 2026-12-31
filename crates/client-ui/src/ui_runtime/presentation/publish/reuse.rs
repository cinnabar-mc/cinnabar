//! Repeats the last built frame instead of building it again while nothing it was built from
//! changed.
//!
//! The caller vouches for the revisioned inputs: the UI authority, player state and every
//! presentation input written outside publication. This module checks the rest: the captured
//! publication values, the clock the frame was built at (see [`FrameClock`]) and asynchronous work
//! a build would collect. A frame that drew the player model repeats with only its pose moved.

use super::super::{UiPresentationRuntime, frame_clock::FrameClock, player_preview};
use super::commit::PendingUiPublication;
#[cfg(debug_assertions)]
use render_model::UiRenderInput;
use render_model::{UiPublication, UiRebuildCause, UiRebuildCauses};
use std::sync::Arc;
use ui::{DpiScale, IconRef};

/// Whether publication skips frames that would repeat, and whether it checks them. The checking
/// modes exist only in debug builds, so release publication never compares frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameReuse {
    /// Repeat the last frame without building it.
    Skip,
    /// Build anyway and report a frame that differs from the one it should have repeated.
    #[cfg(debug_assertions)]
    Verify,
    /// Repeat as [`Self::Skip`] does, but build every [`AUDIT_PERIOD`]th repeat in a row and
    /// report a frame that differs from the repeated one: a repeat's replayed bookkeeping that
    /// diverged from what a build would have done shows there.
    #[cfg(debug_assertions)]
    Audit,
    /// Always build.
    Off,
}

/// Consecutive repeats [`FrameReuse::Audit`] lets pass before it builds one to compare.
#[cfg(debug_assertions)]
pub const AUDIT_PERIOD: u32 = 16;

impl Default for FrameReuse {
    /// Debug builds audit repeats; others skip.
    fn default() -> Self {
        #[cfg(debug_assertions)]
        return Self::Audit;
        #[cfg(not(debug_assertions))]
        return Self::Skip;
    }
}

/// The captured publication values a build reads besides its revisioned inputs.
pub(in crate::ui_runtime::presentation) struct CapturedInputs {
    /// The pose is `None` while neither the preview nor the hands show, as nothing draws it.
    preview: (bool, Option<player_preview::PlayerPreviewPose>, bool, bool),
    item_icons: (Option<IconRef>, Option<IconRef>),
    physical_size: [u32; 2],
    dpi_scale: DpiScale,
}

impl CapturedInputs {
    pub(in crate::ui_runtime::presentation) fn of(prepared: &PendingUiPublication) -> Self {
        let preview = &prepared.preview;
        let pose = (preview.shown || preview.hands).then_some(preview.pose);
        Self {
            preview: (preview.ready, pose, preview.shown, preview.hands),
            item_icons: prepared.item_icons,
            physical_size: prepared.physical_size,
            dpi_scale: prepared.dpi_scale,
        }
    }

    /// What differs first besides the preview's pose, or `None` when at most the pose does.
    fn change_besides_pose(
        &self,
        other: &Self,
        skin: &Option<Arc<[u8]>>,
        next_skin: &Option<Arc<[u8]>>,
    ) -> Option<UiRebuildCause> {
        let ((ready, _, shown, hands), (other_ready, _, other_shown, other_hands)) =
            (self.preview, other.preview);
        if self.physical_size != other.physical_size || self.dpi_scale != other.dpi_scale {
            Some(UiRebuildCause::Viewport)
        } else if self.item_icons != other.item_icons {
            Some(UiRebuildCause::ItemIcons)
        } else if (ready, shown, hands) != (other_ready, other_shown, other_hands)
            || match (skin, next_skin) {
                (Some(a), Some(b)) => !Arc::ptr_eq(a, b) && a != b,
                (None, None) => false,
                _ => true,
            }
        {
            Some(UiRebuildCause::PlayerPreview)
        } else {
            None
        }
    }

    /// Whether a drawn player model sways with the time.
    fn preview_sways(&self) -> bool {
        let (ready, _, shown, _) = self.preview;
        ready && shown
    }

    /// Whether the first-person hand rasters show.
    fn hands_shown(&self) -> bool {
        self.preview.3
    }
}

/// How publication uses the last built frame.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Reuse {
    /// It cannot serve, for these causes.
    Build(UiRebuildCauses),
    /// It repeats exactly.
    Repeat,
    /// At most the pose of the player model it drew changed.
    Repose,
}

/// The last successfully built frame's captured inputs and the clock it read.
pub(in crate::ui_runtime::presentation) struct BuiltFrame {
    inputs: CapturedInputs,
    skin: Option<Arc<[u8]>>,
    clock: FrameClock,
    /// Shader motion needs the viewport uniform refreshed, but no UI rebuild.
    next_glint: Option<u64>,
    /// The player model it drew, when it drew one.
    player_model: Option<DrawnModel>,
}

/// The player model a built frame drew.
struct DrawnModel {
    revision: u64,
    gear: player_preview::PreviewEquipment,
}

impl UiPresentationRuntime {
    /// Whether the retained gameplay HUD frame is completely settled at `now_millis` (no animations,
    /// fades, obfuscated glyph rolls, toasts, active overlays, or pending background layouts due),
    /// allowing a fast-replay frame to skip Main UI publication safely.
    ///
    /// The caller checks external revisions, input and viewport changes as for normal reuse.
    pub fn hud_settled_at(&self, now_millis: u64) -> bool {
        let Some(built) = self.publication.built_frame.as_ref() else {
            return false;
        };
        self.publication.frame_reuse != FrameReuse::Off
            && self.publication.gameplay_only
            && self.menu.menu_view.is_none()
            && self.loading_stage.is_none()
            && !self.screens.mod_ui.mod_panel_painting()
            && !self.screens.mod_ui.experience_modal_open()
            && !self.projections.form.preparing
            && !self.projections.preparing_inventory
            && !self.engine_inventory_preparation_pending()
            && built.clock.holds_at(now_millis)
            && built.next_glint.is_none_or(|next| now_millis < next)
            && self.pending_glyph_seed(now_millis).is_none()
            && built.player_model.as_ref().is_none_or(|model| {
                (!built.inputs.preview_sways() || self.hud_doll_settled_between_ticks())
                    && model.revision == self.preview.player_model_revision
            })
            && !self.preview.preview_dirty
            && !self.menu.menu_artwork_dirty
            && !self.gui_models.shield_icons.dirty()
            && !self.gui_models.trim_icons.dirty()
            && !self.images.session_icons.packing_pending()
            && !self.menu.menu_artwork_loader.results_waiting()
            && self.native_pixels_hold_at(now_millis)
            && self.engine.as_deref().is_none_or(|engine| {
                !engine.texture_completions_waiting() && engine.animator().hud_quiet_at(now_millis)
            })
    }

    /// Sets whether publication skips repeated frames.
    pub fn set_frame_reuse(&mut self, reuse: FrameReuse) {
        self.publication.frame_reuse = reuse;
    }

    /// Frames publication built rather than repeated.
    #[cfg(any(test, feature = "test-support"))]
    pub fn frames_built(&self) -> u64 {
        self.publication.frames_built
    }

    /// How the last [`render_prepared_ui`](super::commit::render_prepared_ui) published its
    /// frame, or `None` when it was rejected.
    pub fn last_publication(&self) -> Option<UiPublication> {
        self.publication.last_publication
    }

    /// Repeated frames whose check build drew something else.
    pub fn frame_reuse_mismatches(&self) -> u64 {
        self.publication.frame_reuse_mismatches
    }

    /// How the last built frame serves `inputs` at `now_millis`, given unchanged revisioned
    /// inputs. Collects completed asynchronous work first, as a build would.
    pub(super) fn reuse_for(
        &mut self,
        inputs: &CapturedInputs,
        prepared: &PendingUiPublication,
    ) -> Reuse {
        let now_millis = prepared.now_millis;
        let build = |cause: UiRebuildCause| Reuse::Build(cause.into());
        let first = build(UiRebuildCause::FirstFrame);
        let reuse = self
            .publication
            .built_frame
            .as_ref()
            .map_or(first, |built| {
                if !built.clock.holds_at(now_millis) {
                    return build(if self.hud_paints_kept() {
                        UiRebuildCause::AnimClock
                    } else {
                        UiRebuildCause::AnimReplay
                    });
                }
                if let Some(cause) =
                    built
                        .inputs
                        .change_besides_pose(inputs, &built.skin, &prepared.preview.skin)
                {
                    return build(cause);
                }
                // Skin bytes and all other fields have already been compared above.
                let same_pose = built.inputs.preview.1 == inputs.preview.1;
                match &built.player_model {
                    // Only the hand rasters and a preview raster show the pose without the model.
                    None if same_pose || (self.gui_models.enabled && !inputs.hands_shown()) => {
                        Reuse::Repeat
                    }
                    Some(model)
                        if same_pose
                            && (!inputs.preview_sways()
                                || self.hud_doll_settled_between_ticks())
                            && model.revision == self.preview.player_model_revision =>
                    {
                        Reuse::Repeat
                    }
                    Some(model) if model.gear == self.preview.player_preview_gear => Reuse::Repose,
                    _ => build(UiRebuildCause::PlayerPreview),
                }
            });
        if matches!(reuse, Reuse::Build(_)) {
            return reuse;
        }
        if self.collect_async_work() {
            return build(UiRebuildCause::AsyncWork);
        }
        if !self.native_hud_holds(now_millis) {
            return build(UiRebuildCause::AnimNative);
        }
        reuse
    }

    /// The new draw-only seed when obfuscated text is the only outstanding clock change.
    pub(super) fn pending_glyph_seed(&self, now_millis: u64) -> Option<u64> {
        let built = self.publication.built_frame.as_ref()?;
        let last = built.clock.glyph_seed?;
        let seed = built.clock.glyph_roll(now_millis);
        (seed != last).then_some(seed)
    }

    /// Keeps every other deadline anchored to the last actual frame build.
    pub(super) fn remember_glyph_seed(&mut self, seed: u64) {
        if let Some(built) = &mut self.publication.built_frame {
            built.clock.glyph_seed = Some(seed);
        }
    }

    /// Services background requests and wakes publication for results ready to install.
    fn collect_async_work(&mut self) -> bool {
        // Evaluated in full: each poll installs what it collected, as the build would.
        let artwork = self.menu.menu_artwork_loader.poll();
        let images = self.poll_server_ui_images();
        artwork
            || images
            || self.form_download_finished()
            || (self.projections.preparing_inventory
                && self
                    .engine
                    .as_deref()
                    .is_some_and(|engine| self.screens.containers.preparation_ready(engine)))
            || self.images.session_icons.packing_ready()
            || self.player_list_portraits_waiting()
            || self
                .engine
                .as_deref_mut()
                .is_some_and(|engine| engine.textures.atlas_mut().completions_waiting())
    }

    /// Records the frame just built from `inputs` for later repeats.
    pub(super) fn remember_built(
        &mut self,
        inputs: CapturedInputs,
        skin: Option<Arc<[u8]>>,
        now_millis: u64,
    ) {
        let next_glint = self
            .publication
            .last_input
            .as_ref()
            .filter(|input| {
                input
                    .vertices
                    .iter()
                    .any(|v| v.style_flags & render_model::UI_STYLE_GLINT != 0)
            })
            .map(|_| self.time.clock.cadence().next(now_millis));
        self.publication.built_frame = Some(BuiltFrame {
            inputs,
            skin,
            clock: self.time.clock.clone(),
            next_glint,
            player_model: self.player_model_drawn().then(|| DrawnModel {
                revision: self.preview.player_model_revision,
                gear: self.preview.player_preview_gear.clone(),
            }),
        });
    }

    /// Records that the built frame now shows the player model as `inputs` pose it.
    pub(super) fn remember_reposed(&mut self, inputs: CapturedInputs) {
        if let Some(built) = &mut self.publication.built_frame {
            built.inputs = inputs;
            if let Some(model) = &mut built.player_model {
                model.revision = self.preview.player_model_revision;
            }
        }
    }

    /// Forgets the built frame, so the next publication builds, as after a rejected one.
    pub fn forget_built_frame(&mut self) {
        self.publication.built_frame = None;
    }

    /// Whether held HUD and server form animations still draw the same pixels at `now_millis`,
    /// evaluated before audit/verify checks so frames whose fades changed build normally instead
    /// of failing a check.
    pub(in super::super) fn animations_hold_for_repeat(&self, now_millis: u64) -> bool {
        self.hud_animations_hold(now_millis) && self.form_animations_hold(now_millis)
    }

    /// Why [`Self::animations_hold_for_repeat`] just failed.
    pub(super) fn moved_animation(&self) -> UiRebuildCause {
        let engine = self.engine.as_deref();
        if engine.is_some_and(|engine| engine.animator().fade_moved()) {
            UiRebuildCause::AnimFade
        } else {
            UiRebuildCause::AnimReplay
        }
    }

    /// Finishes the bookkeeping a repeated frame at `now_millis` would have done besides drawing.
    pub(super) fn repeat_built_frame(&mut self, now_millis: u64) {
        if let Some(built) = &mut self.publication.built_frame
            && let Some(next) = &mut built.next_glint
        {
            *next = built.clock.cadence().next(now_millis);
        }
        self.finish_repeated_hud_paints();
        // The replay touched the paints' animation components as their paints would; a build
        // ends its frame by retiring what nothing touched, and so does a repeat.
        self.screens.mod_ui.repeat_panel(now_millis as f64 / 1000.0);
        // OreUI retires untouched controls on end_frame. A repeat keeps the whole menu alive.
        if let Some(engine) = self.engine.as_ref() {
            engine.animator().end_frame();
        }
    }

    /// Whether this repeated frame is built and compared instead: always when verifying, every
    /// [`AUDIT_PERIOD`]th repeat in a row when auditing, never otherwise.
    #[cfg(debug_assertions)]
    pub(super) fn checks_repeat(&mut self) -> bool {
        match self.publication.frame_reuse {
            FrameReuse::Verify => true,
            FrameReuse::Audit => {
                self.publication.repeats_since_check += 1;
                let due = self.publication.repeats_since_check >= AUDIT_PERIOD;
                if due {
                    self.publication.repeats_since_check = 0;
                }
                due
            }
            FrameReuse::Skip | FrameReuse::Off => false,
        }
    }

    /// Reports a check build that drew something other than the frame it should have repeated.
    #[cfg(debug_assertions)]
    pub(super) fn check_repeat(&mut self, repeated: Option<&UiRenderInput>, built: &UiRenderInput) {
        if repeated == Some(built) {
            return;
        }
        self.publication.frame_reuse_mismatches += 1;
        let changed_by = self.time.clock.changed_by();
        tracing::error!(
            mismatches = self.publication.frame_reuse_mismatches,
            ?changed_by,
            "a UI frame published as unchanged differs from a fresh build: an input is missing \
             its revision"
        );
        #[cfg(any(test, feature = "test-support"))]
        panic!("a UI frame published as unchanged differs from a fresh build");
    }
}
