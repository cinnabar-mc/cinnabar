//! Pure UI rasterization, layout and publication after input enqueue.
use {
    super::reuse::{CapturedInputs, FrameReuse, Reuse},
    super::*,
    render_model::{UiPublication, UiRebuildCause, UiRebuildCauses},
    ui::IconRef,
};

pub struct PreviewCapture {
    pub skin: Option<Arc<[u8]>>,
    /// Model and texels publish together once the menu worker has completed.
    pub ready: bool,
    pub pose: player_preview::PlayerPreviewPose,
    pub shown: bool,
    pub hands: bool,
}

/// The authority and viewport captured before input is enqueued.
pub struct PendingUiPublication {
    pub inventory: crate::ui_runtime::presentation_snapshot::PresentationInventory,
    pub preview: PreviewCapture,
    pub item_icons: (Option<IconRef>, Option<IconRef>),
    pub now_millis: u64,
    pub physical_size: [u32; 2],
    pub dpi_scale: DpiScale,
}

/// Renders the captured UI without observing this frame's post-capture inventory changes, or
/// returns `None` when the last frame repeats unchanged. A frame where only the HUD's paper doll
/// moved publishes the last one with new model poses. `changed` is the caller's word on which of
/// `runtime`, `player_runtime` and the presentation inputs written outside publication changed
/// since the last call; empty when none did.
pub fn render_prepared_ui(
    player_runtime: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    presentation: &mut UiPresentationRuntime,
    prepared: PendingUiPublication,
    changed: UiRebuildCauses,
) -> Result<Option<UiRenderInput>, UiPresentationError> {
    // Name tags draw outside the frame and animate whether or not it is built.
    presentation
        .nametags
        .nametag_atlas
        .set_animation_seed(presentation.time.clock.glyph_roll(prepared.now_millis));
    presentation.publication.last_publication = None;
    let inputs = CapturedInputs::of(&prepared);
    // Poll once before deciding whether to audit a repeat. A result arriving during
    // the audit belongs to the next publication, just as it does on a skipped frame.
    let menu_ready = presentation.projections.form.preparing
        && presentation
            .engine
            .as_deref_mut()
            .is_some_and(|engine| engine.poll_form_layout());
    let reuse = if !changed.is_empty() {
        Reuse::Build(changed)
    } else if menu_ready {
        Reuse::Build(UiRebuildCause::AsyncWork.into())
    } else if presentation.publication.frame_reuse == FrameReuse::Off {
        Reuse::Build(UiRebuildCause::ReuseCheck.into())
    } else {
        presentation.reuse_for(&inputs, &prepared)
    };
    let glyph_seed = presentation.pending_glyph_seed(prepared.now_millis);
    let reposed = if reuse == Reuse::Repose {
        sync_preview(presentation, &prepared.preview, prepared.now_millis);
        presentation.repose_last_frame()
    } else {
        None
    };
    let reuses = (reuse == Reuse::Repeat || reposed.is_some())
        && presentation.animations_hold_for_repeat(prepared.now_millis);
    #[cfg(debug_assertions)]
    let check = reuses && glyph_seed.is_none() && presentation.checks_repeat();
    #[cfg(not(debug_assertions))]
    let check = false;
    if !reuses
        && (reuse == Reuse::Repeat || reposed.is_some())
        && presentation.publication.frame_reuse == FrameReuse::Skip
        && presentation.moved_animation() == UiRebuildCause::AnimFade
        && let Some(input) = presentation.patch_hud_fades(
            prepared.now_millis,
            prepared.dpi_scale,
            glyph_seed,
            reposed.as_ref(),
        )
    {
        presentation.repeat_built_frame(prepared.now_millis);
        if reposed.is_some() {
            presentation.remember_reposed(inputs);
        }
        if let Some(seed) = glyph_seed {
            presentation.remember_glyph_seed(seed);
        }
        tracing::trace!(target: "ui_clock", "patched HUD fades without frame assembly");
        presentation.publication.last_publication =
            Some(UiPublication::Built(UiRebuildCause::AnimFade.into()));
        return Ok(Some(input));
    }
    if reuses && let Some(seed) = glyph_seed {
        if presentation.publication.frame_reuse == FrameReuse::Skip
            && let Some(input) =
                presentation.reroll_glyphs(seed, prepared.dpi_scale, reposed.as_ref())
        {
            presentation.repeat_built_frame(prepared.now_millis);
            if reposed.is_some() {
                presentation.remember_reposed(inputs);
            }
            presentation.remember_glyph_seed(seed);
            tracing::trace!(target: "ui_clock", seed, "patched HUD glyphs without frame assembly");
            presentation.publication.last_publication =
                Some(UiPublication::Built(UiRebuildCause::AnimClock.into()));
            return Ok(Some(input));
        }
    } else if reuses && !check {
        presentation.repeat_built_frame(prepared.now_millis);
        let published = reposed.and_then(|reposed| {
            presentation.remember_reposed(inputs);
            presentation.publish_reposed(reposed)
        });
        presentation.publication.last_publication = Some(match published {
            Some(_) => UiPublication::PoseOnly,
            None => UiPublication::Repeated,
        });
        return Ok(published);
    }
    let causes = match reuse {
        Reuse::Build(causes) => causes,
        _ if glyph_seed.is_some() && reuses => UiRebuildCause::AnimClock.into(),
        _ if check => UiRebuildCause::ReuseCheck.into(),
        Reuse::Repose if reposed.is_none() => UiRebuildCause::PlayerPreview.into(),
        // A HUD paint's animation would draw differently after all.
        Reuse::Repeat | Reuse::Repose => presentation.moved_animation().into(),
    };
    #[cfg(debug_assertions)]
    let repeated = check
        .then(|| {
            if let Some(reposed) = reposed {
                presentation.publish_reposed(reposed);
            }
            presentation.publication.last_input.clone()
        })
        .flatten();
    let inputs_changed = !changed.is_empty() || presentation.publication.built_frame.is_none();
    // Repeats and pose-only frames already matched the retained skin by identity or bytes.
    let skin = prepared.preview.skin.clone();
    let now_millis = prepared.now_millis;
    let previous_revision = presentation.publication.revision;
    match build_prepared_ui(
        player_runtime,
        runtime,
        presentation,
        prepared,
        inputs_changed,
    ) {
        Ok(None) => {
            presentation.forget_built_frame();
            presentation.publication.last_publication = Some(UiPublication::Repeated);
            Ok(None)
        }
        Ok(Some(input)) => {
            if causes.contains(UiRebuildCause::AnimClock)
                || causes.contains(UiRebuildCause::AnimFade)
                || causes.contains(UiRebuildCause::AnimReplay)
            {
                tracing::trace!(target: "ui_clock", ?causes, ?glyph_seed, changed = input.revision != previous_revision, "assembled UI for animation");
            }
            #[cfg(debug_assertions)]
            if check {
                presentation.check_repeat(repeated.as_ref(), &input);
            }
            presentation.remember_built(inputs, skin, now_millis);
            presentation.publication.frames_built += 1;
            presentation.publication.last_publication = Some(UiPublication::Built(causes));
            Ok(Some(input))
        }
        Err(error) => {
            presentation.forget_built_frame();
            Err(error)
        }
    }
}

