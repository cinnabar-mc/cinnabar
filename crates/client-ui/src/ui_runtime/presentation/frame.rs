//! Scene painting and retained frame publication.

use super::*;
use crate::ui_runtime::render_adapter;
use launcher::menu::settings_options::SettingId;
use ui::RetainedDraw;

/// Milliseconds `§k` text keeps its glyphs before it re-rolls them.
pub(super) const OBFUSCATION_STEP_MILLIS: u64 = 10;

impl UiPresentationRuntime {
    /// The Java-look surfaces outside the engine HUD, over the safe HUD geometry.
    #[allow(
        clippy::too_many_arguments,
        reason = "Player authority is borrowed separately from UI state."
    )]
    fn append_java_hud(
        &mut self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next_id: &mut u32,
        geometry: Option<HudGeometry>,
        container: bool,
    ) -> Result<(), UiPresentationError> {
        let (Some(hud_textures), Some(geometry)) = (self.hud.hud_textures.as_ref(), geometry)
        else {
            return Ok(());
        };
        HudLayout::new(
            nodes,
            next_id,
            hud_textures,
            &mut self.text.layouts,
            &self.text.font,
            self.images.solid_texture_page,
            geometry,
        )
        .and_then(|mut layout| {
            layout.append(
                player_runtime,
                runtime,
                &self.hud.hud_frame,
                &self.time.clock,
                container,
            )
        })
    }

    /// Builds the frame from its retained UI authority.
    pub fn build(
        &mut self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        now_millis: u64,
        physical_size: [u32; 2],
        dpi_scale: DpiScale,
    ) -> Result<UiRenderInput, UiPresentationError> {
        self.time.clock.restart(now_millis);
        self.sync_hotbar_texture_setting();
        // A texture change while this frame paints, such as a decode a later request collects,
        // may leave an earlier paint drawn against the old textures: the next frame rebuilds.
        let textures = self.engine.as_deref_mut().map(|engine| {
            engine.begin_texture_frame();
            engine.texture_stamp()
        });
        self.hud.hud_painted = [false; 2];
        self.hud.hud_elements.hide_all();
        self.hud.hud_frame.mount_equipment = runtime.screen_state().mount_equipment;
        #[cfg(feature = "tracy")]
        let _build_span = tracing::info_span!("ui.build").entered();
        dynamic_textures::observe_session(self, runtime.session_id());
        self.publish_shield_icons();
        session_icons::observe(self, runtime.session_icons());
        self.gui_models
            .trim_icons
            .observe_session_items(runtime.session_items());
        self.observe_server_ui(runtime.server_ui());
        self.publish_local_player_identity(runtime.session_id());
        session_glyphs::observe(self, Some(runtime.session_glyphs()));
        // Install artwork before any screen resolves its pixel UVs.
        if self.menu.menu_artwork_loader.poll() {
            self.rebuild_dynamic_textures();
        }
        self.poll_server_ui_images();
        self.configure_oreui_settings();
        if let Some(view) = &self.menu.menu_view {
            self.menu.menu_scrolls.configure_motion(
                view.settings_options.value(SettingId::ScreenAnimations) != 0,
                self.time.clock.seconds(),
            );
        }
        let frame = (physical_size, dpi_scale.get(), self.safe_area);
        if let Some(input) = self.retained_menu_input(runtime, frame) {
            return Ok(input);
        }
        self.menu.retained_menu = None;
        let logical_width = physical_size[0] as f32 / dpi_scale.get();
        let logical_height = physical_size[1] as f32 / dpi_scale.get();
        let metrics =
            TextMetrics::for_viewport(physical_size, dpi_scale, self.gui_scale_preference);
        // The gameplay HUD lays out in Java GUI pixels; it fails closed to no
        // HUD when the safe viewport cannot contain the fixed-width hotbar.
        let safe_area = self.safe_area;
        let hud_geometry = self.hud.hud_textures.as_ref().and_then(|_| {
            HudGeometry::new(
                physical_size,
                dpi_scale.get(),
                safe_area,
                self.gui_scale_preference,
            )
        });
        let viewport = rect(0.0, 0.0, logical_width, logical_height)?;
        // Root nodes lay out relative to the safe content rect; the retained
        // tree translates them by the safe-area origin.
        let content_width = (logical_width - safe_area.left() - safe_area.right()).max(0.0);
        let content_height = (logical_height - safe_area.top() - safe_area.bottom()).max(0.0);
        let mut nodes = std::mem::take(&mut self.publication.assembly_nodes);
        nodes.clear();
        let previous_overflows = self.text.layouts.visual_overflow_count();
        let result = (|| {
            let mut next_id = 1u32;
            let content = [content_width, content_height];
            let host = self.scene_host();
            let stack = runtime.scenes_in(player_runtime, host, &self.screen_settings());
            let scenes = stack.visible(false);
            if !scenes.iter().all(|scene| scene.repeats_from_inputs()) {
                self.time.clock.changes_every_frame();
            }
            // Every cursor style belongs to gameplay input, including pack image
            // replacements. Personal modal surfaces own input outside the scene stack.
            let crosshair_visible = stack.receives_input(Scene::Gameplay)
                && !self.touch_hides_crosshair()
                && !self.screens.mod_ui.mod_panel_open()
                && !self.screens.mod_ui.experience_modal_open();
            if host.over_world {
                self.append_item_activation(
                    runtime,
                    &mut nodes,
                    &mut next_id,
                    [logical_width, logical_height],
                    [-safe_area.left(), -safe_area.top()],
                )?;
            }
            self.begin_form_frame();
            let open: Vec<Scene> = stack.scenes().iter().map(|scene| scene.key).collect();
            let clock = &self.time.clock;
            self.time.scene_clocks.observe(&open, || clock.seconds());
            let mut menu_hit_targets = Vec::new();
            // The HUD's own player doll keeps its pose while a screen shows another one.
            let mut crosshair_nodes = 0..0;
            let mut hud_nodes = 0..0;
            for scene in &scenes {
                self.time.scene_clock = self.time.scene_clocks.clocks(*scene);
                let (nodes, next) = (&mut nodes, &mut next_id);
                match scene {
                    Scene::Gameplay => {
                        self.append_java_hud(
                            player_runtime,
                            runtime,
                            nodes,
                            next,
                            hud_geometry,
                            false,
                        )?;
                        self.prewarm_engine_inventory(
                            player_runtime,
                            runtime,
                            metrics,
                            [content_width, content_height],
                        );
                    }
                    Scene::Crosshair | Scene::Hud => {
                        let crosshair = *scene == Scene::Crosshair;
                        if crosshair && !crosshair_visible {
                            continue;
                        }
                        let hud_start = nodes.len();
                        self.append_engine_hud(
                            player_runtime,
                            runtime,
                            nodes,
                            next,
                            metrics,
                            if crosshair {
                                [logical_width, logical_height]
                            } else {
                                content
                            },
                            crosshair,
                        )?;
                        if crosshair {
                            crosshair_nodes = hud_start..nodes.len();
                            // The reticle follows the world viewport, outside safe-area layout.
                            for node in &mut nodes[hud_start..] {
                                if node.parent().is_none() {
                                    *node = node
                                        .clone()
                                        .with_bounds(
                                            node.bounds()
                                                .translated([-safe_area.left(), -safe_area.top()])
                                                .map_err(UiPresentationError::Geometry)?,
                                        )
                                        .with_viewport_clip(
                                            node.viewport_clip().unwrap_or(viewport),
                                        );
                                }
                            }
                        } else {
                            hud_nodes = hud_start..nodes.len();
                            if self.pack_cursor_cancels_crosshair(
                                metrics,
                                [
                                    logical_width - content_width,
                                    logical_height - content_height,
                                ],
                            ) {
                                for node in &mut nodes[std::mem::take(&mut crosshair_nodes)] {
                                    *node = node.clone().with_visual(UiVisual::None);
                                }
                            }
                            self.append_mod_hud(
                                player_runtime,
                                runtime,
                                nodes,
                                next,
                                metrics,
                                content,
                            );
                            self.append_hud_surfaces(
                                player_runtime,
                                runtime,
                                nodes,
                                next,
                                metrics,
                                content,
                            );
                            self.append_player_list(
                                player_runtime,
                                runtime,
                                nodes,
                                next,
                                metrics,
                                content,
                            )?;
                            self.append_touch_controls(runtime, nodes, next, metrics, content)?;
                        }
                    }
                    Scene::Bed => {
                        self.append_bed_screen(
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content,
                            self.time.clock.millis(),
                        )?;
                    }
                    Scene::Container => {
                        self.append_java_hud(
                            player_runtime,
                            runtime,
                            nodes,
                            next,
                            hud_geometry,
                            true,
                        )?;
                        let container_start = nodes.len();
                        self.append_container_scene(
                            player_runtime,
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content_width,
                            content_height,
                        )?;
                        self.append_mod_screens(
                            player_runtime,
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content,
                            container_start,
                        );
                    }
                    Scene::Chat => {
                        self.append_chat_screen(
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content,
                            self.time.clock.millis(),
                        )?;
                    }
                    Scene::Emote => {
                        self.append_emote_screen(
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content,
                            self.time.clock.millis(),
                        )?;
                    }
                    Scene::MobEffects => {
                        self.append_mob_effect_screen(
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content,
                            self.time.clock.millis(),
                        )?;
                    }
                    Scene::Loading => {
                        if let Some(stage) = self.loading_stage {
                            if !stage.is_world_entry() {
                                nodes.push(
                                    UiNode::new(UiNodeId::new(*next), None, viewport).with_visual(
                                        UiVisual::Solid {
                                            texture_page: self.images.solid_texture_page,
                                            color: oreui::loading_screen::RESOURCE_PACK_BACKGROUND,
                                        },
                                    ),
                                );
                                *next = next.saturating_add(1);
                            }
                            self.append_loading_screen(
                                runtime, stage, nodes, next, metrics, content,
                            )?;
                        }
                    }
                    Scene::ResourcePackLoading => {
                        nodes.push(
                            UiNode::new(UiNodeId::new(*next), None, viewport).with_visual(
                                UiVisual::Solid {
                                    texture_page: self.images.solid_texture_page,
                                    color: oreui::loading_screen::RESOURCE_PACK_BACKGROUND,
                                },
                            ),
                        );
                        *next = next.saturating_add(1);
                        self.append_oreui_loading(
                            LoadingStage::BuildingTerrain,
                            oreui::loading_screen::RESOURCE_PACK_WORDS,
                            nodes,
                            next,
                            metrics,
                            content,
                        )?;
                    }
                    Scene::SignEditor => {
                        self.append_sign_editor(
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content_width,
                            content_height,
                            self.time.clock.millis(),
                        )?;
                    }
                    Scene::CommandBlock => {
                        self.append_command_block(
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content_width,
                            content_height,
                        )?;
                    }
                    Scene::ServerForm | Scene::ServerSettingsForm => {
                        self.append_server_form(
                            runtime,
                            runtime
                                .inventory_ledger(player_runtime)
                                .item_registry_snapshot()
                                .map(AsRef::as_ref),
                            nodes,
                            next,
                            metrics,
                            content_width,
                            content_height,
                        )?;
                    }
                    Scene::DataDriven => {
                        self.append_data_driven_screen(runtime, nodes, next, metrics, content)?;
                    }
                    Scene::Menu(_) => {
                        menu_hit_targets = self.append_menu(
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content_width,
                            content_height,
                        )?;
                    }
                    Scene::Credits => {
                        self.append_credits_screen(
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content,
                            self.time.clock.millis(),
                        )?;
                    }
                }
            }
            if !scenes.contains(&Scene::Chat) {
                self.close_chat_screen();
            }
            if !scenes.contains(&Scene::DataDriven) {
                self.retire_data_driven_screen();
            }
            if !scenes.contains(&Scene::Emote) {
                self.close_emote_screen();
            }
            if !scenes.contains(&Scene::MobEffects) {
                self.close_mob_effect_screen();
            }
            if !scenes.contains(&Scene::SignEditor) {
                self.hide_sign_editor();
            }
            // A client part's modal sits over gameplay only, below toasts and trusted chrome.
            let over_gameplay = self.menu.menu_view.is_none()
                && self.loading_stage.is_none()
                && scenes
                    .iter()
                    .all(|scene| matches!(scene, Scene::Gameplay | Scene::Crosshair | Scene::Hud));
            self.append_experience_modal(
                player_runtime,
                runtime,
                &mut nodes,
                &mut next_id,
                metrics,
                content,
                over_gameplay,
            );
            // Toasts live on their own stack, drawn last over every scene.
            self.time.scene_clock.clear();
            self.append_toast_screen(runtime, &mut nodes, &mut next_id, metrics, content)?;
            self.append_experience_chrome(
                runtime,
                &mut nodes,
                &mut next_id,
                metrics,
                [content_width, content_height],
            );
            self.append_mod_panel(
                player_runtime,
                runtime,
                &mut nodes,
                &mut next_id,
                metrics,
                content,
            );
            // Personal panels can admit host portraits while painting this frame.
            self.sync_server_ui_pages();
            let mut debug_eligibility =
                crate::ui_runtime::scene_stack::construction::DebugOverlayEligibility::default();
            for entry in stack.scenes() {
                debug_eligibility.push(entry.key, entry.settings);
            }
            if debug_eligibility.allowed() {
                self.append_debug_overlay(&mut nodes, &mut next_id, metrics, content)?;
            }
            // Every screen has painted: retire animation state nothing touched.
            self.append_oreui_motion(&mut nodes, &mut next_id, content)?;
            self.end_animation_frame();
            self.sync_visible_cosmetic_previews(&nodes);
            let palette = self.formatting_palette().copied();
            let effects = TextEffects {
                palette: palette.as_ref(),
                obfuscation_seed: if nodes.iter().any(obfuscated) {
                    self.time.clock.steps_since(0, OBFUSCATION_STEP_MILLIS)
                } else {
                    // No `§k` text reads the seed.
                    0
                },
                obfuscation: Some(&self.text.obfuscation),
            };
            self.apply_gui_models_in(&mut nodes, viewport, safe_area, effects, hud_nodes);
            let render_viewport = UiRenderViewport {
                physical_size,
                dpi_scale,
                safe_area,
            };
            // `§k` text re-rolls its glyphs by the seed; the retained draw re-emits only it.
            let redrawn = redraw_changed(
                self.publication.last_frame.as_mut(),
                (
                    self.publication.last_input.as_ref(),
                    &mut self.publication.vertex_buffers,
                ),
                &self.images.textures,
                &nodes,
                frame,
                (viewport, render_viewport),
                (
                    effects,
                    (&self.gui_models.hud_model, &self.gui_models.screen_model),
                ),
            )
            .inspect_err(|_| self.publication.last_frame = None)?;
            if redrawn.is_none() {
                // A declined redraw leaves the retained frame stale.
                self.publication.last_frame = None;
            }
            if let Some(redrawn) = redrawn {
                #[cfg(test)]
                {
                    self.publication.redrawn_nodes += redrawn.emitted;
                }
                let input = match redrawn.input {
                    Redrawn::Unchanged(input) => input,
                    Redrawn::Changed(input) => self.advance_revision(input),
                    Redrawn::Rebuilt(input) => self.stabilize_revision(input),
                };
                self.menu.menu_hit_targets = menu_hit_targets;
                self.remember_menu(runtime, frame);
                return Ok(input);
            }
            #[cfg(feature = "tracy")]
            let _span = tracing::info_span!("ui.geometry_rebuild").entered();
            #[cfg(test)]
            {
                self.publication.tree_builds += 1;
            }
            #[cfg(feature = "tracy")]
            let _layout_span = tracing::info_span!("ui.layout_publish").entered();
            let draw =
                RetainedDraw::build(&nodes, viewport, UiScale::default(), safe_area, effects)
                    .map_err(UiPresentationError::Tree)?;
            let models = super::gui_models::hud_model::model_poses(
                &self.gui_models.hud_model,
                &self.gui_models.screen_model,
                &draw,
                &nodes,
                dpi_scale.get(),
                physical_size,
            );
            let input = render_adapter::adapt_ui_draw_list_with_models(
                draw.draw_list(),
                Arc::clone(&self.images.textures),
                render_viewport,
                models,
                &mut self.publication.vertex_buffers,
            )
            .map_err(UiPresentationError::Adapter)?;
            self.publication.last_frame = Some(BuiltFrame {
                nodes: nodes.clone(),
                frame,
                draw,
            });
            let input = self.stabilize_revision(input);
            self.menu.menu_hit_targets = menu_hit_targets;
            self.remember_menu(runtime, frame);
            Ok(input)
        })();
        self.publication.assembly_nodes = nodes;
        if self
            .engine
            .as_deref()
            .map(ui_engine::engine::FormEngine::texture_stamp)
            != textures
        {
            self.time.clock.changes_every_frame();
        }
        let overflows = self.text.layouts.visual_overflow_count();
        if overflows > previous_overflows
            && overflows.checked_ilog2() != previous_overflows.checked_ilog2()
        {
            tracing::warn!(
                text_overflows = overflows,
                "wrapped UI text exceeds its control; clipping to the UI viewport"
            );
        }
        result
    }
}

