//! What a game mode lets the local player do, decoupled from the block-breaking
//! wire mode. Mode defaults follow dragonfly's `world.GameMode` interface (MIT);
//! server ability bits refine them where the session actually sent evidence.

use protocol::{AbilitiesUpdate, AbilityLayerEvidence, AbilityLayersEvidence, PlayerGameMode};

/// Documented survival/adventure melee reach from the eye.
pub const SURVIVAL_ATTACK_REACH: f64 = 3.0;
/// Creative actor comparison cap; the input mode's shorter pick ray still applies.
pub const CREATIVE_ATTACK_REACH: f64 = 7.0;

/// Bedrock ability bit positions, per the pinned gophertunnel
/// `minecraft/protocol/ability.go`. Named bits are the boolean abilities mods can read
/// and the speeds the client uses.
pub mod ability_bit {
    pub const BUILD: u32 = 1 << 0;
    pub const MINE: u32 = 1 << 1;
    pub const DOORS_AND_SWITCHES: u32 = 1 << 2;
    pub const OPEN_CONTAINERS: u32 = 1 << 3;
    pub const ATTACK_PLAYERS: u32 = 1 << 4;
    pub const ATTACK_MOBS: u32 = 1 << 5;
    /// With Creative, overrides allow and deny blocks and breaks the markers themselves.
    pub const OPERATOR_COMMANDS: u32 = 1 << 6;
    pub const TELEPORT: u32 = 1 << 7;
    pub const INVULNERABLE: u32 = 1 << 8;
    pub const FLYING: u32 = 1 << 9;
    pub const MAY_FLY: u32 = 1 << 10;
    // Retained wire evidence, not a mining gate. Vanilla instant destruction checks
    // the creative game mode, not the Instabuild ability (see game-mode-updates.md).
    pub const INSTANT_BUILD: u32 = 1 << 11;
    pub const LIGHTNING: u32 = 1 << 12;
    pub const MUTED: u32 = 1 << 15;
    /// Overrides allow and deny blocks, and lets the player edit the markers themselves.
    pub const WORLD_BUILDER: u32 = 1 << 16;
    pub const NO_CLIP: u32 = 1 << 17;
    pub const PRIVILEGED_BUILDER: u32 = 1 << 18;
    pub const FLY_SPEED: u32 = 1 << 13;
    pub const VERTICAL_FLY_SPEED: u32 = 1 << 19;
}

/// Known ability-layer identities shared by effective permission consumers.
pub mod ability_layer {
    pub const COUNT: usize = 6;
    pub const BASE: usize = 1;
    pub const SPECTATOR: usize = super::SPECTATOR_LAYER_TYPE as usize;
}

/// Spectator ability layer type, per the pinned gophertunnel
/// `minecraft/protocol/ability.go` (`AbilityLayerTypeSpectator`).
pub const SPECTATOR_LAYER_TYPE: u16 = 2;

/// Effective server flight and whether local requests may change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlightAuthority {
    /// Ordinary layers permit the local flight toggle.
    Mutable(bool),
    /// A higher layer keeps its value across local toggle requests.
    Fixed(bool),
}

impl Default for FlightAuthority {
    fn default() -> Self {
        Self::Mutable(false)
    }
}

impl FlightAuthority {
    /// Returns the effective server value independently of local requests.
    #[must_use]
    pub const fn is_flying(self) -> bool {
        match self {
            Self::Mutable(value) | Self::Fixed(value) => value,
        }
    }
}

/// Which rule vanilla's block-permission check applies before the Build or Mine grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditPermission {
    /// Survival and Creative: the Build and Mine grants alone decide.
    Granted,
    /// Adventure: a held item's CanPlaceOn or CanDestroy list decides, and an empty hand
    /// needs the PrivilegedBuilder ability.
    Adventure { privileged_builder: bool },
}

/// What the player holds when vanilla checks one block edit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldEditItem {
    /// No item, or an empty stack.
    EmptyHand,
    /// An item whose relevant restriction list does (`true`) or does not name the block.
    Item { lists_block: bool },
}

/// The allow or deny marker that governs a column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditMarker {
    /// Non-builders may edit the column above this marker.
    Allow,
    /// Only players with marker authority may edit the column above this marker.
    Deny,
}

/// Marker authority for one cell, read from its column down from the cell itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EditMarkers {
    /// The highest allow or deny marker at or below the edited cell in its column.
    pub column: Option<EditMarker>,
    /// The edited cell is itself an allow or deny marker.
    pub target_is_marker: bool,
}

