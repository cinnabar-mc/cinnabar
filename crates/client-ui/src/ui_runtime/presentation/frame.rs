//! Scene painting and retained frame publication.

use super::*;
use crate::ui_runtime::render_adapter;
use launcher::menu::settings_options::SettingId;
use ui::RetainedDraw;

/// Milliseconds `§k` text keeps its glyphs before it re-rolls them.
pub(super) const OBFUSCATION_STEP_MILLIS: u64 = 10;

/// Large stock forms have the same factory expansion cost as pack forms. This
/// scheduling threshold leaves small dialogs inline without limiting their contents.
#[cfg(not(target_arch = "wasm32"))]
fn prepare_form(runtime: &UiRuntime, model: &protocol::ServerFormModel) -> bool {
    use protocol::ServerFormModel;
    const WORKER_ROWS: usize = 16;
    runtime
        .server_ui()
        .is_some_and(|pack| pack.catalog.is_some())
        || match model {
            ServerFormModel::TextMenu(menu) => menu.buttons.len() >= WORKER_ROWS,
            ServerFormModel::ElementMenu(menu) => menu.elements.len() >= WORKER_ROWS,
            ServerFormModel::Custom(form) => form.elements.len() >= WORKER_ROWS,
            _ => false,
        }
}

impl UiPresentationRuntime {
    /// Covers the previous scene while the loading panel stays inside the safe area.
    fn append_loading_backdrop(
        &self,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        viewport: UiRect,
    ) -> Result<(), UiPresentationError> {
        let bounds = viewport
            .translated([-self.safe_area.left(), -self.safe_area.top()])
            .map_err(UiPresentationError::Geometry)?;
        nodes.push(
            UiNode::new(UiNodeId::new(*next), None, bounds)
                .with_viewport_clip(viewport)
                .with_visual(UiVisual::Solid {
                    texture_page: self.images.solid_texture_page,
                    color: oreui::loading_screen::RESOURCE_PACK_BACKGROUND,
                }),
        );
        *next = next.saturating_add(1);
        Ok(())
    }

    /// The Java-look surfaces outside the engine HUD, over the safe HUD geometry.
    fn append_java_hud(
        &self,
        player_runtime: &player_state::PlayerState,
        nodes: &mut Vec<UiNode>,
        next_id: &mut u32,
        geometry: Option<GuiGeometry>,
    ) -> Result<(), UiPresentationError> {
        let Some(geometry) = geometry else {
            return Ok(());
        };
        HudLayout {
            nodes,
            next_id,
            solid_page: self.images.solid_texture_page,
            geometry,
        }
        .append(player_runtime, &self.hud.hud_frame, &self.time.clock)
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
        self.build_frame(
            player_runtime,
            runtime,
            now_millis,
            physical_size,
            dpi_scale,
            None,
        )
    }