impl UiPresentationRuntime {
    /// The last frame with its HUD doll moved to the current pose, sharing every draw buffer;
    /// `None` when the doll or its textures would draw as more than a new pose.
    pub(super) fn repose_last_frame(&self) -> Option<UiRenderInput> {
        let (last, previous) = (
            self.publication.last_frame.as_ref()?,
            self.publication.last_input.as_ref()?,
        );
        if previous.textures != self.images.textures {
            return None;
        }
        let doll = self.repose_hud_doll()?;
        let mut drawn = last
            .nodes
            .iter()
            .filter_map(|node| match node.visual() {
                UiVisual::Mesh(mesh) | UiVisual::TintedMesh { mesh, .. } if mesh.is_skinned() => {
                    Some(mesh)
                }
                _ => None,
            })
            .peekable();
        // Another mesh means the doll wears, holds or is made of something else.
        if drawn.peek().is_none() || !drawn.all(|mesh| Arc::ptr_eq(mesh, &doll)) {
            return None;
        }
        let (physical_size, dpi_scale, _) = last.frame;
        let mut input = previous.clone();
        input.models = super::gui_models::hud_model::model_poses(
            &self.gui_models.hud_model,
            &self.gui_models.screen_model,
            &last.draw,
            &last.nodes,
            dpi_scale,
            physical_size,
        );
        input.validate_update(previous).is_ok().then_some(input)
    }