/// The interaction gates one game mode grants, after server ability overrides.
///
/// `attack_reach` is 0.0 exactly when attacking is disallowed. `creative_reach`
/// selects the block-pick reach profile, not a capability. `can_build` and `can_mine`
/// are the Build and Mine grants; [`Self::permits_edit_in`] adds the per-block adventure
/// rule and allow/deny marker authority. The full surface is modeled from the
/// authoritative reference; not every field gates a producer yet.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GameModeCapabilities {
    pub can_build: bool,
    pub can_mine: bool,
    /// Doors, trapdoors, fence gates, buttons and levers.
    pub can_use_switches: bool,
    pub can_open_containers: bool,
    /// Using a held item in the air (bows, food, tridents).
    pub can_use_items: bool,
    pub can_attack: bool,
    pub can_fly: bool,
    pub flight: FlightAuthority,
    pub creative_inventory: bool,
    /// Creative destruction route, independent of the Instabuild ability.
    pub instant_break: bool,
    pub invulnerable: bool,
    pub visible: bool,
    pub has_collision: bool,
    pub attack_reach: f64,
    pub creative_reach: bool,
    /// The WorldBuilder ability; false when no layer defines it.
    pub world_builder: bool,
    /// The OperatorCommands ability; false when no layer defines it.
    pub operator_commands: bool,
    pub edit_permission: EditPermission,
}

impl GameModeCapabilities {
    /// Mode defaults with no server evidence applied.
    pub const fn for_mode(mode: PlayerGameMode) -> Self {
        match mode {
            PlayerGameMode::Survival => Self {
                can_build: true,
                can_mine: true,
                can_use_switches: true,
                can_open_containers: true,
                can_use_items: true,
                can_attack: true,
                can_fly: false,
                flight: FlightAuthority::Mutable(false),
                creative_inventory: false,
                instant_break: false,
                invulnerable: false,
                visible: true,
                has_collision: true,
                attack_reach: SURVIVAL_ATTACK_REACH,
                creative_reach: false,
                world_builder: false,
                operator_commands: false,
                edit_permission: EditPermission::Granted,
            },
            PlayerGameMode::Creative => Self {
                can_build: true,
                can_mine: true,
                can_use_switches: true,
                can_open_containers: true,
                can_use_items: true,
                can_attack: true,
                can_fly: true,
                flight: FlightAuthority::Mutable(false),
                creative_inventory: true,
                instant_break: true,
                invulnerable: true,
                visible: true,
                has_collision: true,
                attack_reach: CREATIVE_ATTACK_REACH,
                creative_reach: true,
                world_builder: false,
                operator_commands: false,
                edit_permission: EditPermission::Granted,
            },
            // Adventure interacts and attacks; building and mining wait for
            // explicit server grants, and each edit also passes the adventure rule.
            PlayerGameMode::Adventure => Self {
                can_build: false,
                can_mine: false,
                can_use_switches: true,
                can_open_containers: true,
                can_use_items: true,
                can_attack: true,
                can_fly: false,
                flight: FlightAuthority::Mutable(false),
                creative_inventory: false,
                instant_break: false,
                invulnerable: false,
                visible: true,
                has_collision: true,
                attack_reach: SURVIVAL_ATTACK_REACH,
                creative_reach: false,
                world_builder: false,
                operator_commands: false,
                edit_permission: EditPermission::Adventure {
                    privileged_builder: false,
                },
            },
            PlayerGameMode::Spectator => Self {
                can_build: false,
                can_mine: false,
                can_use_switches: false,
                can_open_containers: false,
                can_use_items: false,
                can_attack: false,
                can_fly: false,
                flight: FlightAuthority::Fixed(true),
                creative_inventory: false,
                instant_break: false,
                invulnerable: true,
                visible: false,
                has_collision: false,
                attack_reach: 0.0,
                creative_reach: false,
                world_builder: false,
                operator_commands: false,
                edit_permission: EditPermission::Granted,
            },
            // Vanilla gives any id but survival its base game-mode logic, which
            // interacts freely; server abilities still refine Build and Mine.
            PlayerGameMode::Unknown => Self::for_mode(PlayerGameMode::Survival),
        }
    }

