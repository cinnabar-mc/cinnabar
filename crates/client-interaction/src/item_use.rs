//! Bevy item-use authority and presentation observations.
use assets::item_use::ItemUseAnimation::{Bow, Crossbow};
use bevy::prelude::Resource;
use chunk_pipeline::WorldStream;
use client_ui::ui_runtime::UiRuntime;
use client_world::LocalItemUse;
use gameplay::item_use::{
    AirUse,
    selection::{self, selected_air_use_with_projectile},
};
use inventory::{crossbow_animation_frame, held_animation_frame};

/// Bevy resource adapter for the gameplay item_use owner.
#[derive(Resource, Debug, Default, Clone)]
pub struct ItemUseRuntime(gameplay::item_use::ItemUseRuntime);
impl std::ops::Deref for ItemUseRuntime {
    type Target = gameplay::item_use::ItemUseRuntime;
    /// Borrows the gameplay owner at the existing ordered system boundary.
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for ItemUseRuntime {
    /// Mutates the gameplay owner without duplicating its state.
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl ItemUseRuntime {
    /// Lends one attempt's input only to its admission call; maintenance keeps accepted state.
    pub fn with_pending_input<R>(
        &mut self,
        input: &mut gameplay::item_use::PendingUseInput,
        run: impl FnOnce(&mut Self) -> R,
    ) -> R {
        self.swap_pending_input(input);
        let result = run(self);
        self.swap_pending_input(input);
        result
    }

    /// Exposes accepted-use state to the existing presentation adapters.
    pub fn is_using(&self) -> bool {
        self.0.is_using()
    }

    /// Native attachables read remaining ticks, not the actor animation's elapsed seconds.
    pub fn render_input(
        &self,
        player_runtime: &client_state::PlayerRuntime,
        stream: &WorldStream,
        ui: &UiRuntime,
        tick: u64,
        frame_alpha: f32,
    ) -> actor_animation::AttachableAnimationInput<'static> {
        let max_use_ticks = self.active_timing().map_or_else(
            // A crossbow's maximum use duration remains its charge duration
            // when loaded; Instant describes the next action, not that query.
            || match player_runtime.selected_stack().and_then(|stack| {
                selection::air_use_for_stack(stack, stream.authority(), Some(None))
            }) {
                Some(AirUse::Hold { max_ticks, .. }) => max_ticks,
                _ => 0,
            },
            |(_, max_ticks)| max_ticks,
        );
        let use_elapsed_ticks = self.active_timing().map(|(started_tick, max_ticks)| {
            tick.saturating_sub(started_tick).min(u64::from(max_ticks)) as u32
        });
        let projectile = player_runtime
            .selected_hotbar_slot()
            .and_then(|slot| self.slot_projectile(player_runtime, ui, slot))
            .unwrap_or_else(|| {
                player_runtime
                    .selected_stack()
                    .filter(|stack| protocol::item_charged_projectile(&stack.extra_data).is_some())
                    .and_then(|stack| stream.authority().canonical_item_stack(stack))
                    .map(|item| item.charged_projectile_role)
            });
        let charged = projectile.is_some();
        let use_facts = player_runtime
            .selected_stack()
            .map(|stack| stream.authority().item_use_profile(stack.network_id))
            .unwrap_or_default();
        let world = stream.authority();
        let offhand = ui.local_offhand_stack(player_runtime);
        let offhand_facts = offhand.map(|stack| world.item_use_profile(stack.network_id));
        let firework = offhand_facts.is_some_and(|facts| {
            facts.projectile == assets::item_use::ItemProjectileRole::Firework
        });
        let offhand_frame = offhand.zip(offhand_facts).and_then(|(stack, facts)| {
            if !player_runtime.inventory.ledger().offhand_parity() {
                return None;
            }
            let animation = facts.animation;
            if !matches!(animation, Bow | Crossbow) {
                return None;
            }
            let projectile = self
                .offhand_projectile(player_runtime, stack)
                .unwrap_or_else(|| {
                    protocol::item_charged_projectile(&stack.extra_data)?;
                    Some(world.canonical_item_stack(stack)?.charged_projectile_role)
                });
            let elapsed = use_elapsed_ticks.filter(|_| self.using_offhand());
            let frame = held_animation_frame(animation, elapsed, max_use_ticks, projectile, false);
            Some((frame, projectile.is_some()))
        });
        let animation_frame = held_animation_frame(
            use_facts.animation,
            use_elapsed_ticks.filter(|_| !self.using_offhand()),
            max_use_ticks,
            projectile,
            firework,
        );
        actor_animation::AttachableAnimationInput {
            first_person: true,
            is_local_player: true,
            off_hand: self.using_offhand(),
            frame_alpha,
            use_elapsed_ticks,
            max_use_ticks,
            hand_charged: charged,
            animation_frame,
            offhand_frame,
            ..Default::default()
        }
    }

    /// The same native frame used by the attachable, for a player-inventory cell.
    pub fn inventory_animation_frame(
        &self,
        player_runtime: &client_state::PlayerRuntime,
        stream: &WorldStream,
        ui: &UiRuntime,
        slot: u8,
        tick: u64,
    ) -> Option<u32> {
        let stack = ui.inventory_ledger(player_runtime).displayed_stack(slot)?;
        if stream
            .authority()
            .item_use_profile(stack.network_id)
            .animation
            != assets::item_use::ItemUseAnimation::Crossbow
        {
            return None;
        }
        let canonical = stream.authority().canonical_item_stack(stack)?;
        if player_runtime.selected_hotbar_slot() == Some(slot) {
            return Some(
                self.render_input(player_runtime, stream, ui, tick, 0.0)
                    .animation_frame,
            );
        }
        let projectile = self
            .slot_projectile(player_runtime, ui, slot)
            .unwrap_or_else(|| {
                canonical
                    .charged_projectile
                    .as_ref()
                    .map(|_| canonical.charged_projectile_role)
            });
        Some(crossbow_animation_frame(None, 0, projectile, false))
    }

    /// The local rig's use flag: set while a use runs, cleared while a held-use item or a
    /// brush idles.
    pub fn local_item_use(
        &self,
        player_runtime: &client_state::PlayerRuntime,
        stream: &WorldStream,
    ) -> LocalItemUse {
        if self.is_using() {
            return LocalItemUse::Using;
        }
        match selected_air_use_with_projectile(
            player_runtime,
            stream.authority(),
            self.selected_projectile(player_runtime),
        ) {
            Some(AirUse::Hold { .. } | AirUse::Instant { .. }) => LocalItemUse::Idle,
            // A brush's use starts and ends locally, so its idle state is predicted too.
            _ if selection::selected_brush(player_runtime, stream.authority()) => {
                LocalItemUse::Idle
            }
            Some(
                AirUse::Swing
                | AirUse::Throw { .. }
                | AirUse::GlideRocket
                | AirUse::ServerRepeat { .. },
            )
            | None => LocalItemUse::Unpredicted,
        }
    }
    /// Resolves a charge prediction against an authoritative inventory slot.
    fn slot_projectile(
        &self,
        player_runtime: &client_state::PlayerRuntime,
        ui: &UiRuntime,
        slot: u8,
    ) -> Option<Option<assets::item_use::ItemProjectileRole>> {
        self.predicted_projectile(
            slot,
            ui.inventory_ledger(player_runtime)
                .authoritative_slot_revision(slot)?,
            ui.inventory_ledger(player_runtime).displayed_stack(slot)?,
        )
    }
}

#[cfg(test)]
mod crossbow_presentation_tests;

#[cfg(test)]
mod riptide_selection_tests;
