//! Presentation authority shared with app adapters.

use {
    super::*,
    launcher::menu::{MenuAction, MenuView},
};

impl UiPresentationRuntime {
    /// Counts and rate-limits rejected UI frames without changing session authority.
    pub fn record_frame_failure(&mut self, error: &UiPresentationError) {
        self.publication.rejected_frames = self.publication.rejected_frames.saturating_add(1);
        if self.publication.rejected_frames.is_power_of_two() {
            tracing::warn!(
                rejected_frames = self.publication.rejected_frames,
                ?error,
                "skipped invalid UI frame"
            );
        }
    }

    /// Returns the number of rejected UI frames in this presentation runtime.
    pub const fn rejected_frame_count(&self) -> u64 {
        self.publication.rejected_frames
    }

    pub fn set_loading_stage(&mut self, stage: Option<LoadingStage>) {
        self.loading_stage = stage;
    }

    /// Whether anything changed.
    pub fn set_menu_view(&mut self, view: Option<MenuView>) -> bool {
        let mut changed = false;
        if !view
            .as_ref()
            .is_some_and(|view| view.visible && view.touch_editor_open)
        {
            changed = self.close_touch_editor();
        }
        let Some(mut incoming) = view else {
            return self.menu.menu_view.take().is_some() || changed;
        };
        if let Some(current) = &self.menu.menu_view {
            let before = current.settings.pointer;
            let after = incoming.settings.pointer;
            incoming.settings.pointer = before;
            let same = current.as_ref() == &incoming;
            incoming.settings.pointer = after;
            if same && before == after {
                return changed;
            }
            if same && self.favorite_at(before) == self.favorite_at(after) {
                let updated = Arc::new(incoming);
                if let Some(saved) = &mut self.menu.retained_menu
                    && Arc::ptr_eq(&saved.view, current)
                {
                    saved.view = Arc::clone(&updated);
                }
                self.menu.menu_view = Some(updated);
                return changed;
            }
        }
        self.menu.menu_view = Some(Arc::new(incoming));
        true
    }

    pub fn hit_test_menu(&self, position: UiPoint) -> Option<MenuAction> {
        self.menu
            .menu_hit_targets
            .iter()
            .rev()
            .find_map(|(action, bounds)| bounds.contains(position).then_some(*action))
    }

    /// Selects a fixed desktop GUI scale; `None` or 0 restores the player's modifier.
    pub fn set_gui_scale_preference(&mut self, preference: Option<u8>) {
        self.gui_scale_preference = preference.filter(|value| *value > 0);
    }

    /// Updates the player's scale relative to the optimal desktop scale.
    pub fn set_gui_scale_modifier(&mut self, modifier: ui::GuiScaleModifier) {
        self.gui_scale_modifier = modifier;
    }

    /// Reads the player's scale setting independently of any override.
    pub fn gui_scale_modifier(&self) -> ui::GuiScaleModifier {
        self.gui_scale_modifier
    }

    /// Applies the platform safe area to layout and render clipping.
    /// A viewport too small for the fixed HUD shows no HUD.
    /// Whether the insets changed.
    pub fn set_safe_area(&mut self, safe_area: SafeArea) -> bool {
        std::mem::replace(&mut self.safe_area, safe_area) != safe_area
    }

    /// Authored native panels use fixed design-pixel units inside the platform safe area.
    pub fn mod_panel_viewport(&self, logical_size: [f32; 2]) -> [f32; 2] {
        [
            (logical_size[0] - self.safe_area.left() - self.safe_area.right()).max(0.0),
            (logical_size[1] - self.safe_area.top() - self.safe_area.bottom()).max(0.0),
        ]
        .map(|extent| extent / ui::FONT_DESIGN_PIXEL_TEXELS as f32)
    }

    /// Borrows the captured HUD values for the app's publication adapters.
    pub fn hud_frame(&self) -> &HudFrame {
        &self.hud.hud_frame
    }

    pub fn hud_frame_mut(&mut self) -> &mut HudFrame {
        &mut self.hud.hud_frame
    }

    /// Installs this frame's anchors and returns the retired buffer for reuse.
    pub fn set_nametag_anchors(
        &mut self,
        anchors: Vec<nametags::NametagAnchor>,
    ) -> Vec<nametags::NametagAnchor> {
        self.nametags.nametag_bounds.finish_frame();
        if tracing::enabled!(tracing::Level::DEBUG) {
            let badges = anchors
                .iter()
                .filter(|tag| tag.cinnabar_badge.is_some())
                .count();
            let previous = self
                .nametags
                .nametag_anchors
                .iter()
                .filter(|tag| tag.cinnabar_badge.is_some())
                .count();
            if (anchors.len(), badges) != (self.nametags.nametag_anchors.len(), previous) {
                tracing::debug!(
                    tags = anchors.len(),
                    badges,
                    "Cinnabar name-tag badges updated"
                );
            }
        }
        let previous = &self.nametags.nametag_anchors;
        if self.nametags.published_style.is_some()
            && (previous.len() != anchors.len()
                || previous.iter().zip(&anchors).any(|(a, b)| {
                    // Depth ordering distinguishes the two signed zeroes.
                    a != b
                        || a.view_depth.to_bits() != b.view_depth.to_bits()
                        || a.camera_forward_y.to_bits() != b.camera_forward_y.to_bits()
                }))
        {
            self.nametags.published_style = None;
        }
        std::mem::replace(&mut self.nametags.nametag_anchors, anchors)
    }

