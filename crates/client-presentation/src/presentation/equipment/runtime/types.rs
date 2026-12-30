//! Equipment input, presentation, and cached-geometry types.

use std::sync::Arc;

use super::{STARTUP_MESH_ID_CAPACITY, session};
use render_model::{ActorArtworkLocation, ActorRigSubmission};
use render_model::{EntityRigId, item_mesh_rig_id};

/// Defines static mesh slots and derives their reserved count from the same variants.
macro_rules! reserved_item_meshes {
    ($($mesh:ident),+ $(,)?) => {
        /// Static meshes following startup and session item meshes.
        #[derive(Clone, Copy)]
        pub(super) enum ReservedItemMesh {
            $($mesh),+
        }

        impl ReservedItemMesh {
            pub(super) const COUNT: usize = [$(Self::$mesh),+].len();
        }
    };
}

reserved_item_meshes! {
    MapPaper,
    MapImage,
    ShieldSprite,
}

impl ReservedItemMesh {
    /// Returns this static mesh's ID below cosmetic and player skin rigs.
    pub(super) const fn rig(self) -> EntityRigId {
        let index = (STARTUP_MESH_ID_CAPACITY + session::MAX_SESSION_MESHES) as u32 + self as u32;
        assert!((index as usize) < render_model::ITEM_MESH_RIG_ID_CAPACITY);
        item_mesh_rig_id(index)
    }
}

/// Geometry namespace and resolved artwork page/layer identify each texture-derived mesh.
pub(super) type AttachableMeshKey = (bool, u32, (u16, u32));

/// The immutable image frame and pose used by Java's independently placed raster draw.
#[derive(Clone)]
pub(super) struct JavaRasterFrame {
    pub image_to_rig: bevy::math::Mat4,
    pub rest: Arc<[render_model::RenderBoneTransform]>,
    pub normal_axis: bevy::math::Vec3,
}

/// One stack an actor wears or holds, reduced to what drawing needs.
#[derive(Clone, Debug)]
pub struct WornItem {
    pub trim: Option<render_api::ItemTrim>,
    /// Image identity a held map samples, independent of its atlas icon variant.
    pub map_id: Option<i64>,
    /// Shield decoration shared with canonical inventory and actor equipment.
    pub shield_pattern: Option<Arc<render_api::ShieldPattern>>,
    /// Loaded projectile admitted for this stack, independent of display metadata.
    pub charged_projectile: Option<assets::item_use::ItemProjectileRole>,
    /// Grip admitted by the numeric item registry, copied from the canonical stack.
    pub grip: assets::item::grip::ItemGrip,
    /// Use and animation facts from the numerical registry admission.
    pub use_facts: client_world::EffectiveItemUse,
    pub identifier: Arc<str>,
    pub metadata: u32,
    /// Durability damage, when the stack carries it separately from its visual data value.
    pub damage: Option<u32>,
    pub kind: HeldKind,
    pub dye_rgb: Option<u32>,
    /// Actual stack enchantment state used by semantic item queries.
    pub enchanted: bool,
    /// Intrinsic shine admitted independently of stack enchantments.
    pub glint: assets::item::glint::ItemGlint,
    /// Data value, block and tags whose change re-equips a held stack.
    pub variant: actor_animation::StackVariant,
}

impl WornItem {
    /// Combines actual enchantments with the admitted intrinsic choice for visual shine.
    pub fn has_glint(&self) -> bool {
        self.enchanted || self.glint.enabled().unwrap_or(false)
    }
}

/// How a held stack is drawn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HeldKind {
    /// A flat compiled sprite.
    Sprite,
    /// A block item, by block visual id.
    Block(u32),
    /// A stack whose wire descriptor names a block state but whose aux value has no compiled item
    /// visual. `state` is the named state's visual and `item` the item's own block visual.
    RetainedBlock {
        state: Option<u32>,
        item: Option<u32>,
    },
    Other,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum MeshKey {
    Sprite(usize),
    Block(u32),
    /// A session icon, by its index in the session layer.
    Session(usize),
    /// A session custom block item's material sheet, by its index in the session layer.
    SessionBlock(usize),
}

