//! One scene-construction visitor supplies rendering and debug visibility.

use {super::*, launcher::menu::MenuScreen};

/// Tracks whether the visible scene stack permits the developer overlay.
#[derive(Default)]
pub(in crate::ui_runtime) struct DebugOverlayEligibility {
    gameplay: bool,
    blocked: bool,
}

impl DebugOverlayEligibility {
    /// Observes scene policy in the same bottom-to-top order as the renderer.
    pub(in crate::ui_runtime) fn push(&mut self, key: Scene, settings: ScreenSettings) {
        self.blocked |= !matches!(key, Scene::Gameplay | Scene::Crosshair | Scene::Hud)
            || (self.gameplay && !settings.render_game_behind);
        self.gameplay |= key == Scene::Gameplay;
    }

    /// Requires a visible gameplay scene with no other screen above its overlays.
    pub(in crate::ui_runtime) fn allowed(&self) -> bool {
        self.gameplay && !self.blocked
    }
}

/// Gameplay passes input through, captures the mouse and stays rendered.
/// JSON-UI overlays use its policy as the bottom of the scene stack.
const fn gameplay_settings() -> ScreenSettings {
    ScreenSettings {
        screen_not_flushable: false,
        always_accepts_input: false,
        render_game_behind: true,
        absorbs_input: false,
        is_showing_menu: false,
        is_modal: true,
        should_steal_mouse: true,
        low_frequency_rendering: false,
        screen_draws_last: false,
        force_render_below: false,
        send_telemetry: true,
        close_on_player_hurt: false,
        use_custom_pocket_toast: false,
        cache_screen: false,
        gamepad_cursor: false,
        gamepad_cursor_deflection_mode: false,
        vertical_scroll_delta: None,
        load_screen_immediately: false,
        render_only_when_topmost: false,
        should_be_skipped_during_automation: false,
    }
}

/// Client-owned world-entry loading covers the world, owns input and frees the cursor,
/// whatever a server pack's progress screen declares.
fn loading_settings() -> ScreenSettings {
    ScreenSettings {
        render_game_behind: false,
        absorbs_input: true,
        should_steal_mouse: false,
        ..ScreenSettings::default()
    }
}

/// The OreUI death overlay preserves world overlays while owning player input.
pub(in crate::ui_runtime) fn death_settings() -> ScreenSettings {
    ScreenSettings {
        render_game_behind: true,
        force_render_below: true,
        absorbs_input: true,
        should_steal_mouse: false,
        ..ScreenSettings::default()
    }
}

/// Gives the built-in comparison its live backdrop and exclusive menu input.
pub(in crate::ui_runtime) fn shader_comparison_settings(
    mut settings: ScreenSettings,
) -> ScreenSettings {
    settings.render_game_behind = true;
    settings.absorbs_input = true;
    settings.should_steal_mouse = false;
    settings
}

/// A data-driven form keeps the world drawn behind it, owns player input, frees the cursor and
/// counts as a showing menu for later server requests: the default screen settings.
fn data_driven_settings() -> ScreenSettings {
    ScreenSettings::default()
}