    /// Publishes a reposed last frame under the next revision, or `None` when its pose held.
    pub(super) fn publish_reposed(&mut self, input: UiRenderInput) -> Option<UiRenderInput> {
        let moved = self
            .publication
            .last_input
            .as_ref()
            .is_none_or(|previous| previous.models != input.models);
        moved.then(|| self.advance_revision(input))
    }
}

/// Whether the node draws `§k` text, which re-rolls its glyphs on steps of the frame's clock.
fn obfuscated(node: &UiNode) -> bool {
    match node.visual() {
        UiVisual::Text { layout, .. } | UiVisual::RotatedText { layout, .. } => layout.obfuscated(),
        _ => false,
    }
}

/// A frame's nodes, viewport and retained draw list.
pub(super) struct BuiltFrame {
    pub(super) nodes: Vec<UiNode>,
    frame: ([u32; 2], f32, SafeArea),
    /// The frame's draw list with each node's share of it.
    draw: RetainedDraw,
}

/// A frame drawn from the last one's draw list.
struct Redraw {
    input: Redrawn,
    /// Nodes emitted again; tests read it to bound per-frame redraw work.
    #[cfg(test)]
    emitted: usize,
}

enum Redrawn {
    /// Every node matched: the last frame's input as published.
    Unchanged(UiRenderInput),
    /// Vertices or artwork changed without rebuilding topology.
    Changed(UiRenderInput),
    /// Indices or batches changed too.
    Rebuilt(UiRenderInput),
}

