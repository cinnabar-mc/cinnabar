//! Explicit capability grants and their permission controls, declared together.

use serde::de::{Error as _, MapAccess, Visitor};

/// A permission derived from a field of [`ModGrants`].
pub struct Capability {
    pub name: &'static str,
    pub description: &'static str,
    /// Short name shown in permission controls.
    pub label: &'static str,
    /// Whether this capability can change combat, movement or gameplay input, read the player's
    /// chat, or write files outside the client.
    pub sensitive: bool,
    /// Whether this permission belongs exclusively to packet runtimes.
    pub packet_only: bool,
    pub enabled: fn(&ModGrants) -> bool,
    /// Whether every requested value for this capability is already granted.
    pub requested_allowed: fn(&ModGrants, &ModGrants) -> bool,
    pub set: fn(&mut ModGrants, bool, Option<&ModGrants>),
    /// The names a capability is limited to; empty for capabilities without a list.
    pub values: fn(&ModGrants) -> &[String],
}

impl Capability {
    /// Whether this permission applies to the selected runtime kind.
    pub fn applies_to(&self, packet: bool) -> bool {
        packet || !self.packet_only
    }
}

trait GrantValue {
    /// Adds all authority from another value.
    fn include(&mut self, other: &Self);
    /// Whether this field grants any authority.
    fn enabled(&self) -> bool;
    /// Whether this value includes all authority named by the request.
    fn covers(&self, requested: &Self) -> bool;
    /// Sets only authority explicitly named by the request for non-boolean fields.
    fn set(&mut self, enabled: bool, requested: Option<&Self>);
    /// Removes authority the ceiling does not hold, keeping the rest unchanged.
    fn cap(&mut self, ceiling: &Self);
    /// The names this value is limited to.
    fn values(&self) -> &[String] {
        &[]
    }
}
impl GrantValue for bool {
    fn include(&mut self, other: &Self) {
        *self |= *other;
    }
    fn enabled(&self) -> bool {
        *self
    }
    /// Treats a disabled request as covered, otherwise requires the grant.
    fn covers(&self, requested: &Self) -> bool {
        !requested || *self
    }
    fn set(&mut self, enabled: bool, _: Option<&Self>) {
        *self = enabled;
    }
    /// Stays enabled only when the ceiling enables it.
    fn cap(&mut self, ceiling: &Self) {
        *self &= *ceiling;
    }
}
impl GrantValue for Vec<String> {
    fn include(&mut self, other: &Self) {
        self.extend(other.iter().cloned());
    }
    fn enabled(&self) -> bool {
        !self.is_empty()
    }
    /// Requires every requested command name to be present in the retained grant.
    fn covers(&self, requested: &Self) -> bool {
        requested.iter().all(|value| self.contains(value))
    }
    fn set(&mut self, enabled: bool, requested: Option<&Self>) {
        *self = if enabled {
            requested.cloned().unwrap_or_default()
        } else {
            Vec::new()
        };
    }
    /// Keeps only command names the ceiling also lists.
    fn cap(&mut self, ceiling: &Self) {
        self.retain(|value| ceiling.contains(value));
    }
    fn values(&self) -> &[String] {
        self
    }
}

macro_rules! grants {
    (@packet) => { false };
    (@packet $value:literal) => { $value };
    ($(#[doc = $doc:literal] #[permission($label:literal, $sensitive:literal $(, $packet_only:literal)?)] pub $field:ident: $ty:ty,)* ) => {
        /// Explicit per-instance authority; optional capabilities are denied by default.
        #[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
        #[serde(default, deny_unknown_fields)]
        pub struct ModGrants { $(#[doc = $doc] pub $field: $ty,)* }
        impl ModGrants {
            /// Unions every declared capability for shared observations without changing host grants.
            pub fn include(&mut self, other: &Self) {
                $(GrantValue::include(&mut self.$field, &other.$field);)*
            }
            /// Limits authority to a ceiling such as a signed release's exact grants.
            ///
            /// A boolean capability stays enabled only when the ceiling enables it, and only
            /// command names the ceiling lists remain, so capabilities may still be turned off.
            pub fn cap(&mut self, ceiling: &Self) {
                $(GrantValue::cap(&mut self.$field, &ceiling.$field);)*
            }
            /// Whether every requested capability and command value fits within a signed ceiling.
            pub fn is_subset_of(&self, ceiling: &Self) -> bool {
                $(GrantValue::covers(&ceiling.$field, &self.$field))&&*
            }
            /// Every optional capability, generated from the same fields as serialization.
            pub const CAPABILITIES: &'static [Capability] = &[$(Capability {
                name: stringify!($field), description: $doc, label: $label, sensitive: $sensitive,
                packet_only: grants!(@packet $($packet_only)?),
                enabled: |grants| GrantValue::enabled(&grants.$field),
                requested_allowed: |grants, requested| GrantValue::covers(&grants.$field, &requested.$field),
                set: |grants, enabled, requested| GrantValue::set(&mut grants.$field, enabled, requested.map(|grants| &grants.$field)),
                values: |grants| GrantValue::values(&grants.$field),
            },)*];
        }
    };
}

