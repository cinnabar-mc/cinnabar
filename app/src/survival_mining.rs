//! Reads the picked block and pack-owned destroy facts for ordered attack admission.

use assets::compiled::block_destroy::BlockDestroyFacts;
use client_world::game_mode_capabilities::GameModeCapabilities;
use gameplay::{
    mining::{creative_reach, hand_interaction_selection, protocol_input_mode, survival_reach},
    survival_mining::target::{DestroyCatalog, DestroyContext, DestroyObservation, DiggerQuery},
};
use semantic_input::identity::{InputAuthorityGeneration, InputSequence};
use session_world::{WorldSession, interaction_authority::observe_block};
use simulation_clock::identity::PositionAuthorityGeneration;

/// The camera ray a destroy target is picked with, and what trims it.
pub(crate) struct DestroyPick<'a> {
    pub(crate) origin: &'a client_presentation::local_player::InteractionOriginSnapshot,
    /// Ticked position the pick is trimmed from; the ray origin without one.
    pub(crate) ticked: Option<[f32; 3]>,
}

/// Reads the destroy facts used for this frame's block press.
pub(crate) fn observe_destroy_target(
    player_runtime: &client_state::PlayerRuntime,
    context: &crate::melee::MeleeContext,
    pick: DestroyPick<'_>,
    caps: Option<GameModeCapabilities>,
    input_mode: semantic_input::InputMode,
    input_authority: (InputAuthorityGeneration, InputSequence),
    position_authority_generation: PositionAuthorityGeneration,
) -> Option<DestroyObservation> {
    let caps = caps?;
    if context.focus.ui_focused {
        return None;
    }
    let selection = hand_interaction_selection(player_runtime)?;
    let input_mode = protocol_input_mode(input_mode);
    let observed = observe_block(
        pick.origin,
        &context.ui,
        &context.client_world,
        &context.collisions,
        selection,
        player_runtime.facts.player_game_mode(),
        (
            input_mode,
            if caps.creative_reach {
                creative_reach(input_mode)
            } else {
                survival_reach(input_mode)
            },
            input_authority,
            position_authority_generation,
        ),
    )?;
    if !observed.in_pick_range(pick.ticked.unwrap_or(observed.ray.origin), observed.reach) {
        return None;
    }
    let session = context.client_world.session.as_ref()?;
    DestroyContext {
        world: session.stream.authority(),
        collisions: &context.collisions,
        player: player_runtime,
        catalog: &SessionCatalog(session),
        effects: context.effects.mining_effects(),
        mode: context.physics.as_ref().map(|physics| physics.mode()),
    }
    .observe(observed)
}

/// Destroy facts of the session's blocks and compiled pack filters.
struct SessionCatalog<'a>(&'a WorldSession);

impl DestroyCatalog for SessionCatalog<'_> {
    fn native(&self, runtime_id: u32) -> BlockDestroyFacts {
        let stream = &self.0.stream;
        stream
            .runtime_assets()
            .resolve(stream.network_id_mode(), runtime_id)
            .destroy()
    }

    fn custom_seconds(
        &self,
        mining: &protocol::CustomBlockMining,
        item: Option<&str>,
        metadata: u32,
        has_tag: &dyn Fn(&str) -> bool,
    ) -> f32 {
        pack_runtime::custom_mining_seconds(mining, &self.0.mining_filters, item, metadata, has_tag)
    }

    fn digger_speed(&self, query: DiggerQuery<'_>) -> Option<i32> {
        digger_speed(&self.0.digger_filters, &query)
    }
}