    /// Selects the local actor identity for a separate own-tag cosmetic colour.
    /// Name tags only, which the UI frame never draws.
    pub fn set_nametag_local_actor(&mut self, runtime_id: Option<u64>) {
        if self.nametags.nametag_local_actor != runtime_id {
            self.nametags.published_style = None;
        }
        self.nametags.nametag_local_actor = runtime_id;
    }

    /// The world-space tag quads for this frame's anchors.
    pub fn nametag_scene(&mut self) -> render_model::NametagScene {
        let scene = self.nametag_scene_if_changed(None).expect("forced scene");
        // A standalone caller need not have installed the result in the render destination.
        self.nametags.published_style = None;
        scene
    }

    /// Reuses the last scene only while its destination still holds the published atlas.
    /// Pass `None` if the destination was replaced or the previous scene was not retained.
    pub fn nametag_scene_if_changed(
        &mut self,
        previous_revision: Option<u64>,
    ) -> Option<render_model::NametagScene> {
        let palette = self.formatting_palette().copied().unwrap_or_default();
        self.nametags.nametag_atlas.set_palette(palette);
        let opacity = self
            .gameplay_settings()
            .value(launcher::menu::settings_options::SettingId::NametagBackgroundOpacity)
            as f32
            / 100.0;
        let (font, glyphs) = (&self.text.font, &self.images.session_glyphs);
        let dynamic_start = self.images.textures.dynamic_start();
        let style = self.screens.mod_ui.mod_nametag_style();
        if previous_revision == Some(self.nametags.nametag_atlas.revision())
            && self
                .nametags
                .published_style
                .as_ref()
                .is_some_and(|(previous, alpha)| previous.as_ref() == style && *alpha == opacity)
            && self.nametags.nametag_atlas.reusable(font)
        {
            return None;
        }
        let tags = &mut self.nametags;
        let appearance = nametags::retained::Appearance {
            style: style.cloned(),
            opacity,
            local: tags.nametag_local_actor,
        };
        if tags.nametag_atlas.reusable(font)
            && let Some(scene) =
                tags.quads
                    .place(&tags.nametag_anchors, &appearance, &mut tags.nametag_atlas)
        {
            tags.published_style = Some((appearance.style, opacity));
            return Some(scene);
        }
        let mut scene = nametags::build_nametag_scene(
            &self.nametags.nametag_anchors,
            style,
            font,
            &mut self.text.layouts,
            &mut self.nametags.nametag_atlas,
            &|page| {
                nametag_atlas::font_page(font, page).or_else(|| glyphs.page(dynamic_start, page))
            },
        );
        self.nametags.published_style = Some((style.cloned(), opacity));
        nametags::style::background_opacity(&mut scene, opacity);
        if let Some(style) = style {
            nametags::style::style_scene(&mut scene, style, self.nametags.nametag_local_actor);
        }
        self.nametags
            .quads
            .remember(&self.nametags.nametag_anchors, appearance, &scene);
        Some(scene)
    }

    /// The font drawing text now, even while a replacement is decoding.
    pub fn installed_font(&self) -> &Arc<RuntimeFontCatalog> {
        &self.text.font
    }

    /// Installs this session's font before label bounds reserve presentation resources; whether
    /// the session's art or fonts changed, which the UI frame also draws.
    pub fn prepare_nametag_layout(&mut self, runtime: &UiRuntime) -> bool {
        let changed = dynamic_textures::observe_session(self, runtime.session_id())
            | session_glyphs::observe(self, Some(runtime.session_glyphs()));
        self.nametags.nametag_bounds.begin_frame();
        changed
    }

    /// Tests painted label bounds without changing actor eligibility or depth policy.
    pub fn nametag_intersects_view(
        &mut self,
        anchor: &nametags::NametagAnchor,
        clip_from_world: glam::Mat4,
        rotation: glam::Quat,
    ) -> bool {
        let style = self.screens.mod_ui.mod_nametag_style();
        self.nametags.nametag_bounds.intersects_view(
            anchor,
            clip_from_world,
            rotation,
            &self.text.font,
            &mut self.text.layouts,
            style,
        )
    }

    /// Retained text-layout cache entries, exposed for the bounded-memory
    /// steady-state witnesses.
    #[cfg(test)]
    pub fn layout_cache_len(&self) -> usize {
        self.text.layouts.len()
    }