#[derive(Clone, Debug, Default)]
pub struct ActorEquipmentInput {
    /// The equipment belongs to the player in this game window.
    pub is_local_player: bool,
    pub main: Option<WornItem>,
    pub off: Option<WornItem>,
    /// Helmet, chestplate, leggings, boots.
    pub armor: [Option<WornItem>; 4],
    /// Equipment replicated in the separate body slot.
    pub body: Option<WornItem>,
    pub sneaking: bool,
    pub sleeping: bool,
    /// Java 1.7 grips the main hand, when that mode poses this actor.
    pub java: Option<JavaGrip>,
}

impl ActorEquipmentInput {
    /// Returns only stacks that need a composed image on this draw.
    pub(crate) fn decorated_item(&self, layer: u8) -> Option<&WornItem> {
        match layer {
            super::LAYER_MAIN_HAND => self.main.as_ref(),
            super::LAYER_OFF_HAND => self.off.as_ref(),
            _ => self
                .armor
                .get(super::super::armor_slot_index(layer)?)?
                .as_ref(),
        }
        .filter(|item| item.trim.is_some() || item.shield_pattern.is_some())
    }
}

/// How Java's third-person hand holds the main-hand item.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct JavaGrip {
    /// A sword in use is held as a block.
    pub blocking: bool,
}

/// One extra instance plus the artwork page/layer its texture lives on.
#[derive(Clone)]
pub struct EquipmentPresentation {
    pub submission: ActorRigSubmission,
    pub location: ActorArtworkLocation,
}

/// Drawn equipment and the chest routing decision used by later cape composition.
pub struct EquipmentLayers<'a> {
    pub layers: &'a mut [EquipmentPresentation],
    pub wearing_elytra: bool,
}

/// An ordinary item already in camera space, or an attachable on the avatar skeleton.
pub struct FirstPersonItem {
    pub presentation: EquipmentPresentation,
    pub camera_space: bool,
    pub alpha_mode: render_model::HandItemAlphaMode,
    /// Block emission retained independently of the player's sampled world light.
    pub emitted_light: u8,
    /// Camera from item space under Java's hand stack; the item's bones then sit at rest.
    pub java_camera: Option<bevy::math::Mat4>,
    /// What a pack model's other controllers draw, in their order.
    pub overlays: Vec<EquipmentPresentation>,
    /// Whether the actor shader draws the item, as only it draws a pack model's materials.
    pub pack_model: bool,
    /// Java's sprite-depth normal in this rig frame, used for legacy normal rescaling.
    pub java_normal_axis: bevy::math::Vec3,
}

/// Which first-person arms the player render controller shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FirstPersonArms {
    pub right: bool,
    pub left: bool,
}

const FILLED_MAP: &str = assets::facts::FILLED_MAP_IDENTIFIER;
const SHIELD: &str = assets::facts::VanillaItem::Shield.identifier();

impl FirstPersonArms {
    /// The right arm shows for an empty hand or a map; the left for a map in either hand (a shield
    /// in the off hand keeps it hidden). The use-item conditions await the item-use queries.
    pub fn for_hands(main: Option<&str>, off: Option<&str>) -> Self {
        Self {
            right: main.is_none_or(|main| main == FILLED_MAP),
            left: (main == Some(FILLED_MAP) && off != Some(SHIELD)) || off == Some(FILLED_MAP),
        }
    }

    /// Shows the right arm when the main-hand item drew nothing, so the rig still swings.
    pub fn with_undrawn_main(self, main_drawn: bool) -> Self {
        Self {
            right: self.right || !main_drawn,
            ..self
        }
    }
}

/// Actor queries and sampled render timing for animated equipment.
#[derive(Clone, Copy)]
pub struct EquipmentAnimation<'a> {
    pub owner: &'a client_world::ActorSnapshot,
    pub rig: &'a actor_animation::ActorRigSnapshot<'a>,
    pub frame_alpha: f32,
    pub delta_seconds: f32,
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct BodyBones {
    pub(super) names: Vec<Box<str>>,
    /// The body is in a dance that bends its limbs.
    pub(super) bends: bool,
    pub(super) right_arm: Option<usize>,
    pub(super) right_item: Option<usize>,
    pub(super) left_item: Option<usize>,
    pub(super) head: Option<usize>,
}