/// Poses the player model as captured, once its skin is ready.
fn sync_preview(
    presentation: &mut UiPresentationRuntime,
    preview: &PreviewCapture,
    now_millis: u64,
) {
    if preview.ready {
        let now_millis = if presentation.gui_models.enabled {
            now_millis
        } else {
            presentation.time.clock.hud_sample(now_millis)
        };
        presentation.sync_player_preview(
            preview.skin.as_deref(),
            preview.pose,
            preview.shown,
            preview.hands,
            now_millis as f64 / 1000.0,
        );
    }
}

/// Builds the captured UI at the captured clock.
fn build_prepared_ui(
    player_runtime: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    presentation: &mut UiPresentationRuntime,
    prepared: PendingUiPublication,
    inputs_changed: bool,
) -> Result<Option<UiRenderInput>, UiPresentationError> {
    let preview = prepared.preview;
    sync_preview(presentation, &preview, prepared.now_millis);
    let raster_sways = preview.ready && preview.shown && !presentation.gui_models.enabled;
    let icon = presentation.player_preview_icon();
    let (left, right) = presentation.player_hand_icons();
    presentation.hud.hud_frame.player_preview = icon;
    presentation.hud.hud_frame.left_hand = left.filter(|_| preview.hands);
    presentation.hud.hud_frame.right_hand = right.filter(|_| preview.hands);
    if let Some(menu) = presentation.menu.menu_view.as_mut()
        && menu.profile_icon != icon
    {
        Arc::make_mut(menu).profile_icon = icon;
    }
    publish_item_viewmodels(presentation, prepared.item_icons);
    runtime
        .with_presentation_inventory(
            player_runtime,
            prepared.inventory,
            |runtime, player_runtime| {
                if presentation.publication.frame_reuse != FrameReuse::Off
                    && presentation.opening_container(
                        player_runtime,
                        runtime,
                        prepared.physical_size,
                        prepared.dpi_scale,
                    )
                {
                    return Ok(None);
                }
                presentation
                    .build_frame(
                        player_runtime,
                        runtime,
                        prepared.now_millis,
                        prepared.physical_size,
                        prepared.dpi_scale,
                        Some(inputs_changed),
                    )
                    .map(Some)
            },
        )
        .inspect(|_| {
            // A pack can omit the paper doll even when capture requested it.
            if raster_sways && presentation.publication.preview_visible {
                presentation.time.clock.hud_millis();
            }
        })
}

