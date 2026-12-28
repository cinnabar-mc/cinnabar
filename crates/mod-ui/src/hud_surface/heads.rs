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
}

impl Heads {
    /// Keeps untrusted literal texture paths from selecting a player by runtime ID.
    fn update(&mut self, id: u64, image: &UiTexturePage) -> bool {
        if let Some((key, live)) = self.names.get_mut(&id) {
            *live = true;
            if self.images.get(key).is_some_and(|old| {
                old.identity() == image.identity() && old.dimensions() == image.dimensions()
            }) {
                return false;
            }
            self.images.insert(key.clone(), image.clone());
            return true;
        }
        let key = format!("{SURFACE_HEADS}{id}/{:016x}", self.salt.hash_one(id));
        self.images.insert(key.clone(), image.clone());
        self.names.insert(id, (key, true));
        true
    }

    /// Updates only changed texture bindings, so steady pictures reuse their painted nodes.
    pub(crate) fn write(&self, data: &mut Arc<DataSource>, name: &str, id: Option<u64>) -> bool {
        let key = id
            .and_then(|id| self.names.get(&id))
            .map_or("", |(key, _)| key.as_str());
        if matches!(data.global_value(name), Some(Scalar::Text(old)) if old == key) {
            return false;
        }
        Arc::make_mut(data).set_global(name, Scalar::Text(key.into()));
        true
    }
}

impl ModUi {
    /// Resolves just the player IDs referenced by admitted surfaces against this world's roster.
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
            .filter(|_| self.panel_actor_authority.players)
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

    /// Packs all new faces together, keeping atlas uploads independent of the number of controls.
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
