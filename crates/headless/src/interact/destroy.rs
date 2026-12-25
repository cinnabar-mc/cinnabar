//! Destroy facts for a client without a compiled world pack.

use super::Scene;
use assets::compiled::block_destroy::{BlockDestroyFacts, builtin_destroy_facts};
use gameplay::{
    interaction_authority::FrozenBlockObservation,
    movement::PhysicsCollisionRegistries,
    survival_mining::target::{DestroyCatalog, DestroyContext, DestroyObservation, DiggerQuery},
};
use pack_runtime::{
    CustomMiningFilters, DiggerFilters, DiggerMatch, custom_mining_seconds, digger_match,
};

/// The session's custom mining rules and digger queries.
#[derive(Default)]
pub struct PackDestroy {
    mining: CustomMiningFilters,
    digger: DiggerFilters,
}

impl PackDestroy {
    pub fn new(
        blocks: &protocol::CustomBlocks,
        items: Option<&protocol::ItemRegistryEvent>,
    ) -> Self {
        Self {
            mining: CustomMiningFilters::new(blocks),
            digger: DiggerFilters::new(items.into_iter().flat_map(|items| items.entries.iter())),
        }
    }

    /// Follows a registry the server sent again.
    pub fn replace_items(&mut self, items: &protocol::ItemRegistryEvent) {
        self.digger = self.digger.replaced(items.entries.iter());
    }

    pub fn observe(
        &self,
        scene: &Scene<'_>,
        observed: FrozenBlockObservation,
    ) -> Option<DestroyObservation> {
        DestroyContext {
            world: scene.world,
            collisions: scene.collisions,
            player: &scene.items.player,
            catalog: &Catalog {
                packs: self,
                collisions: scene.collisions,
                mode: scene.world.network_id_mode(),
            },
            effects: scene.motion.effects.mining_effects(),
            mode: Some(scene.motion.physics.mode()),
        }
        .observe(observed)
    }
}

/// Native facts come from the block's name, since no carrier compiles them per state here.
struct Catalog<'a> {
    packs: &'a PackDestroy,
    collisions: &'a PhysicsCollisionRegistries,
    mode: assets::NetworkIdMode,
}

impl DestroyCatalog for Catalog<'_> {
    fn native(&self, runtime_id: u32) -> BlockDestroyFacts {
        self.collisions
            .block_identifier(self.mode, runtime_id)
            .map_or(BlockDestroyFacts::Unresolved, builtin_destroy_facts)
    }

    fn custom_seconds(
        &self,
        mining: &protocol::CustomBlockMining,
        item: Option<&str>,
        metadata: u32,
        has_tag: &dyn Fn(&str) -> bool,
    ) -> f32 {
        custom_mining_seconds(mining, &self.packs.mining, item, metadata, has_tag)
    }

    fn digger_speed(&self, query: DiggerQuery<'_>) -> Option<i32> {
        let matched = digger_match(
            query.digger,
            &self.packs.digger,
            query.block?,
            query.states,
            query.has_tag,
        );
        match matched {
            DiggerMatch::Speed(speed) => Some(speed),
            DiggerMatch::None | DiggerMatch::Unresolved => None,
        }
    }
}
