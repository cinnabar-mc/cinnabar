//! Using the held item in the air: eating, drawing, throwing, equipping and boosting.

use super::{AimScene, Interactions, Scene, aim::Target};
use gameplay::{
    block_use::block_takes_use_press,
    item_use::{
        AirUse, ArmorEquip, RiptideFacing, UseFrame, admit_on_tick,
        selection::{hand_needs_met, hand_projectile, selected_air_use_with_projectile},
    },
    melee::swing_duration,
    mining::{hand_interaction_selection, verified_selection},
    movement::InteractionSample,
};
use protocol::PlayerGameMode;
use semantic_input::Action;

impl Interactions {
    /// Whether use input reaches the held item, and whether its button is down.
    fn use_button(scene: &Scene<'_>) -> (bool, bool) {
        let admitted = !scene.screen_open()
            && scene
                .items
                .player
                .facts
                .game_mode_capabilities()
                .is_none_or(|caps| caps.can_use_items);
        (
            admitted,
            admitted && scene.actions.phases[Action::Use as usize].held,
        )
    }

    /// Imports the server's item-use flag after publishing the last local one.
    fn take_server_use(&mut self, scene: &mut Scene<'_>) {
        let physics = &mut scene.motion.physics;
        if physics.take_server_item_use_stop() {
            self.item_use.stop_for_server_control();
        }
        self.publish_using(scene);
        if let Some(using) = scene.motion.physics.take_server_using_item() {
            self.item_use.adopt_server_using_item(Some(using));
        }
    }

    /// Writes a local start or end into movement's live flags.
    fn publish_using(&mut self, scene: &mut Scene<'_>) {
        if let Some(using) = self.item_use.take_local_using_item() {
            scene.motion.physics.write_local_using_item(using);
        }
    }

    /// Reconciles a server start or stop just before the tick simulates it.
    pub(super) fn adopt_server_use(&mut self, scene: &mut Scene<'_>) {
        self.take_server_use(scene);
        if !self.item_use.has_server_using_item() || self.item_use.pending_edge() {
            return;
        }
        let Some(position) = scene.motion.physics.network_position() else {
            return;
        };
        let sample = InteractionSample {
            tick: scene.motion.ticker.next_tick(),
            position,
        };
        let frame = self.frame(scene, sample, Self::use_button(scene).1);
        if self.item_use.resolve_server_using_item(&frame) {
            scene.motion.ticker.mark_started_using_item(frame.tick);
        }
        self.publish_using(scene);
    }

    /// Resolves a press, hold or release from the latest completed tick's pose.
    pub fn use_item(&mut self, scene: &mut Scene<'_>) {
        self.take_server_use(scene);
        let net = scene.net;
        scene
            .motion
            .ticker
            .send_held_release(|packets| net.send_inventory_packets(packets));
        self.synchronize_swings(scene);
        let (admitted, held) = Self::use_button(scene);
        self.item_use.observe_gameplay_focus(!scene.screen_open());
        if admitted {
            self.item_use.observe_unordered_use_input(
                scene.actions.authority_generation,
                scene.actions.frame_sequence,
                scene.actions.phases[Action::Use as usize],
            );
        } else {
            self.item_use.observe_use_button(false);
            self.item_use.cancel_pending_input();
        }
        // A press whose target use is still unsent waits with it, so the retry can use the item.
        let waits = self.blocks.press_pending() && !self.item_use.is_using();
        if self.item_use.has_work(held) && !waits {
            self.admit_use(scene, held);
        }
        self.publish_using(scene);
    }

    fn admit_use(&mut self, scene: &mut Scene<'_>, held: bool) {
        if scene.motion.ticker.has_held_release() {
            return;
        }
        let Some(sample) = self.item_use.frame_sample(&scene.motion.ticker, held, true) else {
            return;
        };
        self.observe_armor(scene);
        let frame = self.frame(scene, sample, held);
        let motion = &mut *scene.motion;
        let duration = swing_duration(
            motion
                .effects
                .mining_tick(sample.tick, motion.ticker.completed_tick())
                .0,
        );
        admit_on_tick(
            &mut self.item_use,
            &mut self.swings,
            &mut motion.ticker,
            &frame,
            scene.world.local_player_runtime_id(),
            duration,
            |packets| scene.net.send_inventory_packets(packets),
        );
        if self.item_use.take_rocket_boost() {
            motion.physics.predict_rocket_boost(frame.tick);
        }
        if let Some(launch) = self.item_use.take_riptide_launch() {
            motion
                .ticker
                .request_riptide(&mut motion.physics, launch.level, launch.rotation);
        }
        let player = &mut scene.items.player;
        if let Some((slot, revision, change)) = self.item_use.take_inventory_change() {
            player
                .inventory
                .ledger_mut()
                .settle_hand_change(frame.hand, slot, revision, &change);
        }
        if let Some(source) = self.item_use.take_ammunition() {
            player.inventory.ledger_mut().settle_ammunition(source);
        }
        if let Some((revision, change)) = self.item_use.take_armor_change() {
            player
                .inventory_commands()
                .settle_armor_equip(revision, &change);
        }
    }

