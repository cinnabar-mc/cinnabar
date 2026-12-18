//! Static import inspection for admitted components, letting callers skip unimported frame captures.

use wasmtime::{
    Engine,
    component::{Component, types::ComponentItem},
};

/// Read-only observation streams imported by a loaded component.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObservedImports {
    pub actors: bool,
    pub actor_lives: bool,
    pub combat: bool,
    pub chat: bool,
    pub sidebar: bool,
    pub world_time: bool,
    pub fps: bool,
    pub vitals: bool,
    pub motion: bool,
    pub ping: bool,
    pub player_state_snapshot: bool,
    pub block_target: bool,
    pub damage_shake: bool,
}

impl ObservedImports {
    /// Enables every observation stream as a conservative fallback.
    pub const fn all() -> Self {
        Self {
            actors: true,
            actor_lives: true,
            combat: true,
            chat: true,
            sidebar: true,
            world_time: true,
            fps: true,
            vitals: true,
            motion: true,
            ping: true,
            player_state_snapshot: true,
            block_target: true,
            damage_shake: true,
        }
    }

    /// Inspects component imports once after compilation without executing guest code.
    pub fn from_component(engine: &Engine, component: &Component) -> Self {
        let mut observed = Self::default();
        for (name, item) in component.component_type().imports(engine) {
            let ComponentItem::ComponentInstance(instance) = item else {
                continue;
            };
            if is_extension_interface(name, "player-state") {
                for (export_name, export_item) in instance.exports(engine) {
                    if !matches!(export_item, ComponentItem::ComponentFunc(_)) {
                        continue;
                    }
                    match export_name {
                        "read-actors" | "read-actors-limited" => {
                            observed.actors = true;
                        }
                        "read-actor-lives" => {
                            observed.actor_lives = true;
                        }
                        "read-combat" | "read-combat-lives" => observed.combat = true,
                        "read-chat" => observed.chat = true,
                        "read-sidebar" => observed.sidebar = true,
                        "read-world-time" => observed.world_time = true,
                        "read-world" => {}
                        "read-fps" => observed.fps = true,
                        "read-vitals" => observed.vitals = true,
                        "read-motion" => observed.motion = true,
                        "read-ping" => observed.ping = true,
                        "read-snapshot" | "read-revision" | "read-revisions"
                        | "read-selected-slot" | "read-equipment" | "read-effects" => {
                            observed.player_state_snapshot = true
                        }
                        _ => {
                            // Fail open if a component imports an unfamiliar `player-state` export.
                            observed.actors = true;
                            observed.actor_lives = true;
                            observed.combat = true;
                            observed.chat = true;
                            observed.sidebar = true;
                            observed.world_time = true;
                            observed.fps = true;
                            observed.vitals = true;
                            observed.motion = true;
                            observed.ping = true;
                            observed.player_state_snapshot = true;
                        }
                    }
                }
            } else if is_extension_interface(name, "gameplay")
                && instance.get_export(engine, "read-block-target").is_some()
            {
                observed.block_target = true;
            } else if is_extension_interface(name, "camera")
                && instance.get_export(engine, "read-damage-shake").is_some()
            {
                observed.damage_shake = true;
            }
        }
        observed
    }
}

fn is_extension_interface(import_name: &str, interface: &str) -> bool {
    let Some(rest) = import_name.strip_prefix("cinnabar:extension/") else {
        return false;
    };
    rest == interface
        || rest.starts_with(interface) && rest.as_bytes().get(interface.len()) == Some(&b'@')
}
