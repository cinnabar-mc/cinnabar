//! Admission of distinct player textures to the bounded shared skin arrays.
use super::{ActorPresentationBatch, ActorRigPresentation, ActorRigRoute};
use bevy::platform::collections::{HashMap, HashSet, hash_map::Entry};
use render_api::SkinRgba8;
use render_model::{
    ACTOR_LAYER_BODY, ActorArtworkLocation, ActorRenderIdentity, MAX_PLAYER_SKIN_SLOTS,
    default_actor_skin_rgba8, player_skins_fit,
};

/// Distinct skins admitted so far, in layer order.
#[derive(Default)]
pub(super) struct SkinAdmission {
    pub layers: Vec<SkinRgba8>,
    layer_of: HashMap<SkinRgba8, u32>,
    pub bytes: usize,
    /// The default skin's layer, held when the arrays cannot take every skin.
    fallback: Option<u32>,
}

impl SkinAdmission {
    /// An empty admission for `bodies`. When their distinct skins exceed the arrays, it holds a
    /// layer for the default skin so every body keeps a texture.
    pub fn for_bodies<'a>(bodies: impl Iterator<Item = &'a ActorRigPresentation> + Clone) -> Self {
        let drawn = || {
            bodies
                .clone()
                .filter(|body| {
                    body.submission.route != ActorRigRoute::NoDraw && body.artwork.is_none()
                })
                .filter_map(|body| body.skin_rgba8.as_ref())
        };
        let (count, bytes) = drawn().fold((0, 0), |(count, bytes), skin| {
            (count + 1, bytes + skin.len())
        });
        let mut skins = Self {
            layers: Vec::with_capacity(count.min(MAX_PLAYER_SKIN_SLOTS)),
            layer_of: HashMap::with_capacity(count.min(MAX_PLAYER_SKIN_SLOTS)),
            ..Default::default()
        };
        // Shared skins count once, but only a crowd that might not fit needs them compared.
        if !player_skins_fit(count, bytes) {
            let distinct: HashSet<&SkinRgba8> = drawn().collect();
            if !player_skins_fit(distinct.len(), distinct.iter().map(|skin| skin.len()).sum()) {
                skins.fallback = skins.admit(default_actor_skin_rgba8());
            }
        }
        skins
    }

    /// The skin's layer, or the default skin's when a new skin would exceed the arrays.
    pub fn admit(&mut self, skin: SkinRgba8) -> Option<u32> {
        let entry = match self.layer_of.entry(skin) {
            Entry::Occupied(entry) => return Some(*entry.get()),
            Entry::Vacant(entry) => entry,
        };
        let bytes = self.bytes + entry.key().len();
        if !player_skins_fit(self.layers.len() + 1, bytes) {
            return self.fallback;
        }
        let layer = self.layers.len() as u32;
        self.bytes = bytes;
        self.layers.push(entry.key().clone());
        entry.insert(layer);
        Some(layer)
    }
}

/// Batches the unique bodies admitted by the animation store, with the local skin first.
/// Draining the caller's storage avoids rebuilding a runtime-id map and two body arrays.
pub(crate) fn select_admitted_bodies(
    local_runtime_id: u64,
    local_visible: bool,
    local: Option<ActorRigPresentation>,
    remotes: &mut Vec<ActorRigPresentation>,
) -> ActorPresentationBatch {
    let local = local_visible
        .then_some(local)
        .flatten()
        .filter(|local| local.submission.input.identity.runtime_id == local_runtime_id);
    let count = remotes.len() + usize::from(local.is_some());
    let mut artwork = BatchArtwork::for_bodies(count);
    let mut skins = SkinAdmission::for_bodies(local.iter().chain(remotes.iter()));
    let mut submissions = Vec::with_capacity(count);
    for mut presentation in local.into_iter().chain(remotes.drain(..)) {
        let hidden = presentation.submission.route == ActorRigRoute::NoDraw;
        artwork.push(
            presentation.submission.input.identity,
            if hidden { None } else { presentation.artwork },
        );
        if hidden {
            presentation.submission.texture_layer = u32::MAX;
            submissions.push(presentation.submission);
            continue;
        }
        if presentation.artwork.is_some() {
            submissions.push(presentation.submission);
            continue;
        }
        let Some(skin) = presentation.skin_rgba8 else {
            presentation.submission.route = ActorRigRoute::NoDraw;
            presentation.submission.texture_layer = u32::MAX;
            submissions.push(presentation.submission);
            continue;
        };
        let Some(layer) = skins.admit(skin) else {
            presentation.submission.route = ActorRigRoute::NoDraw;
            presentation.submission.texture_layer = u32::MAX;
            submissions.push(presentation.submission);
            continue;
        };
        presentation.submission.texture_layer = layer;
        submissions.push(presentation.submission);
    }
    artwork.skin_bytes = skins.bytes;
    artwork.skin_count = skins.layers.len();
    ActorPresentationBatch {
        submissions,
        skin_layers: skins.layers,
        artwork,
    }
}