/// The first matching digger entry's speed; an unknown block or undecidable entry has none.
fn digger_speed(filters: &pack_runtime::DiggerFilters, query: &DiggerQuery<'_>) -> Option<i32> {
    match pack_runtime::digger_match(
        query.digger,
        filters,
        query.block?,
        query.states,
        query.has_tag,
    ) {
        pack_runtime::DiggerMatch::Speed(speed) => Some(speed),
        pack_runtime::DiggerMatch::None | pack_runtime::DiggerMatch::Unresolved => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::{DiggerBlock, DiggerSpeed, ItemDigger, ItemRegistryEntry};
    use sim::ComponentDigger;
    use std::sync::Arc;

    const HAND: ComponentDigger = ComponentDigger {
        speed: 1.0,
        matched: false,
    };

    /// Resolves a digger as the destroy target does.
    fn component_digger(
        digger: &ItemDigger,
        filters: &pack_runtime::DiggerFilters,
        block: Option<&str>,
        states: Option<&[(Arc<str>, protocol::CustomStateValue)]>,
        has_tag: &dyn Fn(&str) -> Option<bool>,
        efficiency_level: u8,
    ) -> ComponentDigger {
        let query = DiggerQuery {
            digger,
            block,
            states,
            has_tag,
        };
        gameplay::survival_mining::target::component_digger(
            digger_speed(filters, &query),
            digger.use_efficiency,
            efficiency_level,
        )
    }

    fn pickaxe_query(use_efficiency: bool) -> ItemDigger {
        ItemDigger {
            use_efficiency,
            destroy_speeds: Arc::new([DiggerSpeed {
                block: DiggerBlock::Tags(
                    "q.any_tag('minecraft:is_pickaxe_item_destructible')".into(),
                ),
                speed: 8,
            }]),
        }
    }

    fn prepared(digger: &ItemDigger) -> pack_runtime::DiggerFilters {
        let entry = ItemRegistryEntry {
            components: Some(Arc::new(protocol::ItemComponents {
                digger: Some(Arc::new(digger.clone())),
                ..Default::default()
            })),
            ..protocol::vanilla_item_registry()[0].clone()
        };
        pack_runtime::DiggerFilters::new([&entry])
    }

    fn pickaxe_tag(tag: &str) -> Option<bool> {
        Some(tag == "minecraft:is_pickaxe_item_destructible")
    }

    #[test]
    fn truncated_custom_tags_do_not_accelerate_negated_digger_queries() {
        let mut nbt = b"\x0a\x00\x09\x09blockTags\x08\x82\x04".to_vec();
        for index in 0..256 {
            let tag = format!("test:tag{index}");
            nbt.push(u8::try_from(tag.len()).unwrap());
            nbt.extend_from_slice(tag.as_bytes());
        }
        nbt.push(12);
        nbt.extend_from_slice(b"test:omitted");
        nbt.push(0);
        let definitions =
            protocol::CustomBlocks::from_definitions([("test:block", nbt.as_slice())]);
        assert_eq!(definitions.blocks.len(), 1);
        assert_eq!(definitions.skipped, 1);
        let breg = assets::pinned_block_registry_bytes();
        let version = assets::active_content_registry_protocol();
        let records = assets::read_registry_for_protocol(breg, version).unwrap();
        let mut collisions = gameplay::movement::PhysicsCollisionRegistries::from_assets(
            breg,
            &records,
            include_bytes!("../../crates/assets/data/block-physics-v2259.bin"),
            version,
        )
        .unwrap();
        let (range, _) = collisions
            .begin_session_custom_blocks(&definitions)
            .unwrap();
        collisions.begin_session_hashed_custom_blocks(&definitions);
        let digger = ItemDigger {
            use_efficiency: true,
            destroy_speeds: Arc::new([DiggerSpeed {
                block: DiggerBlock::Tags("!q.any_tag('test:omitted')".into()),
                speed: 8,
            }]),
        };
        for (mode, id) in [
            (assets::NetworkIdMode::Sequential, range.start),
            (
                assets::NetworkIdMode::Hashed,
                definitions.blocks[0].hashed_states()[0].hash,
            ),
        ] {
            let has_tag = |tag: &str| {
                if collisions
                    .block_tags(mode, id)
                    .iter()
                    .any(|value| value.as_ref() == tag)
                {
                    Some(true)
                } else {
                    collisions.block_tags_complete(mode, id).then_some(false)
                }
            };
            assert_eq!(has_tag("test:tag0"), Some(true));
            assert_eq!(
                component_digger(
                    &digger,
                    &prepared(&digger),
                    Some("test:block"),
                    collisions.block_states(mode, id),
                    &has_tag,
                    5
                ),
                HAND
            );
        }
    }

    #[test]
    fn undecidable_component_digger_mines_like_a_hand() {
        let digger = pickaxe_query(true);
        let unprepared = pack_runtime::DiggerFilters::default();
        let concrete = Some("minecraft:red_concrete");
        assert_eq!(
            component_digger(&digger, &unprepared, concrete, None, &pickaxe_tag, 5),
            HAND
        );
        assert_eq!(
            component_digger(&digger, &prepared(&digger), None, None, &pickaxe_tag, 5),
            HAND
        );
    }

    #[test]
    fn matched_component_digger_adds_efficiency_only_when_it_opts_in() {
        let concrete = Some("minecraft:red_concrete");
        let opted_in = pickaxe_query(true);
        assert_eq!(
            component_digger(
                &opted_in,
                &prepared(&opted_in),
                concrete,
                None,
                &pickaxe_tag,
                2
            ),
            ComponentDigger {
                speed: 13.0,
                matched: true,
            }
        );
        let plain = pickaxe_query(false);
        assert_eq!(
            component_digger(&plain, &prepared(&plain), concrete, None, &pickaxe_tag, 2),
            ComponentDigger {
                speed: 8.0,
                matched: true,
            }
        );
        assert_eq!(
            component_digger(
                &plain,
                &prepared(&plain),
                concrete,
                None,
                &|_| Some(false),
                2
            ),
            HAND
        );
    }
}