grants! {
    /// Allows reading loaded blocks, biomes and block entities at any distance from the player.
    #[permission("Terrain", false)]
    pub terrain: bool,
    /// Allows bounded block reads anywhere in local worlds, which gain a read-only script pack.
    #[permission("Local server terrain", false)]
    pub local_terrain: bool,
    /// Allows local server terrain reads to load and tick the chunks they cover.
    #[permission("Local chunk simulation", true)]
    pub local_terrain_load: bool,
    /// Allows read-only current-session local inventory and status effect snapshots.
    #[permission("Player status", false)]
    pub player_state: bool,
    /// Allows reading the local wall-clock time and UTC offset.
    #[permission("Clock", false)]
    pub clock: bool,
    /// Allows this instance to replace visual time, weather, fog, effect visuals and local menu branding.
    #[permission("Environment", false)]
    pub environment: bool,
    /// Allows camera poses and remote player observations, including equipment and visible effects.
    #[permission("Player poses", false)]
    pub players: bool,
    /// Allows bounded local camera rotation, rigs, view tilt and scale, and teleport handlers.
    #[permission("Camera rotation", true)]
    pub camera: bool,
    /// Allows item-use pulses that skip the client's use repeat delays.
    #[permission("Item use", true)]
    pub item_use: bool,
    /// Lets the mod use items, attack, place blocks and send chat while you press nothing.
    #[permission("Act without input", true)]
    pub act: bool,
    /// Allows local key edges, reserved bindings and the retained settings panel.
    #[permission("Controls", true)]
    pub controls: bool,
    /// Allows bounded host-rendered HUD cards and a local custom crosshair.
    #[permission("HUD", false)]
    pub hud: bool,
    /// Allows bounded actor attack range and held-attack press requests.
    #[permission("Attack reach", true)]
    pub interaction: bool,
    /// Allows local physics snapshots and ordinary one-shot jump input requests.
    #[permission("Movement", true)]
    pub movement: bool,
    /// Allows the selected component's bounded settings file and private byte documents.
    #[permission("Settings file", false)]
    pub settings: bool,
    /// Slash commands whose argument names a new home-folder subfolder to write files in.
    #[permission("Output folders", true)]
    pub files: Vec<String>,
    /// Allows sandboxed post passes and bounded world primitives.
    #[permission("Rendering", false)]
    pub render: bool,
    /// Allows bounded retained world geometry.
    #[permission("World drawing", false)]
    pub world_draw: bool,
    /// Allows session-authorized actor observations.
    #[permission("Entity observation", false)]
    pub entity_observe: bool,
    /// Allows drawing attached to authorized actors.
    #[permission("Entity highlights", false)]
    pub entity_highlight: bool,
    /// Allows elevated drawing and protected world observations.
    #[permission("Through walls", false)]
    pub render_through_walls: bool,
    /// Allows bounded procedural drawing materials and host-meshed block grids.
    #[permission("Drawing materials", false)]
    pub render_material: bool,
    /// Allows sandboxed scene post effects.
    #[permission("Post effects", false)]
    pub render_post: bool,
    /// Lets render passes read scene depth.
    #[permission("Scene depth", false)]
    pub render_depth: bool,
    /// Allows non-player actor observations, including equipment and visible effects.
    #[permission("Entities", false)]
    pub entities: bool,
    /// Command names this instance may request; empty denies command requests.
    #[permission("Commands", true)]
    pub commands: Vec<String>,
    /// Allows reading and stopping sent chat and commands, and reading, changing and hiding received chat.
    #[permission("Chat", true)]
    pub chat: bool,
    /// Allows a package's overlay and view beside the container screens.
    #[permission("Screens", false)]
    pub screen: bool,
    /// Allows reading the session's items.
    #[permission("Items", false)]
    pub items: bool,
    /// Allows reading the session's recipes.
    #[permission("Recipes", false)]
    pub recipes: bool,
    /// Allows delivering a package's declared keys.
    #[permission("Keys", true)]
    pub keys: bool,
    /// Allows a package's vanilla inventory requests: creative takes and recipe fills.
    #[permission("Inventory requests", true)]
    pub inventory: bool,
    /// Allows a packet mod's explicit full-block highlights in its render frame.
    #[permission("Block highlights", false)]
    pub block_highlights: bool,
    /// Allows retained local fullbright lighting, without altering server light data.
    #[permission("Fullbright", false)]
    pub fullbright: bool,
    /// Allows observing and cancelling local sounds and requesting one-shot playback.
    #[permission("Sound", false)]
    pub audio: bool,
    /// Lets a trusted mod see and change every session packet, and add resource packs.
    #[permission("Session packets", true, true)]
    pub packets: bool,
    /// Links WASI clocks, randomness and captured output into a packet mod, never files or network.
    #[permission("WASI runtime", false, true)]
    pub wasi: bool,
}