type Assignments = std::collections::HashMap<ActorRenderIdentity, ActorArtworkLocation>;

/// Indexed locations for the publication passes and the scene's final identity map.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BatchArtwork {
    assignments: Assignments,
    locations: Option<Vec<Option<ActorArtworkLocation>>>,
    pub(super) skin_bytes: usize,
    pub(super) skin_count: usize,
}

impl BatchArtwork {
    /// Display entities assembled by other publishers supply only identity assignments.
    pub(crate) fn at(
        &self,
        index: usize,
        identity: ActorRenderIdentity,
    ) -> Option<ActorArtworkLocation> {
        self.locations
            .as_ref()
            .and_then(|slots| slots.get(index))
            .copied()
            .unwrap_or_else(|| self.assignments.get(&identity).copied())
    }

    /// Records an append to the ordered draw list.
    pub(crate) fn push(
        &mut self,
        identity: ActorRenderIdentity,
        location: Option<ActorArtworkLocation>,
    ) {
        if let Some(slots) = &mut self.locations {
            slots.push(location);
        }
        if let Some(location) = location {
            self.assignments.insert(identity, location);
        }
    }

    /// Updates a body or equipment texture in place.
    pub(crate) fn set(
        &mut self,
        index: usize,
        identity: ActorRenderIdentity,
        location: Option<ActorArtworkLocation>,
    ) {
        if let Some(slot) = self
            .locations
            .as_mut()
            .and_then(|slots| slots.get_mut(index))
        {
            if *slot == location {
                return;
            }
            *slot = location;
        }
        if let Some(location) = location {
            self.assignments.insert(identity, location);
        } else {
            self.assignments.remove(&identity);
        }
    }

    pub(super) fn for_bodies(count: usize) -> Self {
        Self {
            locations: Some(Vec::with_capacity(count)),
            assignments: Assignments::with_capacity(count),
            ..Default::default()
        }
    }
}

impl std::ops::Deref for BatchArtwork {
    type Target = Assignments;

    fn deref(&self) -> &Self::Target {
        &self.assignments
    }
}

impl std::ops::DerefMut for BatchArtwork {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // Direct identity edits, including a hand prepended at publication, can reorder draws.
        self.locations = None;
        &mut self.assignments
    }
}

#[cfg(test)]
impl<const N: usize> From<[(ActorRenderIdentity, ActorArtworkLocation); N]> for BatchArtwork {
    fn from(entries: [(ActorRenderIdentity, ActorArtworkLocation); N]) -> Self {
        Self {
            assignments: entries.into(),
            ..Default::default()
        }
    }
}

impl ActorPresentationBatch {
    /// The runtime-skin flag for an admitted body, or none when controllers cannot style it.
    pub(crate) fn body_render_skin(&self, index: usize) -> Option<bool> {
        let body = &self.submissions[index];
        let catalog_artwork = self.artwork.at(index, body.input.identity).is_some();
        let runtime_skin =
            !catalog_artwork && (body.texture_layer as usize) < self.skin_layers.len();
        (body.input.identity.layer == ACTOR_LAYER_BODY && (catalog_artwork || runtime_skin))
            .then_some(runtime_skin)
    }

    /// Adds a cape or cosmetic texture after the body skins while the arrays have room.
    pub(crate) fn admit_skin(&mut self, skin: SkinRgba8) -> Option<u32> {
        let resident = if self.artwork.skin_count == self.skin_layers.len() {
            self.artwork.skin_bytes
        } else {
            self.skin_layers.iter().map(|skin| skin.len()).sum()
        };
        let bytes = resident + skin.len();
        if !player_skins_fit(self.skin_layers.len() + 1, bytes) {
            return None;
        }
        self.artwork.skin_bytes = bytes;
        self.artwork.skin_count = self.skin_layers.len() + 1;
        self.skin_layers.push(skin);
        Some(self.skin_layers.len() as u32 - 1)
    }
}
