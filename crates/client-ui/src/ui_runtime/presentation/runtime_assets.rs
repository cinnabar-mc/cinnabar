//! Skin and menu artwork updates for retained presentation.

use {super::*, ui::IconRef};

impl UiPresentationRuntime {
    /// Retains original UI skin pixels and compatibility hand rasters. Live model view/bob
    /// changes update geometry without regenerating a thumbnail or reuploading texture pixels.
    pub fn set_player_preview_skin(
        &mut self,
        skin: Option<&[u8]>,
        pose: player_preview::PlayerPreviewPose,
    ) {
        self.set_player_preview_poses(skin, pose, pose);
    }

    /// Poses model geometry separately from software hand rasters.
    /// Geometry turns do not rebuild texture pages; hand rasters follow pitch and sneaking.
    pub(super) fn set_player_preview_poses(
        &mut self,
        skin: Option<&[u8]>,
        pose: player_preview::PlayerPreviewPose,
        raster: player_preview::PlayerPreviewPose,
    ) {
        let default_skin = render_model::default_actor_skin_rgba8();
        let skin = skin
            .filter(|pixels| {
                let side = (pixels.len() / 4).isqrt();
                side != 0 && side * side * 4 == pixels.len()
            })
            .unwrap_or(default_skin.as_ref());
        let source_hash = self
            .set_gui_skin(skin)
            .unwrap_or_else(|| Sha256::digest(skin).into());
        let drawn = if self.gui_models.enabled {
            // Model pose and sway now only change geometry. Keep the software hand carriers
            // cached by skin/hand pose; they must not force a small model render/upload each frame.
            (
                player_preview::PreviewView::default(),
                0.0,
                Default::default(),
            )
        } else {
            (
                self.preview.player_preview_view,
                self.preview.player_preview_bob,
                self.preview.player_preview_gear.clone(),
            )
        };
        let raster = if self.gui_models.enabled {
            player_preview::PlayerPreviewPose::new(0.0, 0.0, raster.pitch_degrees, raster.sneaking)
        } else {
            raster
        };
        self.preview.player_preview_pose = Some(pose);
        if self.preview.player_preview_source_hash == Some(source_hash)
            && self.preview.player_preview_raster_pose == Some(raster)
            && self.preview.player_preview_drawn.as_ref() == Some(&drawn)
        {
            return;
        }
        self.preview.player_preview_pixels = Some(player_preview::PlayerPreviewRasters {
            preview: if self.gui_models.enabled {
                // The retained reference supplies the JSON-UI model's virtual coordinate basis.
                // No thumbnail is drawn: apply_gui_models replaces it with destination geometry.
                vec![
                    0;
                    (player_preview::PREVIEW_WIDTH * player_preview::PREVIEW_HEIGHT * 4) as usize
                ]
            } else {
                match self.preview.menu_preview_model.vertices.as_deref() {
                    Some(body) => player_preview::render_body_with_cape(
                        body,
                        skin,
                        &self.preview.menu_preview_model.rig(
                            raster,
                            drawn.0,
                            drawn.1,
                            [drawn.2.held.is_some(), false],
                        ),
                        &drawn.2,
                        self.preview.menu_preview_model.cape.as_ref(),
                    ),
                    None => player_preview::render(skin, raster, drawn.0, drawn.1, &drawn.2),
                }
            },
            left_hand: player_preview::render_hand(skin, raster, true),
            right_hand: player_preview::render_hand(skin, raster, false),
        });
        self.preview.player_preview_drawn = Some(drawn);
        self.preview.player_preview_source_hash = Some(source_hash);
        self.preview.player_preview_raster_pose = Some(raster);
        self.preview.preview_dirty = true;
        self.rebuild_dynamic_textures();
    }

    pub const fn player_preview_icon(&self) -> Option<IconRef> {
        self.preview.player_preview_icon
    }

    pub const fn player_hand_icons(&self) -> (Option<IconRef>, Option<IconRef>) {
        (self.hands.left_hand_icon, self.hands.right_hand_icon)
    }

    /// Rebuilds pages after their retained artwork or raster sources change.
    pub(in super::super) fn rebuild_dynamic_textures(&mut self) {
        dynamic_textures::rebuild(self);
    }

    /// Service art at `paths` on the art pages once the worker has packed them; the last atlas
    /// draws meanwhile.
    pub fn sync_menu_artwork(&mut self, paths: Vec<(String, u32)>) {
        let set = menu_artwork::ArtworkSet {
            paths,
            cosmetics: menu_artwork::cosmetic_requests::requested(
                &self.preview.menu_preview_model.cosmetics,
                &[],
                false,
            ),
            ..Default::default()
        };
        self.sync_artwork_set(set);
    }

    /// Returns whether the requested artwork changed or new pages arrived.
    pub(super) fn sync_artwork_set(&mut self, mut set: menu_artwork::ArtworkSet) -> bool {
        set.layers = self.preview.menu_preview_model.layers.clone();
        set.logo = self
            .menu
            .mod_menu_branding
            .as_ref()
            .and_then(|branding| branding.logo.clone());
        let changed = !set.same(&self.menu.menu_artwork_set);
        if changed {
            self.menu.menu_artwork_set = set.clone();
            self.menu.menu_artwork_loader.request(set);
        }
        changed | self.poll_menu_artwork()
    }

    /// Installs completed artwork even when the request stayed the same.
    pub(super) fn poll_menu_artwork(&mut self) -> bool {
        if self.menu.menu_artwork_loader.poll() {
            self.rebuild_dynamic_textures();
            return true;
        }
        false
    }

    /// Installs the latest requested art set's complete atlas.
    #[cfg(any(test, feature = "test-support"))]
    #[track_caller]
    pub fn finish_menu_artwork(&mut self) {
        self.menu.menu_artwork_loader.wait();
        self.rebuild_dynamic_textures();
    }

    pub fn menu_artwork_icon(&self, path: &str) -> Option<IconRef> {
        self.menu.menu_artwork.refs.get(path).copied()
    }
}