/// Grants earlier versions wrote into saved mod lists and this one no longer has.
const RETIRED_GRANTS: [&str; 1] = ["packet_delay"];

/// Drops retired grants from saved lists and rejects unknown or repeated names.
pub fn saved_grants<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<ModGrants, D::Error> {
    deserializer.deserialize_map(SavedGrants)
}

struct SavedGrants;

impl<'de> Visitor<'de> for SavedGrants {
    type Value = ModGrants;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a saved grants object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<ModGrants, A::Error> {
        let mut grants = serde_json::Map::new();
        while let Some(name) = map.next_key::<String>()? {
            if grants.contains_key(&name) {
                return Err(A::Error::custom(format_args!("duplicate grant `{name}`")));
            }
            grants.insert(name, map.next_value()?);
        }
        for name in RETIRED_GRANTS {
            grants.remove(name);
        }
        serde_json::from_value(serde_json::Value::Object(grants)).map_err(A::Error::custom)
    }
}

impl ModGrants {
    /// Whether retained authority includes any capability restricted to packet runtimes.
    pub fn has_packet_only(&self) -> bool {
        Self::CAPABILITIES
            .iter()
            .any(|capability| capability.packet_only && (capability.enabled)(self))
    }

    /// Removes authority unavailable to the selected runtime, preserving unrelated capabilities.
    pub fn retain_applicable(&mut self, packet: bool) {
        for capability in Self::CAPABILITIES {
            if !capability.applies_to(packet) {
                (capability.set)(self, false, None);
            }
        }
    }

    /// Whether current input-owned gameplay is needed to serve any granted capability.
    pub fn needs_gameplay(&self) -> bool {
        self.terrain
            || self.players
            || self.camera
            || self.item_use
            || self.act
            || self.movement
            || self.interaction
            || self.inventory
            || self.entities
            || !self.commands.is_empty()
    }