/// Draws `nodes` by emitting only nodes that differ from the last frame's, when the frame keeps
/// the last frame's viewport and lists its nodes in draw order; `None` asks for a full build.
fn redraw_changed(
    last: Option<&mut BuiltFrame>,
    (previous, buffers): (
        Option<&UiRenderInput>,
        &mut render_model::FrameBuffers<render_model::UiRenderVertex>,
    ),
    textures: &Arc<UiRenderTextureArray>,
    nodes: &[UiNode],
    frame: ([u32; 2], f32, SafeArea),
    (viewport, render_viewport): (UiRect, UiRenderViewport),
    (effects, (hud_model, screen_model)): (
        TextEffects<'_>,
        (
            &std::sync::Mutex<super::gui_models::hud_model::HudModel>,
            &std::sync::Mutex<super::gui_models::hud_model::HudModel>,
        ),
    ),
) -> Result<Option<Redraw>, UiPresentationError> {
    let (Some(last), Some(previous)) = (last, previous) else {
        return Ok(None);
    };
    if last.frame != frame {
        return Ok(None);
    }
    let Some(update) = last.draw.update(
        &mut last.nodes,
        nodes,
        viewport,
        UiScale::default(),
        render_viewport.safe_area,
        effects,
    ) else {
        return Ok(None);
    };
    let model_poses = super::gui_models::hud_model::model_poses(
        hud_model,
        screen_model,
        &last.draw,
        nodes,
        render_viewport.dpi_scale.get(),
        render_viewport.physical_size,
    );
    let input = if update.rebuilt {
        Redrawn::Rebuilt(
            render_adapter::adapt_ui_draw_list_with_models(
                last.draw.draw_list(),
                Arc::clone(textures),
                render_viewport,
                model_poses,
                buffers,
            )
            .map_err(UiPresentationError::Adapter)?,
        )
    } else {
        let mut posed = previous.clone();
        posed.models = Arc::clone(&model_poses);
        let patched = render_adapter::patch_ui_vertices(
            &posed,
            last.draw.draw_list(),
            &update.vertices,
            render_viewport.dpi_scale,
            buffers,
        )
        .map_err(UiPresentationError::Adapter)?;
        if previous.textures.as_ref() != textures.as_ref() || previous.models != model_poses {
            let mut input = patched.unwrap_or_else(|| previous.clone());
            input.textures = Arc::clone(textures);
            input.models = model_poses;
            input
                .validate_update(previous)
                .map_err(render_adapter::UiRenderAdapterError::RenderInputRejected)
                .map_err(UiPresentationError::Adapter)?;
            Redrawn::Changed(input)
        } else {
            match patched {
                Some(input) => Redrawn::Changed(input),
                None => Redrawn::Unchanged(previous.clone()),
            }
        }
    };
    Ok(Some(Redraw {
        input,
        #[cfg(test)]
        emitted: update.emitted,
    }))
}