pub(in crate::presentation::equipment) struct ArmorGeometry {
    pub(super) rig: EntityRigId,
    /// Its geometry in the catalog `rig` belongs to.
    pub(super) index: u32,
    pub(super) names: Vec<Box<str>>,
    pub(super) pivots: Vec<[f32; 3]>,
    pub(super) binding_expressions: Vec<bool>,
    /// The generated pieces at the end of `names`; empty for an authored model.
    pub(super) folded: Vec<actor_animation::custom_emotes::worn::FoldedBone>,
}

/// A controller's armour draw, including poses for bones absent from the owner's model.
pub(super) struct WornRender {
    /// The catalog `layer` and `geometry` index.
    pub assets: Arc<assets::RuntimeEntityAssets>,
    pub geometry: u32,
    pub layer: actor_animation::RenderTextureLayer,
    pub pose: Arc<[render_model::RenderBoneTransform]>,
    /// Bones named like a body bone that take `pose` instead, as they hang elsewhere.
    pub off_body: Vec<u32>,
}

impl WornRender {
    /// The selected model's identifier; `None` when the catalog lacks it.
    pub(super) fn geometry(&self) -> Option<&str> {
        let geometry = self.assets.geometries().get(self.geometry as usize)?;
        Some(&geometry.identifier)
    }

    /// The selected texture without its extension; a trimmed piece keeps the binding's own.
    pub(super) fn texture<'a>(&'a self, binding: &'a assets::EquipmentBinding) -> Option<&'a str> {
        if self.layer.trimmed {
            return Some(&binding.texture.identifier);
        }
        let source = self.assets.sources().get(self.layer.source as usize)?;
        source
            .path
            .strip_suffix(".png")
            .or_else(|| source.path.strip_suffix(".tga"))
    }
}

impl EquipmentAnimation<'_> {
    /// Supplies held selection and animation with identical hand, owner and use inputs. Only the
    /// main hand reports a loaded crossbow as charged.
    pub(super) fn held_input<'a>(
        self,
        equipment: &'a ActorEquipmentInput,
        off_hand: bool,
    ) -> actor_animation::AttachableAnimationInput<'a> {
        actor_animation::AttachableAnimationInput {
            held_item_scale: self.rig.held_item_scale,
            worn: false,
            hand_charged: equipment
                .main
                .as_ref()
                .is_some_and(|main| main.charged_projectile.is_some()),
            ..self.worn_input(equipment, assets::ArmorSlot::Helmet, &[])
        }
        .for_hand(off_hand)
    }

    /// Supplies the same main-hand use clock to worn selection and controller evaluation.
    pub(super) fn worn_input<'a>(
        self,
        equipment: &'a ActorEquipmentInput,
        slot: assets::ArmorSlot,
        variables: &'a [(&'a str, f32)],
    ) -> actor_animation::AttachableAnimationInput<'a> {
        let elapsed = self
            .owner
            .is_using_item()
            .then_some(self.rig.hand[1].use_ticks);
        let main = equipment.main.as_ref();
        let use_facts = main.map(|main| main.use_facts).unwrap_or_default();
        let duration = use_facts.ticks.unwrap_or_default();
        let offhand_firework = equipment.off.as_ref().is_some_and(|off| {
            off.use_facts.projectile == assets::item_use::ItemProjectileRole::Firework
        });
        equipment.attachable_input(actor_animation::AttachableAnimationInput {
            worn: true,
            worn_slot: slot as u8,
            frame_alpha: self.frame_alpha,
            delta_seconds: Some(self.delta_seconds),
            use_elapsed_ticks: elapsed,
            max_use_ticks: duration,
            animation_frame: inventory::held_animation_frame(
                use_facts.animation,
                elapsed,
                duration,
                main.and_then(|main| main.charged_projectile),
                offhand_firework,
            ),
            owner_variables: variables,
            ..Default::default()
        })
    }
}