    /// Keeps chunk bodies inline when any active mod has authority to read session packets.
    pub fn enables_upstream_client_cache<'a>(active: impl IntoIterator<Item = &'a Self>) -> bool {
        !active.into_iter().any(|grants| grants.packets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_grants_reject_duplicate_permissions_before_migration() {
        for json in [
            r#"{"camera":false,"packet_delay":true,"camera":true}"#,
            r#"{"commands":[],"commands":["ability"]}"#,
            r#"{"packet_delay":false,"packet_delay":true}"#,
        ] {
            let error = saved_grants(&mut serde_json::Deserializer::from_str(json)).unwrap_err();
            assert!(error.to_string().contains("duplicate grant"), "{error}");
        }
    }

    #[test]
    fn signed_grant_subsets_compare_every_capability_and_command_value() {
        let ceiling = ModGrants {
            hud: true,
            commands: vec!["help".into(), "list".into()],
            files: vec!["export".into()],
            ..Default::default()
        };
        assert!(ModGrants::default().is_subset_of(&ceiling));
        assert!(ceiling.is_subset_of(&ceiling));
        assert!(
            ModGrants {
                commands: vec!["help".into()],
                ..Default::default()
            }
            .is_subset_of(&ceiling)
        );
        assert!(
            !ModGrants {
                commands: vec!["op".into()],
                ..Default::default()
            }
            .is_subset_of(&ceiling)
        );
        for capability in ModGrants::CAPABILITIES {
            let mut requested = ModGrants::default();
            (capability.set)(&mut requested, true, Some(&ceiling));
            assert_eq!(
                requested.is_subset_of(&ModGrants::default()),
                !(capability.enabled)(&requested)
            );
        }
    }

    #[test]
    fn list_capabilities_expose_the_names_they_are_limited_to() {
        let grants = ModGrants {
            hud: true,
            files: vec!["export".into()],
            ..Default::default()
        };
        for capability in ModGrants::CAPABILITIES {
            let expected: &[&str] = if capability.name == "files" {
                &["export"]
            } else {
                &[]
            };
            assert_eq!((capability.values)(&grants), expected);
        }
    }

    #[test]
    fn only_active_packet_authority_disables_the_upstream_cache() {
        let frame = ModGrants {
            terrain: true,
            ..Default::default()
        };
        let packets = ModGrants {
            packets: true,
            ..Default::default()
        };
        assert!(ModGrants::enables_upstream_client_cache([]));
        assert!(ModGrants::enables_upstream_client_cache([&frame]));
        assert!(!ModGrants::enables_upstream_client_cache([
            &frame, &packets
        ]));
    }

    #[test]
    fn descriptors_cover_every_serialized_grant_and_default_off() {
        let grants = ModGrants::default();
        let json = serde_json::to_value(&grants).unwrap();
        let fields = json.as_object().unwrap();
        assert_eq!(fields.len(), ModGrants::CAPABILITIES.len());
        for capability in ModGrants::CAPABILITIES {
            assert!(fields.contains_key(capability.name));
            assert!(!(capability.enabled)(&grants));
            assert!(!capability.label.is_empty());
        }
    }
    #[test]
    fn gameplay_authority_is_marked_in_its_capability_definition() {
        for name in [
            "camera",
            "item_use",
            "act",
            "interaction",
            "packets",
            "controls",
            "movement",
            "commands",
            "chat",
            "files",
            "keys",
            "inventory",
            "local_terrain_load",
        ] {
            assert!(
                ModGrants::CAPABILITIES
                    .iter()
                    .find(|capability| capability.name == name)
                    .unwrap()
                    .sensitive,
                "{name}"
            );
        }
        assert!(
            !ModGrants::CAPABILITIES
                .iter()
                .find(|capability| capability.name == "settings")
                .unwrap()
                .sensitive
        );
    }
    #[test]
    fn cap_keeps_only_authority_the_ceiling_holds() {
        let mut grants = ModGrants::default();
        for capability in ModGrants::CAPABILITIES {
            (capability.set)(&mut grants, true, None);
        }
        grants.commands = vec!["help".into(), "op".into()];
        let mut uncapped = grants.clone();
        uncapped.cap(&ModGrants::default());
        assert_eq!(uncapped, ModGrants::default());
        let ceiling = ModGrants {
            hud: true,
            camera: true,
            commands: vec!["help".into(), "say".into()],
            ..Default::default()
        };
        grants.camera = false;
        grants.cap(&ceiling);
        assert_eq!(
            grants,
            ModGrants {
                hud: true,
                commands: vec!["help".into()],
                ..Default::default()
            }
        );
    }

    #[test]
    fn command_toggle_grants_only_declared_names() {
        let descriptor = ModGrants::CAPABILITIES
            .iter()
            .find(|capability| capability.name == "commands")
            .unwrap();
        let mut grants = ModGrants::default();
        (descriptor.set)(&mut grants, true, None);
        assert!(grants.commands.is_empty());
        let requested = ModGrants {
            commands: vec!["ability".into()],
            ..Default::default()
        };
        (descriptor.set)(&mut grants, true, Some(&requested));
        assert_eq!(grants.commands, ["ability"]);
        assert!((descriptor.requested_allowed)(&grants, &requested));
        let updated = ModGrants {
            commands: vec!["ability".into(), "say".into()],
            ..Default::default()
        };
        assert!(!(descriptor.requested_allowed)(&grants, &updated));
        (descriptor.set)(&mut grants, false, Some(&requested));
        assert!(grants.commands.is_empty());
    }
}
