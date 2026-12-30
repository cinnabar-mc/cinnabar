//! Admission of distinct player textures to the bounded shared skin arrays.
use super::{ActorPresentationBatch, ActorRigPresentation, ActorRigRoute};
use bevy::platform::collections::{HashMap, HashSet};
use render_api::SkinRgba8;
use render_model::{
    ACTOR_LAYER_BODY, ActorArtworkLocation, ActorRenderIdentity, MAX_PLAYER_SKIN_SLOTS,
    default_actor_skin_rgba8, player_skins_fit,
};

/// Distinct skins admitted so far, in layer order.
#[derive(Default)]
pub(crate) struct SkinAdmission {
    pub layers: Vec<SkinRgba8>,
    layer_of: HashMap<SkinRgba8, u32>,
    pub bytes: usize,
    /// The default skin's layer, held when the arrays cannot take every skin.
    fallback: Option<u32>,
}

impl SkinAdmission {
    /// An empty admission for `bodies`. When their distinct skins exceed the arrays, it holds a
    /// layer for the default skin so every body keeps a texture.
    pub(super) fn begin<'a>(
        &mut self,
        bodies: impl Iterator<Item = &'a ActorRigPresentation> + Clone,
        mut layers: Vec<SkinRgba8>,
    ) {
        let drawn = || {
            bodies
                .clone()
                .filter(|body| {
                    body.submission.route != ActorRigRoute::NoDraw && body.artwork.is_none()
                })
                .filter_map(|body| body.skin_rgba8.as_ref())
        };
        let count = drawn().count();
        let capacity = count.min(MAX_PLAYER_SKIN_SLOTS);
        layers.clear();
        layers.reserve(capacity);
        self.layers = layers;
        self.layer_of.clear();
        self.layer_of.reserve(capacity);
        self.bytes = 0;
        self.fallback = None;
        // Shared skins count once, but only a crowd that might not fit needs them compared.
        if !player_skins_fit(count, drawn().map(|skin| skin.len()).sum()) {
            let distinct: HashSet<&SkinRgba8> = drawn().collect();
            if !player_skins_fit(distinct.len(), distinct.iter().map(|skin| skin.len()).sum()) {
                self.fallback = self.admit(&default_actor_skin_rgba8());
            }
        }
    }

    /// Leaves no borrowed frame's skin pixels in the admission index.
    pub(super) fn finish(&mut self) -> Vec<SkinRgba8> {
        self.layer_of.clear();
        std::mem::take(&mut self.layers)
    }

    /// The skin's layer, or the default skin's when a new skin would exceed the arrays.
    pub fn admit(&mut self, skin: &SkinRgba8) -> Option<u32> {
        if let Some(&layer) = self.layer_of.get(skin) {
            return Some(layer);
        }
        if !player_skins_fit(self.layers.len() + 1, self.bytes + skin.len()) {
            return self.fallback;
        }
        let layer = self.layers.len() as u32;
        self.bytes += skin.len();
        self.layers.push(skin.clone());
        self.layer_of.insert(skin.clone(), layer);
        Some(layer)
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

    /// Starts ordered publication after any direct identity edits in the previous frame.
    pub(super) fn reset(&mut self, count: usize) {
        let slots = self.locations.get_or_insert_default();
        slots.clear();
        slots.reserve(count);
        self.assignments.clear();
        self.assignments.reserve(count);
        self.skin_bytes = 0;
        self.skin_count = 0;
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

/// Consumes unique, admitted bodies in priority order. World sampling already yields a single
/// rig per live runtime ID. Other producers resolve competing revisions before calling this.
pub(crate) fn assemble_bodies(
    batch: &mut ActorPresentationBatch,
    skins: &mut SkinAdmission,
    local: Option<ActorRigPresentation>,
    remotes: &mut Vec<ActorRigPresentation>,
) {
    let count = remotes.len() + usize::from(local.is_some());
    let ActorPresentationBatch {
        submissions,
        skin_layers,
        artwork,
    } = batch;
    submissions.clear();
    submissions.reserve(count);
    artwork.reset(count);
    skins.begin(
        local.iter().chain(remotes.iter()),
        std::mem::take(skin_layers),
    );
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
        let Some(layer) = skins.admit(&skin) else {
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
    *skin_layers = skins.finish();
}

#[test]
fn warmed_admission_reuses_storage_and_clears_empty_frame_assignments() {
    let body = |id| {
        super::local_diagnostic_presentation(
            7,
            0,
            id,
            render_api::PoseGeneration::new(5),
            [0.0, 64.0, 0.0],
            0.0,
            0.0,
        )
        .unwrap()
    };
    let mut batch = ActorPresentationBatch::default();
    let mut skins = SkinAdmission::default();
    let mut remotes = vec![body(2)];
    assemble_bodies(&mut batch, &mut skins, Some(body(1)), &mut remotes);
    assert!(remotes.is_empty());
    assert_eq!(batch.submissions[0].input.identity.runtime_id, 1);
    assert_eq!(batch.submissions[1].input.identity.runtime_id, 2);
    assert_eq!(batch.skin_layers.len(), 1);
    assemble_bodies(&mut batch, &mut skins, None, &mut remotes);
    assert!(batch.submissions.is_empty());
    assert!(batch.skin_layers.is_empty());
    assert!(batch.artwork.is_empty());
    let mut local = body(3);
    local.skin_rgba8 = Some(vec![77; 64 * 64 * 4].into());
    remotes.push(body(4));
    let (_, allocations) = test_alloc::count(|| {
        assemble_bodies(&mut batch, &mut skins, Some(local), &mut remotes);
    });
    assert_eq!(allocations, 0);
    assert_eq!(batch.skin_layers.len(), 2);
    assert_eq!(batch.submissions[0].texture_layer, 0);
    assert_eq!(batch.submissions[1].texture_layer, 1);
}
