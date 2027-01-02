//! Local attributes, abilities, movement states and item details, lowered from the shared
//! observation so that polling an unchanged record copies nothing on the host.

use super::{State, cinnabar::extension::player_state::Host};
use crate::{
    Abilities, Attributes, EquipmentDetails, MovementStates,
    module_observations::ModuleObservations,
};
use anyhow::Result;
use std::sync::Arc;
use wasmtime::{
    StoreContextMut,
    component::{Linker, LinkerInstance},
};

/// The interface's import name, as the WIT package declares it; the polling guest test counts
/// allocations when they differ.
const INTERFACE: &str = "cinnabar:extension/player-state@0.1.0";

/// A denied read is an error the guest can handle; an exhausted allowance traps.
type Read<T> = Result<Result<Option<Arc<T>>, String>>;

impl State {
    /// Charges one shared read and returns a record only while its session and dimension are live.
    fn read_local<T>(
        &mut self,
        record: fn(&ModuleObservations) -> Option<&Arc<T>>,
        scope: fn(&T) -> (u64, i32),
    ) -> Read<T> {
        self.player_state.read_budget()?;
        if !self.grants.player_state {
            return Ok(Err("player-state capability denied".into()));
        }
        let live = self.player_state.live_scope();
        Ok(Ok(record(&self.player_state.observations)
            .filter(|record| live == Some(scope(record)))
            .cloned()))
    }

    pub(super) fn local_attributes(&mut self) -> Read<Attributes> {
        self.read_local(|o| o.attributes.as_ref(), |r| (r.session, r.dimension))
    }

    pub(super) fn local_abilities(&mut self) -> Read<Abilities> {
        self.read_local(|o| o.abilities.as_ref(), |r| (r.session, r.dimension))
    }

    pub(super) fn local_movement_states(&mut self) -> Read<MovementStates> {
        self.read_local(|o| o.movement_states.as_ref(), |r| (r.session, r.dimension))
    }

    pub(super) fn local_equipment_details(&mut self) -> Read<EquipmentDetails> {
        self.read_local(
            |o| o.equipment_details.as_ref(),
            |r| (r.session, r.dimension),
        )
    }
}

/// Forwards imports to the generated host trait, whose records are owned copies.
macro_rules! copied {
    ($($wire:literal => $method:ident($($arg:ident: $ty:ty),*)),* $(,)?) => {
        #[cfg(test)]
        const COPIED: &[&str] = &[$($wire),*];

        /// Links every import that still returns an owned copy.
        fn link_copied(imports: &mut LinkerInstance<'_, State>) -> Result<()> {
            $(imports.func_wrap(
                $wire,
                |mut store: StoreContextMut<'_, State>, ($($arg,)*): ($($ty,)*)| {
                    Ok((Host::$method(store.data_mut(), $($arg),*)?,))
                },
            )?;)*
            Ok(())
        }
    };
}

copied! {
    "read-motion" => read_motion(),
    "read-vitals" => read_vitals(),
    "read-ping" => read_ping(),
    "read-player-heads" => read_player_heads(runtime_ids: Vec<u64>),
    "read-actors" => read_actors(),
    "read-actors-limited" => read_actors_limited(limit: u32),
    "read-actor-bones" => read_actor_bones(runtime_ids: Vec<u64>, names: Vec<String>),
    "read-actor-lives" => read_actor_lives(runtime_ids: Vec<u64>),
    "read-actor-equipment" => read_actor_equipment(runtime_ids: Vec<u64>),
    "read-actor-effects" => read_actor_effects(runtime_ids: Vec<u64>),
    "read-combat" => read_combat(after: u64, limit: u32),
    "read-combat-lives" => read_combat_lives(sequences: Vec<u64>),
    "read-chat" => read_chat(after: u64, limit: u32),
    "read-world-time" => read_world_time(),
    "read-world" => read_world(),
    "read-fps" => read_fps(),
    "read-display-revision" => read_display_revision(),
    "read-display-texts" => read_display_texts(),
    "read-boss-bars" => read_boss_bars(),
    "read-open-form" => read_open_form(),
    "read-sidebar" => read_sidebar(),
    "read-snapshot" => read_snapshot(),
    "read-revision" => read_revision(),
    "read-revisions" => read_revisions(),
    "read-selected-slot" => read_selected_slot(),
    "read-equipment" => read_equipment(),
    "read-effects" => read_effects(),
}

/// Replaces the generated interface, whose signatures would deep-copy each record per read.
/// Replacing any import drops the rest, so all of them are linked again here.
pub(in crate::runtime) fn link(linker: &mut Linker<State>) -> Result<()> {
    linker.allow_shadowing(true);
    let mut imports = linker.instance(INTERFACE)?;
    link_copied(&mut imports)?;
    imports.func_wrap(
        "read-attributes",
        |mut store: StoreContextMut<'_, State>, (): ()| {
            Ok((store.data_mut().local_attributes()?,))
        },
    )?;
    imports.func_wrap(
        "read-abilities",
        |mut store: StoreContextMut<'_, State>, (): ()| Ok((store.data_mut().local_abilities()?,)),
    )?;
    imports.func_wrap(
        "read-movement-states",
        |mut store: StoreContextMut<'_, State>, (): ()| {
            Ok((store.data_mut().local_movement_states()?,))
        },
    )?;
    imports.func_wrap(
        "read-equipment-details",
        |mut store: StoreContextMut<'_, State>, (): ()| {
            Ok((store.data_mut().local_equipment_details()?,))
        },
    )?;
    linker.allow_shadowing(false);
    Ok(())
}

#[cfg(test)]
mod tests {
    /// An import added to the WIT but not linked here would stop its guests from loading.
    #[test]
    fn every_player_state_import_is_linked_again() {
        let wit = include_str!("../../../mod-api/wit/extension.wit");
        let (_, interface) = wit.split_once("interface player-state {").unwrap();
        let (interface, _) = interface.split_once("\n}").unwrap();
        let mut declared: Vec<_> = interface
            .lines()
            .filter_map(|line| line.trim().split_once(": func("))
            .map(|(name, _)| name)
            .collect();
        let mut linked = super::COPIED.to_vec();
        linked.extend([
            "read-attributes",
            "read-abilities",
            "read-movement-states",
            "read-equipment-details",
        ]);
        declared.sort_unstable();
        linked.sort_unstable();
        assert_eq!(linked, declared);
    }
}
