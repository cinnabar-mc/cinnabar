//! Initial font, art and retained presentation storage.

use super::*;

impl UiPresentationRuntime {
    pub fn new(font: Arc<RuntimeFontCatalog>) -> Result<Self, UiPresentationError> {
        Self::with_optional_hud(font, None)
    }

    pub fn with_hud(
        font: Arc<RuntimeFontCatalog>,
        hud: Arc<RuntimeHudCatalog>,
    ) -> Result<Self, UiPresentationError> {
        Self::with_optional_assets(font, Some(hud), None)
    }

    pub fn with_hud_and_icons(
        font: Arc<RuntimeFontCatalog>,
        hud: Arc<RuntimeHudCatalog>,
        icons: Arc<RuntimeIconCatalog>,
    ) -> Result<Self, UiPresentationError> {
        Self::with_optional_assets(font, Some(hud), Some(icons))
    }

    /// Installs the font and optional HUD/icon pages in one texture array.
    fn with_optional_assets(
        font: Arc<RuntimeFontCatalog>,
        hud: Option<Arc<RuntimeHudCatalog>>,
        icons: Option<Arc<RuntimeIconCatalog>>,
    ) -> Result<Self, UiPresentationError> {
        let font = {
            let _span = tracing::info_span!("ui.mod_font").entered();
            mod_ui::fonts::install(font).map_err(|_| UiPresentationError::InvalidFontTexture)?
        };
        let (textures, solid_texture_page, hud_textures, icon_refs) =
            match (hud.as_deref(), icons.as_deref()) {
                (Some(hud), None) => {
                    let (textures, solid_texture_page, hud_textures) =
                        font_texture_array_with_optional_hud(&font, Some(hud))?;
                    (textures, solid_texture_page, hud_textures, None)
                }
                (None, None) => {
                    let (textures, solid_texture_page) = font_texture_array(&font)?;
                    (textures, solid_texture_page, None, None)
                }
                (hud, icons) => font_texture_array_with_hud_and_icons(&font, hud, icons)?,
            };
        let textures = Arc::new(textures);
        Ok(Self {
            text: UiText {
                obfuscation: ObfuscationGlyphs::from_catalog(&font),
                base_font: Arc::clone(&font),
                mod_panel_font: None,
                font,
                layouts: TextLayoutCache::new(TEXT_CACHE_ENTRIES, TEXT_CACHE_BYTES),
            },
            local_player_identity: Default::default(),
            publication: FramePublication {
                rejected_frames: 0,
                revision: 0,
                last_input: None,
                frame_reuse: Default::default(),
                built_frame: None,
                frame_reuse_mismatches: 0,
                frames_built: 0,
                last_publication: None,
                #[cfg(debug_assertions)]
                repeats_since_check: 0,
                last_frame: None,
                assembly_nodes: Vec::new(),
                vertex_buffers: Default::default(),
                #[cfg(test)]
                tree_builds: 0,
                #[cfg(test)]
                redrawn_nodes: 0,
                #[cfg(test)]
                oreui_paints: 0,
            },
            debug: DebugPresentation {
                debug_lines: None,
                debug_overlay: debug_overlay::OverlayCache::default(),
            },
            gui_scale_preference: None,
            gui_scale_modifier: ui::GuiScaleModifier::default(),
            safe_area: SafeArea::ZERO,
            hud: HudPresentation {
                hud_textures,
                #[cfg(test)]
                hud_captures: 0,
                scoreboard: PresentedScoreboardCache::default(),
                scoreboard_owner_names: ScoreboardOwnerNameAuthority::default(),
                hud_frame: HudFrame::default(),
                inventory_cache: Some(Box::default()),
                inventory_preparation_revision: Default::default(),
                hud_cache: Default::default(),
                hud_painted: [false; 2],
                toast_animation: None,
                modal_animation: None,
                hud_renderers: Default::default(),
                hud_vignette: Default::default(),
                label_metrics: None,
                hud_elements: Default::default(),
                last_hud_diagnostics: Default::default(),
            },
            nametags: NametagPresentation {
                nametag_anchors: Vec::new(),
                nametag_local_actor: None,
                published_style: None,
                nametag_atlas: nametag_atlas::NametagAtlas::default(),
                nametag_bounds: Default::default(),
                quads: Default::default(),
                primitive_text: primitive_shapes::PrimitiveTextRasterizer::default(),
            },
            preview: PlayerPreviewState {
                player_model_revision: 0,
                paper_doll: Default::default(),
                player_preview_page: None,
                player_preview_source_hash: None,
                player_preview_pose: None,
                player_preview_raster_pose: None,
                player_preview_view: player_preview::PreviewView::default(),
                hud_preview_view: player_preview::PreviewView::Hud,
                menu_preview_model: player_preview::model::MenuPreviewModel::default(),
                menu_preview: player_preview::controller::MenuPreview::default(),
                player_preview_drawn: None,
                player_preview_bob: 0.0,
                player_preview_gear: player_preview::PreviewEquipment::default(),
                equipment_catalog: None,
                preview_equipment_selection: Default::default(),
                player_preview_pixels: None,
                preview_canvas: None,
                preview_dirty: false,
                player_preview_icon: None,
            },
            gui_models: Default::default(),
            hands: HandIcons {
                left_hand_icon: None,
                right_hand_icon: None,
                held_viewmodel_source: None,
                offhand_viewmodel_source: None,
                held_viewmodel_icon: None,
                offhand_viewmodel_icon: None,
            },
            menu: MenuPresentation {
                retained_menu: None,
                menu_artwork_set: Default::default(),
                mod_menu_branding: None,
                menu_artwork_loader: Default::default(),
                menu_artwork: menu_artwork::MenuArtworkAtlas::default(),
                // The title logo loads before any service art arrives.
                menu_artwork_dirty: true,
                menu_view: None,
                menu_hit_targets: Vec::new(),
                menu_skin_thumbnail_indices: Vec::new(),
                menu_cape_thumbnail_indices: Vec::new(),
                menu_cosmetic_thumbnail_indices: Vec::new(),
                menu_scrolls: Default::default(),
            },
            time: SceneTime {
                clock: frame_clock::FrameClock::default(),
                scene_clocks: Default::default(),
                scene_clock: Default::default(),
            },
            images: UiImages {
                blank_dynamic_page: textures.pages()[textures.dynamic_start()].clone(),
                textures,
                texture_session: None,
                item_glint: Default::default(),
                solid_texture_page,
                icon_catalog: icons,
                dial_frames: inventory::DialFrames::default(),
                icon_refs,
                session_icons: session_icons::SessionIconPage::default(),
                session_glyphs: session_glyphs::SessionGlyphPages::default(),
                missing_icons: Default::default(),
                logged_hotbar: Default::default(),
            },
            engine: None,
            engine_pack: None,
            player_heads_signature: None,
            player_heads_admitted: false,
            player_heads_rasters_revision: 0,
            screen_settings: Arc::default(),
            screens: forms::ScreenStates::default(),
            projections: forms::FrameProjections::default(),
            loading_stage: None,
            startup: StartupPresentationState::default(),
        })
    }

    /// Creates a presentation without an icon catalog.
    fn with_optional_hud(
        font: Arc<RuntimeFontCatalog>,
        hud: Option<Arc<RuntimeHudCatalog>>,
    ) -> Result<Self, UiPresentationError> {
        Self::with_optional_assets(font, hud, None)
    }
}