impl UiRuntime {
    /// Visits the authoritative scene construction without allocating a stack.
    pub(in crate::ui_runtime) fn visit_scenes_in(
        &self,
        player_runtime: &player_state::PlayerState,
        host: SceneHost,
        table: &ScreenSettingsTable,
        mut visit: impl FnMut(Scene, ScreenSettings),
    ) {
        let json = |reference: Option<&str>| {
            reference
                .and_then(|reference| table.get(reference))
                .unwrap_or_default()
        };
        if self.session_id() != 0 && host.over_world {
            visit(Scene::Gameplay, gameplay_settings());
            // The HUD screens are JSON scenes; without their definitions nothing draws them.
            if let Some(settings) =
                table.get(json_ui::vanilla::Reference::HudCrosshairHudCrosshairScreen.as_str())
            {
                visit(Scene::Crosshair, settings);
            }
            if let Some(settings) = table.get(json_ui::vanilla::Reference::HudHudScreen.as_str()) {
                visit(Scene::Hud, settings);
            }
        }
        if self.local_sleeping() {
            visit(Scene::Bed, json(Some(BED_SCREEN)));
        }
        if self.inventory_open() {
            let reference = crate::ui_runtime::presentation::forms::container_screen_reference(
                player_runtime,
                self,
            );
            visit(Scene::Container, json(reference));
        }
        if self.chat_focused() {
            visit(
                Scene::Chat,
                json(Some(ui_screens::chat_screen::CHAT_SCREEN)),
            );
        }
        if self.emotes().is_open() {
            visit(
                Scene::Emote,
                json(Some(ui_screens::emote_screen::EMOTE_SCREEN)),
            );
        }
        if self.mob_effect_screen().is_open() {
            visit(
                Scene::MobEffects,
                json(Some(ui_screens::mob_effect_screen::MOB_EFFECT_SCREEN)),
            );
        }
        if let Some(stage) = host.loading.filter(|_| host.menu.is_none()) {
            // Only the in-session dimension change keeps the server-restylable JSON-UI screen.
            let settings = if stage == ui::LoadingStage::ChangingDimension {
                json(Some(ui_screens::loading_screen::LOADING_SCREEN))
            } else {
                loading_settings()
            };
            visit(Scene::Loading, settings);
        }
        if self.sign_editor().is_open() {
            let reference = ui_screens::sign_editor::SIGN_SCREEN;
            visit(Scene::SignEditor, json(Some(reference)));
        }
        if self.command_block().is_open() {
            let reference = ui_screens::command_block_screen::COMMAND_BLOCK_SCREEN;
            visit(Scene::CommandBlock, json(Some(reference)));
        }
        let form = self.server_forms().active();
        let settings_form = self.server_forms().settings_form_active();
        // An answered form keeps absorbing input until its answer is sent.
        if self.server_forms().owns_input() && !settings_form {
            let settings = form.map_or_else(
                || ScreenSettings {
                    force_render_below: true,
                    ..ScreenSettings::default()
                },
                |entry| json(Some(form_screen(entry))),
            );
            visit(Scene::ServerForm, settings);
        }
        if self.data_driven_ui().owns_input() {
            visit(Scene::DataDriven, data_driven_settings());
        }
        if let Some(screen) = host.menu {
            let reference = if host.over_world || screen.requires_session() {
                launcher::menu::flow::menu_reference(screen)
            } else {
                None
            };
            let settings = if screen == MenuScreen::Death {
                death_settings()
            } else if screen == MenuScreen::Settings && host.shader_comparison {
                shader_comparison_settings(json(reference))
            } else {
                json(reference)
            };
            visit(Scene::Menu(screen), settings);
        }
        if let Some(entry) = form.filter(|_| settings_form) {
            visit(Scene::ServerSettingsForm, json(Some(form_screen(entry))));
        }
        if self.credits().owns_input() {
            visit(
                Scene::Credits,
                json(Some(ui_screens::credits_screen::CREDITS_SCREEN)),
            );
        }
        // A global-pack edit gets a stable client-owned cover. It is deliberately separate from
        // world-entry loading so session handoffs keep their normal readiness contract, and the
        // old pack remains visible until the replacement is complete.
        if self.resource_pack_loading() && host.loading.is_none() {
            visit(Scene::ResourcePackLoading, loading_settings());
        }
    }

    /// Tests developer-overlay eligibility using the same scene construction as rendering.
    pub(in crate::ui_runtime) fn debug_overlay_allowed_in(
        &self,
        player_runtime: &player_state::PlayerState,
        host: SceneHost,
        table: &ScreenSettingsTable,
    ) -> bool {
        let mut eligibility = DebugOverlayEligibility::default();
        self.visit_scenes_in(player_runtime, host, table, |key, settings| {
            eligibility.push(key, settings);
        });
        eligibility.allowed()
    }
}