    /// Whether vanilla's block-permission rule admits one edit before its Build or Mine grant.
    ///
    /// In Adventure, holding an item replaces the PrivilegedBuilder check with that item's
    /// list: an item whose list omits the block, or has no list, may not edit it.
    pub const fn permits_edit(&self, held: HeldEditItem) -> bool {
        match (self.edit_permission, held) {
            (EditPermission::Granted, _) => true,
            (EditPermission::Adventure { privileged_builder }, HeldEditItem::EmptyHand) => {
                privileged_builder
            }
            (EditPermission::Adventure { .. }, HeldEditItem::Item { lists_block }) => lists_block,
        }
    }

    /// Whether this player's edits override allow and deny markers.
    ///
    /// WorldBuilder overrides them in every game mode. Bedrock also lets a Creative player
    /// with the OperatorCommands ability do the same; a Survival operator does not, so the
    /// game mode and the ability bit both matter. The ability bit, not the permission level,
    /// carries this authority: custom permissions can keep operator commands without the
    /// operator level. `instant_break` identifies the Creative game mode.
    pub const fn overrides_markers(&self) -> bool {
        self.world_builder || (self.instant_break && self.operator_commands)
    }

    /// Whether these capabilities admit one edit after marker authority is read.
    ///
    /// World builders and Creative operators bypass both the Adventure item-list rule and
    /// marker authority; the Build and Mine grants still decide their edit. An allow marker
    /// otherwise waives the Adventure item-list rule without granting Build or Mine. A deny
    /// marker refuses the edit. A marker block itself governs its own cell; its hardness
    /// keeps it from making destroy progress for anyone without marker authority.
    pub const fn permits_edit_in(&self, held: HeldEditItem, markers: EditMarkers) -> bool {
        if self.overrides_markers() {
            return true;
        }
        match markers.column {
            Some(EditMarker::Allow) => true,
            Some(EditMarker::Deny) => false,
            None => self.permits_edit(held),
        }
    }

    /// Whether a marker target must use its native -1 hardness instead of the carrier's value.
    ///
    /// The shared destroy carrier records the Education markers as breakable. Only players
    /// with marker authority may break the markers themselves, so every other admitted
    /// destroy must make no progress even when marker authority admits it.
    pub const fn marker_target_is_indestructible(&self, markers: EditMarkers) -> bool {
        markers.target_is_marker && !self.overrides_markers()
    }

    /// These capabilities for one block edit: Build and Mine stay granted only when
    /// [`Self::permits_edit_in`] admits what the player holds at the marker authority of
    /// the edited cell.
    #[must_use]
    pub const fn for_edit(mut self, held: HeldEditItem, markers: EditMarkers) -> Self {
        let permitted = self.permits_edit_in(held, markers);
        self.can_build &= permitted;
        self.can_mine &= permitted;
        self
    }

    /// Whether any block use (placement or interaction) is permitted.
    pub const fn can_use_blocks(&self) -> bool {
        self.can_use_items || self.can_build || self.can_use_switches || self.can_open_containers
    }

    /// Mode defaults with any server-sent ability bits folded in. Only bits an
    /// ability layer actually defines override a default; the rest stand.
    pub fn resolve(mode: PlayerGameMode, abilities: Option<&AbilitiesUpdate>) -> Self {
        let mut caps = Self::for_mode(mode);
        // Spectator mode supplies its own permission layer above ordinary grants.
        if mode == PlayerGameMode::Spectator {
            return caps;
        }
        let Some(abilities) = abilities else {
            return caps;
        };
        let resolved = |bit: u32| resolved_ability(abilities, bit);
        // Only the layered world builder ability counts. An undefined value means false.
        caps.world_builder = resolved(ability_bit::WORLD_BUILDER).unwrap_or(false);
        caps.operator_commands = resolved(ability_bit::OPERATOR_COMMANDS).unwrap_or(false);
        for (bit, field) in [
            (ability_bit::BUILD, &mut caps.can_build),
            (ability_bit::MINE, &mut caps.can_mine),
            (ability_bit::DOORS_AND_SWITCHES, &mut caps.can_use_switches),
            (ability_bit::OPEN_CONTAINERS, &mut caps.can_open_containers),
        ] {
            if let Some(value) = resolved(bit) {
                *field = value;
            }
        }
        if let EditPermission::Adventure { privileged_builder } = &mut caps.edit_permission {
            *privileged_builder = resolved(ability_bit::PRIVILEGED_BUILDER).unwrap_or(false);
        }
        if let Some(may_fly) = resolved(ability_bit::MAY_FLY) {
            caps.can_fly = may_fly;
        }
        if let Some(layer) = resolved_layer(abilities, ability_bit::FLYING) {
            let flying = layer.values & ability_bit::FLYING != 0;
            caps.flight = if layer.layer_type >= SPECTATOR_LAYER_TYPE {
                FlightAuthority::Fixed(flying)
            } else {
                FlightAuthority::Mutable(flying)
            };
        }
        if let Some(invulnerable) = resolved(ability_bit::INVULNERABLE) {
            caps.invulnerable = invulnerable;
        }
        if let Some(no_clip) = resolved(ability_bit::NO_CLIP) {
            caps.has_collision = !no_clip;
        }
        caps
    }
}

