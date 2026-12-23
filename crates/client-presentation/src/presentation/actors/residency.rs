//! Admission of distinct player textures to the bounded shared skin arrays.
use super::{ActorPresentationBatch, ActorRigPresentation, ActorRigRoute};
use bevy::platform::collections::HashMap;
use render_api::SkinRgba8;
use render_model::{MAX_PLAYER_SKIN_SLOTS, MAX_RENDERED_PLAYERS, player_skins_fit};

/// Distinct skins admitted so far, in layer order.
#[derive(Default)]
pub(super) struct SkinAdmission {
    pub layers: Vec<SkinRgba8>,
    layer_of: HashMap<SkinRgba8, u32>,
    bytes: usize,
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

impl ActorPresentationBatch {
    /// Adds a cape or cosmetic texture after the body skins while the arrays have room.
    pub(crate) fn admit_skin(&mut self, skin: SkinRgba8) -> Option<u32> {
        let bytes = self
            .skin_layers
            .iter()
            .map(|skin| skin.len())
            .sum::<usize>()
            + skin.len();
        if !player_skins_fit(self.skin_layers.len() + 1, bytes) {
            return None;
        }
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