/// Renders the captured held-item icons and updates the frame's raster references.
fn publish_item_viewmodels(
    presentation: &mut UiPresentationRuntime,
    (held, offhand): (Option<IconRef>, Option<IconRef>),
) {
    if !presentation.hud.hud_frame.owns_viewmodel() {
        presentation.hud.hud_frame.held_item_icon = None;
        presentation.hud.hud_frame.offhand_viewmodel_icon = None;
        return;
    }
    presentation.set_item_viewmodels(held, offhand);
    let (held, offhand) = presentation.item_viewmodel_icons();
    presentation.hud.hud_frame.held_item_icon = held;
    presentation.hud.hud_frame.offhand_viewmodel_icon = offhand;
}

/// Runs both HUD phases together for offline witnesses.
#[cfg(any(test, feature = "test-support"))]
pub fn refresh_hud_frame(
    player_runtime: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    presentation: &mut UiPresentationRuntime,
    world: Option<client_world::ui_read::InventoryUi<'_>>,
    perspective: semantic_input::PerspectiveMode,
    now_millis: u64,
) {
    let icons = capture_hud_frame(
        player_runtime,
        runtime,
        presentation,
        world,
        perspective == semantic_input::PerspectiveMode::FirstPerson,
        now_millis,
        ItemIconFrames::default(),
    )
    .icons;
    presentation.hud.hud_frame.player_preview = presentation.player_preview_icon();
    (
        presentation.hud.hud_frame.left_hand,
        presentation.hud.hud_frame.right_hand,
    ) = presentation.player_hand_icons();
    publish_item_viewmodels(presentation, icons);
}

impl UiPresentationRuntime {
    /// Publishes a built frame with the vertex checks from this presentation.
    pub fn publish_frame(
        &self,
        scene: &mut render_model::UiRenderScene,
        input: UiRenderInput,
        stats: &render_model::UiRenderStats,
    ) -> Result<(), render_model::UiRenderReject> {
        scene.publish_with(input, stats, Some(&self.publication.vertex_buffers))
    }

    /// Returns the previous frame when only the revision would differ, so the
    /// renderer keeps its accepted publication and skips re-uploading.
    pub(in crate::ui_runtime::presentation) fn stabilize_revision(
        &mut self,
        mut input: UiRenderInput,
    ) -> UiRenderInput {
        if let Some(previous) = &self.publication.last_input {
            input.revision = previous.revision;
            if (input.shares_draw_buffers(previous) && Arc::ptr_eq(&input.models, &previous.models))
                || *previous == input
            {
                return previous.clone();
            }
        }
        self.advance_revision(input)
    }

    /// Publishes `input`, known to differ from the last frame's, under the next revision.
    pub(in crate::ui_runtime::presentation) fn advance_revision(
        &mut self,
        mut input: UiRenderInput,
    ) -> UiRenderInput {
        self.publication.revision = self.publication.revision.saturating_add(1);
        input.revision = self.publication.revision;
        self.publication.last_input = Some(input.clone());
        input
    }
}

#[cfg(test)]
mod tests {
    use {super::*, ui::IconRef};

    #[test]
    fn switching_hotbar_icons_does_not_rasterize_or_replace_textures_under_the_hand_rig() {
        let mut presentation =
            UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap();
        presentation.hud.hud_frame.first_person = true;
        presentation.hud.hud_frame.hand_rig_active = true;
        let textures = Arc::clone(&presentation.images.textures);
        for slot in 0..9 {
            publish_item_viewmodels(
                &mut presentation,
                (
                    Some(IconRef {
                        color_mask: None,
                        page: 0,
                        uv: [slot * 8, 0, slot * 8 + 8, 8],
                        glint: false,
                    }),
                    None,
                ),
            );
        }
        assert!(Arc::ptr_eq(&textures, &presentation.images.textures));
        assert!(presentation.hands.held_viewmodel_source.is_none());
        assert!(presentation.hud.hud_frame.held_item_icon.is_none());

        presentation.hud.hud_frame.hand_rig_active = false;
        publish_item_viewmodels(
            &mut presentation,
            (
                Some(IconRef {
                    color_mask: None,
                    page: 0,
                    uv: [0, 0, 8, 8],
                    glint: false,
                }),
                None,
            ),
        );
        assert!(presentation.hands.held_viewmodel_source.is_some());
    }
}