    /// Offers the swap a press on held armor makes, once the ledger can show it.
    fn observe_armor(&mut self, scene: &mut Scene<'_>) {
        let player = &mut scene.items.player;
        // Refreshes the permissions the armor preview reads.
        player.inventory_commands();
        let ledger = player.inventory.ledger();
        let armor = verified_selection(player).and_then(|selection| {
            let slot = ledger.armor_equip_slot(&selection.item)?;
            Some((selection, slot))
        });
        let equip = armor.as_ref().and_then(|(selection, _)| {
            let preview = ledger.armor_equip_preview(selection.slot, &selection.item)?;
            Some(ArmorEquip {
                slot: selection.slot,
                revision: ledger.authoritative_slot_revision(selection.slot)?,
                from: selection.item.clone(),
                armor_slot: preview.armor_slot,
                worn: preview.worn,
            })
        });
        self.item_use.observe_armor_equip(equip, armor.is_some());
    }

    /// The selected item and pose one use resolves against.
    fn frame(&self, scene: &Scene<'_>, sample: InteractionSample, held: bool) -> UseFrame {
        let (player, world) = (&scene.items.player, &*scene.world);
        let physics = &scene.motion.physics;
        let creative = player.facts.player_game_mode() == Some(PlayerGameMode::Creative);
        let air_use = selected_air_use_with_projectile(
            player,
            world,
            self.item_use.selected_projectile(player),
        );
        let inventory_revision = player
            .selected_hotbar_slot()
            .and_then(|slot| player.inventory.ledger().authoritative_slot_revision(slot));
        let selection = hand_interaction_selection(player)
            .and(verified_selection(player))
            .map(|server| {
                self.blocks
                    .inventory
                    .predicted_selection(&server, inventory_revision.unwrap_or(0))
                    .unwrap_or(server)
            });
        let (hand, selection, inventory_revision, air_use, main_miss) =
            self.item_use.air_selection(
                player,
                world,
                selection,
                inventory_revision,
                air_use,
                self.blocks.holds_off_offhand(),
            );
        let selection =
            self.blocks
                .inventory
                .air_use_selection(hand, selection, inventory_revision);
        UseFrame {
            main_miss,
            hand,
            // Rain needs biome weather this client does not track, so only water counts as wet.
            riptide: gameplay::item_use::selection::riptide_use(
                player,
                world,
                physics.in_water(),
                hand,
            ),
            riptide_facing: RiptideFacing {
                rotation: scene.motion.rotation,
                assisted: false,
            },
            tick: sample.tick,
            now_millis: scene.now_millis(),
            position: sample.position,
            held,
            selection,
            air_use,
            ready: match air_use {
                Some(AirUse::Hold { needs, .. }) => {
                    creative || hand_needs_met(player, world, needs, hand)
                }
                Some(AirUse::ServerRepeat {
                    shooter: Some(_), ..
                }) => {
                    creative
                        || hand_needs_met(
                            player,
                            world,
                            assets::item_use::ItemUseRequirement::Arrow,
                            hand,
                        )
                }
                Some(AirUse::GlideRocket) => physics.mode() == sim::MovementMode::Gliding,
                _ => false,
            },
            creative,
            inventory_revision,
            charge_projectile: hand_projectile(player, world, creative, hand),
            press_consumed: self.blocks.press_pending()
                || self.melee.press_pending()
                || self.melee.blocks_use_at(scene.now_millis())
                || self.blocks.press_consumed(),
            target_takes_use: self.target_takes_use(scene),
        }
    }

    /// Whether the aimed block's own use takes a held Use from the item.
    fn target_takes_use(&self, scene: &Scene<'_>) -> bool {
        let view = AimScene::of(scene);
        let Some(Target::Block(hit)) = self.aim.map(|aim| aim.resolve(&view)) else {
            return false;
        };
        let clicked = scene
            .collisions
            .block_facts(scene.world.network_id_mode(), hit.runtime_id);
        let sneaking = scene
            .motion
            .ticker
            .build_action_state()
            .is_some_and(|state| state.sneaking);
        block_takes_use_press(clicked, sneaking)
    }
}