/// Base-layer abilities a game-mode change defines. Creative leaves Flying as it was.
pub const BASE_MODE_ABILITIES: u32 = ability_bit::FLYING
    | ability_bit::MAY_FLY
    | ability_bit::INSTANT_BUILD
    | ability_bit::INVULNERABLE
    | ability_bit::NO_CLIP;

/// Abilities spectator mode defines in its own layer.
const SPECTATOR_MODE_ABILITIES: u32 = ability_bit::BUILD
    | ability_bit::MINE
    | ability_bit::DOORS_AND_SWITCHES
    | ability_bit::OPEN_CONTAINERS
    | ability_bit::ATTACK_PLAYERS
    | ability_bit::ATTACK_MOBS
    | BASE_MODE_ABILITIES;

/// Rewrites received layers the way a game-mode change rewrites the player's abilities.
///
/// Every mode clears the whole spectator layer first. Survival and Adventure then define
/// Flying, MayFly, Instabuild, Invulnerable and NoClip as false in the base layer; Creative
/// grants MayFly, Instabuild and Invulnerable there and clears NoClip; Spectator defines its
/// own layer. Unknown modes only clear the spectator layer. Other layers and abilities stay.
pub fn assign_mode_layers(
    layers: &[AbilityLayerEvidence],
    mode: PlayerGameMode,
) -> Vec<AbilityLayerEvidence> {
    let mut assigned = layers
        .iter()
        .filter(|layer| layer.layer_type != SPECTATOR_LAYER_TYPE)
        .copied()
        .collect::<Vec<_>>();
    let (layer_type, abilities, values) = match mode {
        PlayerGameMode::Survival | PlayerGameMode::Adventure => {
            (ability_layer::BASE as u16, BASE_MODE_ABILITIES, 0)
        }
        PlayerGameMode::Creative => (
            ability_layer::BASE as u16,
            BASE_MODE_ABILITIES & !ability_bit::FLYING,
            ability_bit::MAY_FLY | ability_bit::INSTANT_BUILD | ability_bit::INVULNERABLE,
        ),
        PlayerGameMode::Spectator => (
            SPECTATOR_LAYER_TYPE,
            SPECTATOR_MODE_ABILITIES,
            ability_bit::FLYING | ability_bit::INVULNERABLE | ability_bit::NO_CLIP,
        ),
        PlayerGameMode::Unknown => return assigned,
    };
    // The last definition of a layer type is the one that resolves.
    let index = assigned
        .iter()
        .rposition(|layer| layer.layer_type == layer_type)
        .unwrap_or_else(|| {
            assigned.push(AbilityLayerEvidence {
                layer_type,
                abilities: 0,
                values: 0,
                fly_speed_bits: 0,
                vertical_fly_speed_bits: 0,
                walk_speed_bits: 0,
            });
            assigned.len() - 1
        });
    let layer = &mut assigned[index];
    layer.abilities |= abilities;
    layer.values = (layer.values & !abilities) | values;
    assigned
}

/// Resolves a boolean using the same typed layers as float abilities.
fn resolved_ability(update: &AbilitiesUpdate, bit: u32) -> Option<bool> {
    resolved_layer(update, bit).map(|layer| layer.values & bit != 0)
}

/// Higher layer types win; a repeated layer replaces that layer's entire definition.
pub fn resolved_layer(
    update: &AbilitiesUpdate,
    bit: u32,
) -> Option<&protocol::AbilityLayerEvidence> {
    let AbilityLayersEvidence::Received(layers) = &update.layers else {
        return None;
    };
    (0..ability_layer::COUNT as u16).rev().find_map(|kind| {
        layers
            .iter()
            .rev()
            .find(|layer| layer.layer_type == kind)
            .filter(|layer| layer.abilities & bit != 0)
    })
}

#[cfg(test)]
mod tests;
