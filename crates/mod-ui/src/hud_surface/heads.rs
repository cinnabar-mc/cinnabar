//! One set of host textures for every published player image.
use std::{
    collections::{BTreeMap, HashMap},
    hash::{BuildHasher, RandomState},
    sync::Arc,
};

use json_ui::{DataSource, Scalar};
use render_model::UiTexturePage;
use ui::mod_panel::{Surface, SurfaceValue};
use ui_engine::{atlas::SURFACE_HEADS, engine::FormEngine};

use crate::ModUi;

#[derive(Default)]
pub(crate) struct Heads {
    names: HashMap<u64, (String, bool)>,
    images: BTreeMap<String, UiTexturePage>,
    salt: RandomState,
    named: u64,
}

impl Heads {
    /// Installs one player's picture. Its name is unguessable, so a literal texture path never
    /// selects a player, and lasts until the player or the picture's size changes, so a path a
    /// screen still holds never draws somebody else.
    fn update(&mut self, id: u64, image: &UiTexturePage) -> bool {
        if let Some((key, live)) = self.names.get_mut(&id)
            && let Some(old) = self.images.get_mut(key)
        {
            *live = true;
            if old.dimensions() == image.dimensions() {
                let changed = old.identity() != image.identity();
                if changed {
                    *old = image.clone();
                }
                return changed;
            }
            self.images.remove(key);
        }
        self.named += 1;
        let key = format!(
            "{SURFACE_HEADS}{id}/{:016x}",
            self.salt.hash_one((id, self.named))
        );
        self.images.insert(key.clone(), image.clone());
        self.names.insert(id, (key, true));
        true
    }

    /// The texture `surface`'s binding `name` draws, if it names an available player.
    fn picture(&self, surface: &Surface, name: &str, granted: bool) -> Option<&str> {
        let id = surface.bindings.get(name)?.player_head();
        let (key, _) = self.names.get(&id.filter(|_| granted)?)?;
        Some(key)
    }

    /// Batch missing portraits from visible draw nodes into one atlas upload.
    pub(super) fn reserve<'a>(&self, engine: &FormEngine, paths: impl Iterator<Item = &'a str>) {
        if self.images.is_empty() {
            return;
        }
        let mut atlas = engine.textures.lock();
        let absent: Vec<_> = paths
            .filter(|key| key.starts_with(SURFACE_HEADS) && atlas.placement(key).is_none())
            .collect();
        if !absent.is_empty() {
            atlas.require(absent);
        }
    }
}

/// The picture each binding last handed to one owner's screens.
#[derive(Default)]
pub(crate) struct BoundHeads(BTreeMap<String, String>);

/// What writing pictures into bindings asks of the screens that read them.
#[derive(Default)]
pub(crate) struct Rebound {
    pub changed: bool,
    /// A picture came or went, which a conditional binding would miss until its condition holds:
    /// the screens bind afresh.
    pub restart: bool,
}

impl BoundHeads {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Hands `names`' current pictures to `data`; unchanged ones cost no allocation or repaint.
    pub fn write<'a>(
        &mut self,
        heads: &Heads,
        data: &mut Arc<DataSource>,
        surface: &Surface,
        granted: bool,
        names: impl Iterator<Item = &'a String>,
    ) -> Rebound {
        let mut rebound = Rebound::default();
        self.0.retain(|name, key| {
            let picture = heads.picture(surface, name, granted);
            rebound.restart |= picture.is_none()
                || picture != Some(key.as_str()) && !heads.images.contains_key(key);
            picture.is_some()
        });
        for name in names {
            if !matches!(
                surface.bindings.get(name),
                Some(SurfaceValue::PlayerHead(_))
            ) {
                continue;
            }
            let picture = heads.picture(surface, name, granted);
            let key = picture.unwrap_or_default();
            if !matches!(data.global_value(name), Some(Scalar::Text(old)) if old == key) {
                Arc::make_mut(data).set_global(name, Scalar::Text(key.into()));
                rebound.changed = true;
            }
            if picture.is_some() && self.0.get(name).is_none_or(|old| old != key) {
                rebound.restart |= self.0.insert(name.clone(), key.to_owned()).is_none();
            }
        }
        rebound
    }
}

impl ModUi {
    /// Resolves just the player IDs referenced by admitted HUD surfaces and the panel being
    /// painted against this world's roster.
    pub fn set_player_heads<'a>(
        &mut self,
        lookup: impl Fn(u64) -> Option<&'a UiTexturePage>,
    ) -> bool {
        let surfaces = &mut self.hud_surfaces;
        let heads = &mut surfaces.heads;
        let mut changed = false;
        let panel = self
            .mod_panel
            .as_ref()
            .filter(|panel| panel.painting() && self.panel_actor_authority.players)
            .map(|panel| panel.surface());
        for surface in surfaces
            .layers
            .iter()
            .filter(|layer| layer.authority.players)
            .map(|layer| layer.surface.as_ref())
            .chain(panel)
        {
            for id in ids(surface) {
                if let Some(image) = lookup(id) {
                    changed |= heads.update(id, image);
                }
            }
        }
        heads.names.retain(|_, (key, live)| {
            if std::mem::take(live) {
                return true;
            }
            heads.images.remove(key);
            changed = true;
            false
        });
        changed
    }

    /// Installs the current faces before anything paints. Only painted ones take atlas pages.
    pub fn prepare_player_heads(&self, engine: &FormEngine) {
        engine
            .textures
            .lock()
            .set_surface_heads(&self.hud_surfaces.heads.images);
    }
}

/// Invalidated world references never reach the roster.
fn ids(surface: &Surface) -> impl Iterator<Item = u64> + '_ {
    surface
        .bindings
        .values()
        .filter_map(SurfaceValue::player_head)
}
