//! Keep the last admitted mesh and sheet for each actor layer. Controller state and
//! placement are sampled independently, even when they keep selecting the same artwork.
use super::*;

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Selection {
    lifetime: (u64, i32, u64),
    binding: (bool, usize, Option<usize>),
    model: Option<(u32, u32, bool)>,
}

impl Selection {
    /// Catalog indices remain meaningful until the pack or session artwork is replaced.
    pub(super) fn new(
        body: &ActorRigSubmission,
        source: &pack::BindingSource,
        model: Option<(u32, u32, bool)>,
    ) -> Self {
        let id = body.input.identity;
        Self {
            lifetime: (id.session_id, id.dimension, id.spawn_revision.get()),
            binding: (source.from_pack, source.index, source.startup),
            model,
        }
    }
}

#[derive(Clone)]
pub(super) struct Mesh {
    pub rig: EntityRigId,
    pub location: ActorArtworkLocation,
    pub artwork: Arc<RuntimeEquipmentCatalog>,
    pub texture: usize,
}

struct Draw {
    selection: Selection,
    mesh: Mesh,
    armor: Option<(Arc<BodyBones>, ArmorBoneMap)>,
    frame: u64,
}

type HandMesh = (EntityRigId, ActorArtworkLocation, bool, [f32; 2]);

/// A sampled attachable in the other hand can require a fresh source every frame.
struct HandDraw {
    item: WornItem,
    dial: Option<u32>,
    stage: Option<u32>,
    mesh: HandMesh,
}

#[derive(Default)]
pub(super) struct Draws {
    /// Also fences assembled draws held outside the runtime, including across replacement.
    pub(super) artwork: Arc<()>,
    hands: [Option<HandDraw>; 2],
    layers: bevy::platform::collections::HashMap<(u64, u8, bool), Draw>,
    #[cfg(test)]
    hits: usize,
}

impl Draws {
    /// Retire assemblies without discarding independent mesh and atlas lookups.
    pub(super) fn renew_artwork(&mut self) {
        self.artwork = Arc::new(());
    }

    /// Releases references to a replaced catalog before its geometry slots are reused.
    pub(super) fn clear(&mut self) {
        self.renew_artwork();
        self.layers.clear();
        self.hands = Default::default();
    }

    /// Bounds storage to the same recent owners as the pose cache.
    pub(super) fn retain(&mut self, frame: u64) {
        let oldest = frame.saturating_sub(POSE_MEMO_RETENTION_FRAMES);
        self.layers.retain(|_, draw| draw.frame >= oldest);
    }

    /// A re-registered skin replaces the skeleton even when the rig ID stays the same.
    pub(super) fn armor(
        &mut self,
        slot: (u64, u8),
        selection: Selection,
        bones: &Arc<BodyBones>,
        frame: u64,
    ) -> Option<(Mesh, ArmorBoneMap)> {
        let draw = self.layers.get_mut(&(slot.0, slot.1, false))?;
        let (owner, map) = draw.armor.as_ref()?;
        if draw.selection != selection || !Arc::ptr_eq(owner, bones) {
            return None;
        }
        draw.frame = frame;
        #[cfg(test)]
        {
            self.hits += 1;
        }
        Some((draw.mesh.clone(), Arc::clone(map)))
    }

    /// Only direct armor geometries have a fixed map. External families select per owner.
    pub(super) fn remember_armor(
        &mut self,
        slot: (u64, u8),
        selection: Selection,
        bones: &Arc<BodyBones>,
        resolved: &(Mesh, ArmorBoneMap),
        frame: u64,
    ) {
        self.layers.insert(
            (slot.0, slot.1, false),
            Draw {
                selection,
                mesh: resolved.0.clone(),
                armor: Some((Arc::clone(bones), Arc::clone(&resolved.1))),
                frame,
            },
        );
    }
}

impl EquipmentRuntime {
    /// Keeps the ordinary hand's mesh independent of a moving or authored second hand.
    pub(super) fn hand_mesh(
        &mut self,
        item: &WornItem,
        input: actor_animation::AttachableAnimationInput<'_>,
    ) -> Option<HandMesh> {
        let slot = usize::from(input.off_hand);
        let stage = self.native_hand_frame(item, input);
        let dial = self.dial_frame(item);
        if let Some(draw) = &self.poses.resolved.hands[slot]
            && draw.stage == stage
            && draw.dial == dial
            && draw.item == *item
        {
            return Some(draw.mesh);
        }
        let mesh = self.held_mesh_with_use(item, input)?;
        self.poses.resolved.hands[slot] = Some(HandDraw {
            item: item.clone(),
            dial,
            stage,
            mesh,
        });
        Some(mesh)
    }

    /// Resolves a held controller's selected texture and mesh once per change of stage.
    pub(super) fn held_draw_mesh(
        &mut self,
        body: &ActorRigSubmission,
        slot: (u8, bool),
        source: &pack::BindingSource,
        assets: &RuntimeEntityAssets,
        geometry: u32,
        texture: u32,
    ) -> Option<Mesh> {
        let key = (body.input.identity.runtime_id, slot.0, slot.1);
        let selection = Selection::new(body, source, Some((geometry, texture, false)));
        let frame = self.poses.memo.frame;
        if let Some(draw) = self.poses.resolved.layers.get_mut(&key)
            && draw.selection == selection
            && draw.armor.is_none()
        {
            draw.frame = frame;
            return Some(draw.mesh.clone());
        }
        let path = &assets.sources().get(texture as usize)?.path;
        let name = path
            .strip_suffix(".png")
            .or_else(|| path.strip_suffix(".tga"))
            .unwrap_or(path);
        let (artwork, texture, location) = self.draw_artwork(name, source)?;
        let mesh_key = (
            source.from_pack,
            geometry,
            (location.page(), location.layer()),
        );
        let rig = self.attachable_mesh(assets, mesh_key, &artwork.textures()[texture])?;
        let mesh = Mesh {
            rig,
            location,
            artwork,
            texture,
        };
        self.poses.resolved.layers.insert(
            key,
            Draw {
                selection,
                frame,
                mesh: mesh.clone(),
                armor: None,
            },
        );
        Some(mesh)
    }

    /// Counts armor draws which skipped artwork, geometry and skeleton-map resolution.
    #[cfg(test)]
    pub(in crate::presentation::equipment) fn armor_draw_hits(&self) -> usize {
        self.poses.resolved.hits
    }
}