    /// Borrows loading readiness for the app's existing ordered preparation stage.
    pub fn startup_mut(&mut self) -> &mut startup::StartupPresentationState {
        &mut self.startup
    }
    /// Borrows loading readiness without advancing it.
    pub fn startup(&self) -> &startup::StartupPresentationState {
        &self.startup
    }
    /// Reports the currently presented loading stage to the app's hand adapter.
    pub fn loading_stage(&self) -> Option<LoadingStage> {
        self.loading_stage
    }
    /// Advances paper-doll presentation from the app's synchronous movement observation.
    /// Whether the doll's visibility changed; only it reaches a frame.
    pub fn observe_paper_doll(&mut self, now: u64, state: Option<paper_doll::State>) -> bool {
        let visible = self.preview.paper_doll.update(now, state);
        std::mem::replace(&mut self.hud.hud_frame.paper_doll_visible, visible) != visible
    }

    /// Physical pixels per GUI unit: a mod's scale lowered to fit the window, or the player's.
    pub fn effective_gui_scale(&self, physical_size: [u32; 2]) -> f32 {
        self.overriding_gui_scale(physical_size).unwrap_or_else(|| {
            ui::DesktopGuiScale::for_window(physical_size).scale(self.gui_scale_modifier)
        })
    }

    /// The mod's or fixed GUI scale used instead of the player's modifier.
    fn overriding_gui_scale(&self, physical_size: [u32; 2]) -> Option<f32> {
        if let Some(scale) = self.screens.mod_ui.gui_scale() {
            Some(ui::fit_gui_scale(physical_size, scale))
        } else {
            self.gui_scale_preference
                .map(|fixed| ui::gui_scale(physical_size, Some(fixed)) as f32)
        }
    }

    /// Effective and native GUI scales painted into a menu frame.
    pub(super) fn menu_gui_scales(&self, physical_size: [u32; 2]) -> [f32; 2] {
        match self.overriding_gui_scale(physical_size) {
            Some(scale) => [scale, scale],
            None => {
                let desktop = ui::DesktopGuiScale::for_window(physical_size);
                [
                    desktop.scale(self.gui_scale_modifier),
                    desktop.native_scale(self.gui_scale_modifier),
                ]
            }
        }
    }

    /// Text and sprite metrics at the effective GUI scale.
    pub(super) fn text_metrics(
        &self,
        physical_size: [u32; 2],
        dpi_scale: ui::DpiScale,
    ) -> TextMetrics {
        match self.overriding_gui_scale(physical_size) {
            Some(scale) => TextMetrics::for_gui_scale(dpi_scale, scale),
            None => TextMetrics::for_modifier(
                dpi_scale,
                ui::DesktopGuiScale::for_window(physical_size),
                self.gui_scale_modifier,
            ),
        }
    }

    /// Gameplay HUD geometry at the effective GUI scale.
    pub(in crate::ui_runtime::presentation) fn hud_geometry(
        &self,
        physical_size: [u32; 2],
        dpi_scale: f32,
    ) -> Option<GuiGeometry> {
        GuiGeometry::new(
            physical_size,
            dpi_scale,
            self.safe_area,
            self.effective_gui_scale(physical_size) / dpi_scale,
        )
    }

    /// The fixed GUI override, if one was requested.
    pub fn gui_scale_preference(&self) -> Option<u8> {
        self.gui_scale_preference
    }

    /// The gameplay HUD root's size in GUI units inside the safe area.
    pub fn hud_gui_viewport(&self, physical_size: [u32; 2], dpi_scale: f32) -> Option<[f32; 2]> {
        let geometry = self.hud_geometry(physical_size, dpi_scale)?;
        Some([geometry.gui_width, geometry.gui_height])
    }

    /// A window-logical point in the gameplay HUD root's GUI units, from the root's top left:
    /// the space of [`Self::hud_gui_viewport`], independent of any panel's own scaling.
    pub fn hud_gui_point(
        &self,
        logical: [f32; 2],
        physical_size: [u32; 2],
        dpi_scale: f32,
    ) -> Option<[f32; 2]> {
        self.hud_geometry(physical_size, dpi_scale)?;
        self.unfitted_hud_gui_point(logical, physical_size, dpi_scale)
    }

    /// [`Self::hud_gui_point`], also in a window too small to hold the HUD.
    pub fn unfitted_hud_gui_point(
        &self,
        logical: [f32; 2],
        physical_size: [u32; 2],
        dpi_scale: f32,
    ) -> Option<[f32; 2]> {
        let scale = self.effective_gui_scale(physical_size) / dpi_scale;
        let point = [
            (logical[0] - self.safe_area.left()) / scale,
            (logical[1] - self.safe_area.top()) / scale,
        ];
        point.iter().all(|value| value.is_finite()).then_some(point)
    }
}
