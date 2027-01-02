use super::*;
use crate::{ActorEquipmentSnapshot, item::ActorArmorSnapshot};
use actor_animation::{ActorAnimationStats, ActorRigSnapshot};
use protocol_ids::{ActorDataKey, Attribute};

impl ActorStore {
    /// The newest sequence the store applied; it rejects anything at or below it.
    pub(crate) const fn latest_sequence(&self) -> u64 {
        self.latest_sequence
    }

    /// The vehicle `rider_unique_id` rides as the client shows it: its link, unless it is the
    /// local player and got off on the client before the server's links for it changed.
    /// Seats, views, animation, picking, collision and movement all read this.
    pub(crate) fn ridden_unique_id(&self, rider_unique_id: i64) -> Option<i64> {
        self.linked_unique_id(rider_unique_id)
            .filter(|_| self.riding.local_vehicle.left_rider != Some(rider_unique_id))
    }

    /// Whether `rider_unique_id` is a direct passenger of `vehicle_unique_id` as the client shows
    /// it. A rider of that passenger does not count.
    pub(crate) fn rides(&self, rider_unique_id: i64, vehicle_unique_id: i64) -> bool {
        self.ridden_unique_id(rider_unique_id) == Some(vehicle_unique_id)
    }

    /// Every direct passenger of `vehicle_unique_id`.
    pub(crate) fn riders_of(
        &self,
        vehicle_unique_id: i64,
    ) -> impl Iterator<Item = i64> + Clone + '_ {
        self.riding
            .vehicle_riders
            .get(&vehicle_unique_id)
            .into_iter()
            .flatten()
            .copied()
            .filter(move |rider| self.rides(*rider, vehicle_unique_id))
    }

    /// The server's link for `rider_unique_id`, which mount changes are published from.
    pub(crate) fn linked_unique_id(&self, rider_unique_id: i64) -> Option<i64> {
        self.riding.rider_to_ridden.get(&rider_unique_id).copied()
    }

    pub(crate) fn player_profile(&self, runtime_id: u64) -> Option<&PlayerProfile> {
        let actor = self.actors.get(&runtime_id)?;
        let ActorKind::Player { uuid, .. } = &actor.kind else {
            return None;
        };
        let profile = if self.animation.has_skin_preparation() {
            self.roster.ready_appearances.profiles.get(uuid)
        } else {
            self.roster
                .players
                .get(uuid)
                .or_else(|| self.roster.unlisted_players.get(uuid))
        };
        profile.filter(|profile| profile.unique_id == actor.unique_id)
    }

    /// Reads the current roster identity independently of skin preparation or display names.
    pub(crate) fn player_roster_identity(&self, runtime_id: u64) -> Option<(&str, &[u8; 16])> {
        let actor = self.actors.get(&runtime_id)?;
        let ActorKind::Player { uuid, .. } = &actor.kind else {
            return None;
        };
        self.roster
            .players
            .get(uuid)
            .filter(|profile| profile.unique_id == actor.unique_id)
            .map(|profile| (&*profile.xuid, uuid))
    }

    pub(crate) fn actor_display_name(&self, unique_id: i64) -> Option<std::sync::Arc<str>> {
        let runtime_id = self.unique_to_runtime.get(&unique_id)?;
        let actor = self.actors.get(runtime_id)?;
        let name = match &actor.kind {
            ActorKind::Player { username, .. } => std::sync::Arc::clone(username),
            ActorKind::Entity { .. } => {
                let ActorMetadataValue::String(name) =
                    actor.metadata.get(&ActorDataKey::Name.wire_value())?
                else {
                    return None;
                };
                std::sync::Arc::clone(name)
            }
        };
        (!name.is_empty()).then_some(name)
    }

    /// Rendered name tags use synced actor data, including overrides on players.
    /// An empty tag hides it; a missing player tag uses its spawn name after appearance readiness.
    pub(crate) fn actor_name_tag(&self, unique_id: i64) -> Option<std::sync::Arc<str>> {
        let actor = self.snapshot_by_unique(unique_id)?;
        if !self.appearance_ready(actor) {
            return None;
        }
        let name = match actor.metadata.get(&ActorDataKey::Name.wire_value()) {
            Some(ActorMetadataValue::String(name)) => std::sync::Arc::clone(name),
            _ => match &actor.kind {
                ActorKind::Player { username, .. } => std::sync::Arc::clone(username),
                ActorKind::Entity { .. } => return None,
            },
        };
        (!name.is_empty()).then_some(name)
    }

    /// The name a container screen shows for an actor-backed container: the synced filtered
    /// name when it is non-empty, otherwise the synced name tag. `None` when neither is set,
    /// so the caller supplies its own default title.
    pub(crate) fn actor_container_name(&self, unique_id: i64) -> Option<std::sync::Arc<str>> {
        let actor = self.snapshot_by_unique(unique_id)?;
        [ActorDataKey::FilteredName, ActorDataKey::Name]
            .into_iter()
            .find_map(|key| match actor.metadata.get(&key.wire_value()) {
                Some(ActorMetadataValue::String(name)) if !name.is_empty() => {
                    Some(std::sync::Arc::clone(name))
                }
                _ => None,
            })
    }

    /// Every username on the retained authoritative player list, sorted for
    /// deterministic presentation (the `@a` selector's known answer).
    pub(crate) fn player_list_usernames(&self) -> Vec<std::sync::Arc<str>> {
        let mut names = self
            .roster
            .players
            .values()
            .map(|profile| std::sync::Arc::clone(&profile.username))
            .filter(|name| !name.is_empty())
            .collect::<Vec<_>>();
        names.sort_unstable();
        names
    }

    /// Named player-list entries as `(username, xuid, uuid)`, sorted by username; the XUID may be empty.
    pub(crate) fn player_list_roster(
        &self,
    ) -> Vec<(std::sync::Arc<str>, std::sync::Arc<str>, [u8; 16])> {
        let mut roster = self
            .roster
            .players
            .iter()
            .filter(|(_, profile)| !profile.username.is_empty())
            .map(|(uuid, profile)| {
                (
                    std::sync::Arc::clone(&profile.username),
                    std::sync::Arc::clone(&profile.xuid),
                    *uuid,
                )
            })
            .collect::<Vec<_>>();
        roster.sort_unstable();
        roster
    }

    /// The entity ID the player list sent for `uuid`, even if its actor spawned with another.
    pub(crate) fn listed_unique_id(&self, uuid: &[u8; 16]) -> Option<i64> {
        self.roster
            .players
            .get(uuid)
            .map(|profile| profile.listed_unique_id)
    }

    /// Borrows the retained skin of a listed UUID, whether or not its actor has spawned.
    pub(crate) fn player_list_skin(&self, uuid: &[u8; 16]) -> Option<&PlayerSkin> {
        self.roster.players.get(uuid).map(|profile| &profile.skin)
    }

    /// A listed player's Tab-list head; absent when their skin cannot be drawn.
    pub(crate) fn player_list_portrait(
        &self,
        uuid: &[u8; 16],
    ) -> Option<&render_model::actor::skin_portrait::PendingPortrait> {
        self.roster.portraits.get(uuid)
    }

    /// Counts named entries in the authoritative roster.
    pub(crate) fn player_list_count(&self) -> usize {
        self.roster
            .players
            .values()
            .filter(|profile| !profile.username.is_empty())
            .count()
    }

    /// Non-spectator players present in the world, whether or not their appearance is drawable.
    pub(crate) fn present_players(
        &self,
        excluded_runtime_id: Option<u64>,
    ) -> impl Iterator<Item = &ActorSnapshot> {
        self.actors.values().filter(move |actor| {
            Some(actor.runtime_id) != excluded_runtime_id
                && matches!(actor.kind, ActorKind::Player { .. })
                && self.camera_aim_assist_eligible(actor) == Some(true)
        })
    }

    pub(crate) fn render_players(
        &self,
        excluded_runtime_id: Option<u64>,
    ) -> Vec<(&ActorSnapshot, Option<&PlayerProfile>)> {
        let mut players = self
            .actors
            .values()
            .filter(|actor| Some(actor.runtime_id) != excluded_runtime_id)
            .filter_map(|actor| {
                let ActorKind::Player { .. } = &actor.kind else {
                    return None;
                };
                if !self.appearance_ready(actor) {
                    return None;
                }
                let profile = self.player_profile(actor.runtime_id);
                Some((actor, profile))
            })
            .collect::<Vec<_>>();
        players.sort_unstable_by_key(|(actor, _)| actor.runtime_id);
        players
    }
    pub(crate) fn snapshot_by_unique(&self, unique_id: i64) -> Option<&ActorSnapshot> {
        self.actors.get(self.unique_to_runtime.get(&unique_id)?)
    }

    /// Resolves an actor's authoritative health attribute by unique id, for
    /// the mount-health HUD row. Non-finite or inverted values fail closed.
    pub(crate) fn health_by_unique(&self, unique_id: i64) -> Option<(f32, f32)> {
        let runtime_id = self.unique_to_runtime.get(&unique_id)?;
        let health = self
            .actors
            .get(runtime_id)?
            .attributes
            .get(Attribute::Health.wire_name())?;
        let (current, maximum) = (health.current, health.max);
        if !current.is_finite() || !maximum.is_finite() || maximum <= 0.0 || current < 0.0 {
            return None;
        }
        Some((current.min(maximum), maximum))
    }

    /// Position and view angles `(position, yaw, pitch)` of the actor with this unique id.
    pub(crate) fn pose_by_unique(&self, unique_id: i64) -> Option<([f32; 3], f32, f32)> {
        let actor = self.actors.get(self.unique_to_runtime.get(&unique_id)?)?;
        Some((actor.position, actor.yaw, actor.pitch))
    }

    /// Whether the actor with this unique id carries a named attribute, for
    /// capability gates like the mount jump-strength check.
    pub(crate) fn actor_has_attribute_by_unique(&self, unique_id: i64, name: &str) -> bool {
        self.unique_to_runtime
            .get(&unique_id)
            .and_then(|runtime_id| self.actors.get(runtime_id))
            .is_some_and(|actor| actor.attributes.contains_key(name))
    }

    /// Resolves one wire item stack against the retained item registry and
    /// compiled visual routes without mutating any actor state.
    pub(crate) fn canonical_item_stack(
        &self,
        stack: &protocol::NetworkItemStack,
    ) -> Option<crate::item::CanonicalItemStack> {
        self.items.canonicalize(stack)
    }

    /// Resolves a named block-entity stack through the current compiled item routes.
    pub(crate) fn named_item_visual(
        &self,
        identifier: &str,
        metadata: u32,
    ) -> assets::ItemVisualRoute {
        self.items.resolve_visual(identifier, metadata, 0)
    }

    /// Reads the current numeric registry's intrinsic shine disposition.
    pub(crate) fn item_glint(&self, network_id: i32) -> assets::item::glint::ItemGlint {
        self.items.item_glint(network_id)
    }
    pub(crate) fn item_identifier(&self, network_id: i32) -> Option<std::sync::Arc<str>> {
        self.items.identifier_for_network_id(network_id)
    }

    /// The block target declared by the current item registry entry.
    pub(crate) fn item_block_placer(&self, network_id: i32) -> Option<&str> {
        self.items.item_block_placer(network_id)
    }

    /// Reads whether this numeric item registry entry supplies its own interact text.
    pub(crate) fn item_interact_text(&self, network_id: i32) -> Option<bool> {
        self.items.interact_text(network_id)
    }

    pub(crate) fn stack_identifier(
        &self,
        stack: &protocol::NetworkItemStack,
    ) -> Option<std::sync::Arc<str>> {
        self.items.stack_identifier(stack)
    }

    pub(crate) fn item_network_id(&self, identifier: &str) -> Option<i32> {
        self.items.network_id_for_identifier(identifier)
    }

    /// Reads protection resolved for this numeric item registry entry.
    pub(crate) fn item_armour(&self, network_id: i32) -> assets::item::armour::ItemArmour {
        self.items.item_armour(network_id)
    }

    /// Reads durability resolved for this numeric item registry entry.
    pub(crate) fn item_durability(
        &self,
        network_id: i32,
    ) -> assets::item::durability::ItemDurability {
        self.items.item_durability(network_id)
    }

    pub(crate) fn seed_item_registry(&mut self, registry: protocol::ItemRegistryEvent) -> bool {
        self.items.apply_registry(registry)
    }

    /// Retains the identity of the facts used to resolve item presentation.
    pub(crate) fn item_presentation_generation(&self) -> &std::sync::Arc<()> {
        self.items.presentation_generation()
    }

    pub(crate) fn get(&self, runtime_id: u64) -> Option<&ActorSnapshot> {
        self.actors.get(&runtime_id)
    }
    /// Returns numerical use admission shared by gameplay, presentation and audio.
    pub(crate) fn item_use_profile(&self, network_id: i32) -> crate::EffectiveItemUse {
        self.items.item_use_profile(network_id)
    }
    pub(crate) fn use_cooldown_category(&self, name: &str) -> Option<crate::UseCooldownCategory> {
        self.items.use_cooldown_category(name)
    }
    /// Retrieves the item's effective attack facts without guessing from its name.
    pub(crate) fn item_attack_timing(
        &self,
        identifier: &str,
    ) -> Option<&protocol::ItemAttackTiming> {
        self.items.attack_timing(identifier)
    }
    pub(crate) fn len(&self) -> usize {
        self.actors.len()
    }
    pub(crate) fn actors(&self) -> impl Iterator<Item = &ActorSnapshot> {
        self.actors.values()
    }
    /// Whether a remote pose batch is ready for presentation.
    pub(crate) fn has_ready_actor_visuals(&self) -> bool {
        self.animation.has_ready_visuals()
    }
    pub(crate) fn actor_rig(&self, runtime_id: u64) -> Option<ActorRigSnapshot<'_>> {
        self.appearance_ready(self.actors.get(&runtime_id)?)
            .then(|| self.animation.get(runtime_id))
            .flatten()
    }
    /// Identifies the actor's snapshot and its rig.
    pub(crate) fn presentation_revision(
        &self,
        runtime_id: u64,
    ) -> Option<super::ActorPresentationRevision> {
        Some(super::ActorPresentationRevision {
            runtime_id,
            actor: self.actors.revision(runtime_id)?,
            rig: self.animation.presentation_revision(runtime_id),
            appearance_ready: self.appearance_ready(self.actors.get(&runtime_id)?),
        })
    }
    /// Advances whenever any actor is inserted, removed, cleared, or mutated in this store.
    pub(crate) fn store_revision(&self) -> u64 {
        self.actors.store_revision()
    }
    /// Advances whenever the camera rotation or position that frame samples read changes.
    pub(crate) fn view_revision(&self) -> u64 {
        self.view.view_revision.0
    }
    /// Whether the rig's sampled visibility may differ between frames with equal revisions.
    pub(crate) fn visibility_reads_frame(&self, runtime_id: u64) -> bool {
        self.actors
            .get(&runtime_id)
            .is_none_or(|actor| self.animation.visibility_reads_frame(actor))
    }
    pub(crate) fn render_frame(&self, partial_tick: f32) -> actor_animation::ActorRenderFrame<'_> {
        actor_animation::ActorRenderFrame::new(
            &self.animation,
            &self.actors,
            self.view.camera_rotation,
            self.view.camera_position,
            partial_tick,
        )
    }
    /// Borrows the live UI component for owner-dependent attachment evaluation.
    pub(crate) fn actor_ui_rig(
        &self,
        runtime_id: u64,
    ) -> Option<actor_animation::ActorRigSnapshot<'_>> {
        self.animation.ui_rig(runtime_id)
    }

    /// Full-body controller layers paired with the actor's UI pose.
    pub(crate) fn actor_ui_layers(
        &self,
        runtime_id: u64,
    ) -> Option<actor_animation::ActorRenderLayers<'_>> {
        self.animation.ui_layers(runtime_id)
    }
    pub(crate) fn actor_paper_doll_layers(
        &self,
        runtime_id: u64,
    ) -> Option<actor_animation::ActorRenderLayers<'_>> {
        self.animation.paper_doll_layers(runtime_id)
    }
    /// The actor posed for a menu portrait, independently of its world pose.
    pub(crate) fn actor_portrait_pose(
        &self,
        runtime_id: u64,
    ) -> Option<actor_animation::ActorPortraitPose> {
        self.animation.portrait_pose(self.actors.get(&runtime_id)?)
    }
    /// Full-body pose for the local HUD while first-person hands have a separate pose.
    pub(crate) fn actor_ui_pose(
        &self,
        runtime_id: u64,
    ) -> Option<&[actor_animation::BoneTransform]> {
        self.animation.ui_pose(runtime_id)
    }
    /// Whether `bone` is `ancestor` or one of its descendants in the actor's rig.
    pub(crate) fn actor_bone_descends_from(
        &self,
        runtime_id: u64,
        bone: usize,
        ancestor: usize,
    ) -> bool {
        self.animation
            .bone_descends_from(runtime_id, bone, ancestor)
    }
    pub(crate) fn actor_retargeted_pose(
        &self,
        runtime_id: u64,
        alpha: f32,
        targets: &[Option<actor_animation::BoneTransform>],
    ) -> Option<Vec<actor_animation::BoneTransform>> {
        self.animation.retargeted_pose(runtime_id, alpha, targets)
    }
    /// Borrows the retargeted pose while retaining tick transforms in the caller's cache.
    pub(crate) fn actor_retargeted_pose_cached<'c>(
        &self,
        runtime_id: u64,
        alpha: f32,
        targets: &[Option<actor_animation::BoneTransform>],
        cache: &'c mut actor_animation::JavaRetargetCache,
    ) -> Option<&'c [actor_animation::BoneTransform]> {
        self.animation
            .retargeted_pose_cached(runtime_id, alpha, targets, cache)
    }
    pub(crate) fn actor_retargeted_layers(
        &self,
        runtime_id: u64,
        alpha: f32,
        targets: impl FnMut(
            &render_model::BipedBones,
            &[actor_animation::BoneTransform],
            &mut Vec<Option<actor_animation::BoneTransform>>,
        ) -> Option<()>,
        cache: &mut actor_animation::JavaRetargetCache,
    ) -> Option<Vec<actor_animation::SkinRenderLayer>> {
        self.animation
            .retargeted_layers(runtime_id, alpha, targets, cache)
    }
    pub(crate) fn actor_rigs(&self) -> impl Iterator<Item = ActorRigSnapshot<'_>> {
        self.animation.snapshots().filter(|rig| {
            self.actors
                .get(&rig.actor.runtime_id)
                .is_some_and(|actor| self.appearance_ready(actor))
        })
    }
    /// Identifies the evaluated controller set, including inter-tick rig changes.
    pub(crate) fn particle_controller_revision(&self) -> u64 {
        self.animation.particle_controller_revision()
    }
    pub(crate) fn actor_particle_controllers(
        &self,
    ) -> impl Iterator<Item = actor_animation::ActorParticleController<'_>> {
        self.animation.particle_controllers()
    }
    pub(crate) fn take_clip_effects(&mut self) -> Vec<actor_animation::ActorClipEffects> {
        self.animation.take_clip_effects()
    }
    pub(crate) const fn animation_stats(&self) -> ActorAnimationStats {
        self.animation.stats()
    }
    pub(crate) fn equipment(&self, runtime_id: u64) -> Option<&ActorEquipmentSnapshot> {
        self.items.get(self.lifetime(runtime_id)?)
    }
    pub(crate) fn equipment_in_hand(
        &self,
        runtime_id: u64,
        hand: protocol::ActorHandedness,
    ) -> Option<&ActorEquipmentSnapshot> {
        self.items.get_in_hand(self.lifetime(runtime_id)?, hand)
    }
    pub(crate) fn armor(&self, runtime_id: u64) -> Option<&ActorArmorSnapshot> {
        self.items.armor(runtime_id)
    }
    pub(crate) fn pending_item_resolution_count(&self) -> usize {
        self.items.pending_count()
    }
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.actors.is_empty()
    }
    #[cfg(test)]
    pub(crate) fn player_count(&self) -> usize {
        self.roster.players.len()
    }
}
