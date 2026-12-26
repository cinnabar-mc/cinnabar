//! Admission of distinct player textures to the bounded shared skin arrays.
use super::{ActorPresentationBatch, ActorRigPresentation, ActorRigRoute};
use bevy::platform::collections::HashMap;
use render_api::SkinRgba8;
use render_model::{
    ACTOR_LAYER_BODY, ActorArtworkLocation, ActorRenderIdentity, MAX_PLAYER_SKIN_SLOTS,
    MAX_RENDERED_PLAYERS, player_skins_fit,
};

/// Distinct skins admitted so far, in layer order.
#[derive(Default)]
pub(super) struct SkinAdmission {
    pub layers: Vec<SkinRgba8>,
    layer_of: HashMap<SkinRgba8, u32>,
    pub bytes: usize,
}

impl SkinAdmission {
    /// An empty admission with room for every skin `bodies` can draw.
    pub fn for_bodies(bodies: &[ActorRigPresentation]) -> Self {
        let skins = bodies
            .iter()
            .filter(|body| body.artwork.is_none() && body.skin_rgba8.is_some())
            .count()
            .min(MAX_PLAYER_SKIN_SLOTS);
        Self {
            layers: Vec::with_capacity(skins),
            layer_of: HashMap::with_capacity(skins),
            bytes: 0,
        }
    }

    /// Whether the skin is admitted already or still fits the arrays.
    fn accepts(&self, skin: &SkinRgba8) -> bool {
        player_skins_fit(self.layers.len() + 1, self.bytes + skin.len())
            || self.layer_of.contains_key(skin)
    }

    /// The skin's layer, or `None` when a new skin would exceed the arrays.
    pub fn admit(&mut self, skin: &SkinRgba8) -> Option<u32> {
        if !self.accepts(skin) {
            return None;
        }
        Some(*self.layer_of.entry(skin.clone()).or_insert_with(|| {
            self.bytes += skin.len();
            self.layers.push(skin.clone());
            self.layers.len() as u32 - 1
        }))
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

/// Skins held for bodies queued nearest first, so later bodies the arrays cannot draw are
/// skipped before their animations are sampled.
#[derive(Default)]
pub(crate) struct SkinReservations {
    skins: SkinAdmission,
    /// Some reserved bodies may still fail final bounds admission.
    unconfirmed: bool,
}

impl SkinReservations {
    /// Whether `bodies` could exceed the arrays; smaller crowds need no reservations.
    pub fn needed(bodies: usize) -> bool {
        bodies > MAX_RENDERED_PLAYERS
    }

    /// Holds the skin's layer; `false` when none is left.
    pub fn reserve(&mut self, skin: &SkinRgba8) -> bool {
        let held = self.skins.layers.len();
        let admitted = self.skins.admit(skin).is_some();
        self.unconfirmed |= self.skins.layers.len() > held;
        admitted
    }

    /// Whether confirmed bodies alone leave no room for this skin.
    pub fn exhausted(&self, skin: &SkinRgba8) -> bool {
        !self.unconfirmed && !self.skins.accepts(skin)
    }

    /// Releases every reservation the finished `bodies` did not use.
    pub fn confirm<'a>(&mut self, bodies: impl Iterator<Item = &'a ActorRigPresentation>) {
        if !std::mem::take(&mut self.unconfirmed) {
            return;
        }
        self.skins = SkinAdmission::default();
        for body in bodies {
            if body.submission.route != ActorRigRoute::NoDraw
                && body.artwork.is_none()
                && let Some(skin) = &body.skin_rgba8
            {
                self.skins.admit(skin);
            }
        }
    }
}