    /// A revisioned publication may sample ongoing HUD motion between input changes.
    pub(super) fn build_frame(
        &mut self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        now_millis: u64,
        physical_size: [u32; 2],
        dpi_scale: DpiScale,
        publication_changes: Option<bool>,
    ) -> Result<UiRenderInput, UiPresentationError> {
        let inputs_changed = publication_changes.unwrap_or(true);
        self.publication.gameplay_only = false;
        self.publication.preview_visible = false;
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
        #[cfg(feature = "tracy")]
        let _build_span = tracing::info_span!("ui.build").entered();
        #[cfg(feature = "tracy")]
        let artwork = tracing::info_span!("ui.session_artwork").entered();
        dynamic_textures::observe_session(self, runtime.session_id());
        self.publish_shield_icons();
        session_icons::observe(self, runtime.session_icons());
        self.gui_models
            .trim_icons
            .observe_session_items(runtime.session_items());
        self.observe_server_ui(runtime.server_ui());
        if let Some(engine) = self.engine.as_deref() {
            engine.animator().set_hud_cadence(self.time.clock.cadence());
        }
        self.publish_local_player_identity(runtime.session_id());
        if let Some(engine) = self.engine.as_deref() {
            self.screens.mod_ui.prepare_player_heads(engine);
        }
        session_glyphs::observe(self, Some(runtime.session_glyphs()));
        // Install artwork before any screen resolves its pixel UVs.
        self.poll_menu_artwork();
        self.poll_server_ui_images();
        #[cfg(feature = "tracy")]
        drop(artwork);
        self.configure_oreui_settings();
        if let Some(view) = &self.menu.menu_view {
            self.menu.menu_scrolls.configure_motion(
                view.settings_options.value(SettingId::ScreenAnimations) != 0,
                self.time.clock.menu_seconds(),
            );
        }
        let frame = (physical_size, dpi_scale.get(), self.safe_area);
        if let Some(input) = self.retained_menu_input(runtime, frame) {
            return Ok(input);
        }
        self.menu.retained_menu = None;
        let logical_width = physical_size[0] as f32 / dpi_scale.get();
        let logical_height = physical_size[1] as f32 / dpi_scale.get();
        let metrics = self.text_metrics(physical_size, dpi_scale);
        let safe_area = self.safe_area;
        let hud_geometry = self
            .hud
            .hud_textures
            .as_ref()
            .and_then(|_| self.hud_geometry(physical_size, dpi_scale.get()));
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
            let gameplay_input = stack.receives_input(Scene::Gameplay);
            let crosshair_visible = gameplay_input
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
            // Offline snapshots draw synchronously. A live opening menu can prepare
            // while gameplay continues, without exposing partial or previous hit regions.
            #[cfg(not(target_arch = "wasm32"))]
            let prepare_menu = publication_changes.is_some()
                && runtime.server_forms().active().is_some_and(|entry| {
                    self.form_engine_frame(entry.identity).is_none()
                        && prepare_form(runtime, &entry.model)
                });
            self.begin_form_frame();
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.projections.form.prepare_menu = prepare_menu;
            }
            let open: Vec<Scene> = stack.scenes().iter().map(|scene| scene.key).collect();
            // Entrance timestamps are discrete inputs. The paint reports any ensuing motion.
            self.time
                .scene_clocks
                .observe(&open, || now_millis as f64 / 1_000.0);
            // As in vanilla, a screen opened with the setting off appears in place. One still
            // entering when it goes off loses its clocks, which settles it.
            let animated = self.gameplay_settings().value(SettingId::ScreenAnimations) != 0;
            let mut menu_hit_targets = Vec::new();
            // The HUD's own player doll keeps its pose while a screen shows another one.
            let mut native_hud = None;
            let mut crosshair_nodes = 0..0;
            let mut hud_nodes = 0..0;
            for scene in &scenes {
                self.time.scene_clock = if animated && scene.plays_entrance() {
                    self.time.scene_clocks.clocks(*scene)
                } else {
                    Default::default()
                };
                let (nodes, next) = (&mut nodes, &mut next_id);
                match scene {
                    Scene::Gameplay => {
                        self.append_java_hud(player_runtime, nodes, next, hud_geometry)?;
                        // An overlay opening over gameplay gets first use of the frame.
                        // Keep servicing work already submitted to the inventory worker.
                        if gameplay_input || self.engine_inventory_preparation_pending() {
                            #[cfg(feature = "tracy")]
                            let _span = tracing::info_span!("ui.inventory_prewarm").entered();
                            self.prewarm_engine_inventory(
                                player_runtime,
                                runtime,
                                metrics,
                                [content_width, content_height],
                            );
                        }
                    }
                    Scene::Crosshair | Scene::Hud => {
                        let crosshair = *scene == Scene::Crosshair;
                        if crosshair && !crosshair_visible {
                            continue;
                        }
                        #[cfg(feature = "tracy")]
                        let _span = tracing::info_span!("ui.hud", crosshair = crosshair).entered();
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
                            &mut native_hud,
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
                            self.hide_cancelled_crosshair(
                                metrics,
                                [logical_width, logical_height],
                                &mut nodes[std::mem::take(&mut crosshair_nodes)],
                            );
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
                                inputs_changed,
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
                        #[cfg(feature = "tracy")]
                        let _span = tracing::info_span!("ui.container").entered();
                        let container_start = nodes.len();
                        self.append_container_scene(
                            player_runtime,
                            runtime,
                            nodes,
                            next,
                            metrics,
                            content,
                        );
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
                            runtime, nodes, next, metrics, content, now_millis,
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
                                self.append_loading_backdrop(nodes, next, viewport)?;
                            }
                            self.append_loading_screen(
                                runtime, stage, nodes, next, metrics, content,
                            )?;
                        }
                    }
                    Scene::ResourcePackLoading => {
                        self.append_loading_backdrop(nodes, next, viewport)?;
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
                        #[cfg(feature = "tracy")]
                        let _span = tracing::info_span!("ui.server_form").entered();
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
            self.publication.gameplay_only = over_gameplay
                && gameplay_input
                && !runtime.ui_focused(player_runtime)
                && !runtime.player_list_held();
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
                runtime,
                &mut nodes,
                &mut next_id,
                metrics,
                content,
                inputs_changed,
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
            self.append_oreui_motion(&mut nodes, &mut next_id, content, inputs_changed)?;
            self.end_animation_frame();
            self.publication.preview_visible = self.sync_visible_cosmetic_previews(&nodes);
            let palette = self.formatting_palette().copied();
            let glyph_seed = nodes
                .iter()
                .any(obfuscated)
                .then(|| self.time.clock.glyph_roll(now_millis));
            let effects = TextEffects {
                palette: palette.as_ref(),
                obfuscation_seed: glyph_seed.unwrap_or(0),
                obfuscation: Some(&self.text.obfuscation),
            };
            self.apply_gui_models_in(&mut nodes, viewport, safe_area, effects, hud_nodes);
            if let Some(seed) = glyph_seed {
                if over_gameplay || scenes.contains(&Scene::Chat) {
                    self.time.clock.glyph_seed = glyph_seed;
                } else {
                    self.time.clock.watch_glyphs(seed);
                }
            }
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
                (effects, self.gui_models.skinned_models()),
            )
            .inspect_err(|_| self.publication.last_frame = None)?;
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
            // A declined redraw leaves the retained draw stale. Recycle its node buffer.
            let mut retained_nodes = self
                .publication
                .last_frame
                .take()
                .map(|last| last.nodes)
                .unwrap_or_default();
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
                self.gui_models.skinned_models(),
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
            retained_nodes.clone_from(&nodes);
            self.publication.last_frame = Some(BuiltFrame {
                nodes: retained_nodes,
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
    /// Publishes a held HUD fade directly from its recorded node ranges. A rejected
    /// partial update drops the draw so the fallback builds from the published revision.
    pub(super) fn patch_hud_fades(
        &mut self,
        now: u64,
        dpi: DpiScale,
        seed: Option<u64>,
        reposed: Option<&UiRenderInput>,
    ) -> Option<UiRenderInput> {
        if !self.hud.hud_painted[0] {
            return None;
        }
        let engine = self.engine.as_deref()?;
        let mut last = self.publication.last_frame.take()?;
        let mut ranges = Vec::new();
        let patched = self.screens.hud.patch_hud_fades(
            engine,
            now as f64 / 1000.,
            |index, node, before, after| {
                let Some(range) =
                    last.draw
                        .patch_alpha(&mut last.nodes, index, node, before, after)
                else {
                    return false;
                };
                ranges.push(range);
                true
            },
        );
        if ranges.is_empty() {
            self.publication.last_frame = Some(last);
            return None;
        }
        if !patched || !self.animations_hold_for_repeat(now) {
            return None;
        }
        if let Some(seed) = seed {
            let effects = TextEffects {
                palette: self.formatting_palette(),
                obfuscation_seed: seed,
                obfuscation: Some(&self.text.obfuscation),
            };
            let roll = last.draw.reroll_text(&last.nodes, effects)?;
            if roll.rebuilt {
                return None;
            }
            ranges.extend(roll.vertices);
        }
        ranges.sort_unstable_by_key(|range| range.start);
        let input = render_adapter::patch_ui_vertices(
            reposed.or(self.publication.last_input.as_ref())?,
            last.draw.draw_list(),
            &ranges,
            dpi,
            &mut self.publication.vertex_buffers,
        )
        .ok()??;
        self.publication.last_frame = Some(last);
        Some(self.advance_revision(input))
    }

    /// Advances only the glyph draw seed. A page change may need new batches. A rejected draw
    /// falls back to ordinary assembly with the stale draw discarded.
    pub(super) fn reroll_glyphs(
        &mut self,
        seed: u64,
        dpi: DpiScale,
        reposed: Option<&UiRenderInput>,
    ) -> Option<UiRenderInput> {
        let palette = self.formatting_palette().copied();
        let effects = TextEffects {
            palette: palette.as_ref(),
            obfuscation_seed: seed,
            obfuscation: Some(&self.text.obfuscation),
        };
        let previous = reposed.or(self.publication.last_input.as_ref())?;
        let mut last = self.publication.last_frame.take()?;
        let update = last.draw.reroll_text(&last.nodes, effects)?;
        let input = if update.rebuilt {
            let (physical_size, _, safe_area) = last.frame;
            let viewport = UiRenderViewport {
                physical_size,
                dpi_scale: dpi,
                safe_area,
            };
            let input = render_adapter::adapt_rebuilt(
                &last.draw,
                previous,
                Arc::clone(&previous.textures),
                viewport,
                Arc::clone(&previous.models),
                &mut self.publication.vertex_buffers,
            )
            .ok()?;
            self.stabilize_revision(input)
        } else {
            match render_adapter::patch_ui_vertices(
                previous,
                last.draw.draw_list(),
                &update.vertices,
                dpi,
                &mut self.publication.vertex_buffers,
            )
            .ok()?
            {
                Some(input) => self.advance_revision(input),
                None if reposed.is_some() => self.stabilize_revision(previous.clone()),
                None => previous.clone(),
            }
        };
        self.publication.last_frame = Some(last);
        #[cfg(test)]
        {
            self.publication.redrawn_nodes += update.emitted;
        }
        Some(input)
    }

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
            self.gui_models.skinned_models(),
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
    (previous, buffers): (Option<&UiRenderInput>, &mut render_model::UiVertexBuffers),
    textures: &Arc<UiRenderTextureArray>,
    nodes: &[UiNode],
    frame: ([u32; 2], f32, SafeArea),
    (viewport, render_viewport): (UiRect, UiRenderViewport),
    (effects, models): (
        TextEffects<'_>,
        super::gui_models::hud_model::SkinnedModels<'_>,
    ),
) -> Result<Option<Redraw>, UiPresentationError> {
    let (Some(last), Some(previous)) = (last, previous) else {
        return Ok(None);
    };
    if last.frame != frame {
        return Ok(None);
    }
    #[cfg(feature = "tracy")]
    let _span = tracing::info_span!("ui.redraw", nodes = nodes.len()).entered();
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
        models,
        &last.draw,
        nodes,
        render_viewport.dpi_scale.get(),
        render_viewport.physical_size,
    );
    #[cfg(feature = "tracy")]
    let _adapter = tracing::info_span!(
        "ui.adapt",
        rebuilt = update.rebuilt,
        emitted = update.emitted
    )
    .entered();
    let input = if update.rebuilt {
        Redrawn::Rebuilt(
            render_adapter::adapt_rebuilt(
                &last.draw,
                previous,
                Arc::clone(textures),
                render_viewport,
                model_poses,
                buffers,
            )
            .map_err(UiPresentationError::Adapter)?,
        )
    } else {
        let posed;
        let models_changed = previous.models != model_poses;
        let base = if models_changed {
            posed = UiRenderInput {
                models: Arc::clone(&model_poses),
                ..previous.clone()
            };
            &posed
        } else {
            previous
        };
        let patched = render_adapter::patch_ui_vertices(
            base,
            last.draw.draw_list(),
            &update.vertices,
            render_viewport.dpi_scale,
            buffers,
        )
        .map_err(UiPresentationError::Adapter)?;
        if (!Arc::ptr_eq(&previous.textures, textures)
            && previous.textures.as_ref() != textures.as_ref())
            || models_changed
        {
            let mut input = patched.unwrap_or_else(|| base.clone());
            input.textures = Arc::clone(textures);
            input.models = model_poses;
            input
                .validate_update_with(previous, Some(buffers))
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
