//! Presentation resources shared by actor preparation and publication.
use crate::actor_publication::{
    ActorFramePartialTick, ActorFrameState, CosmeticEmitterPlacements, GroundEffectWearers,
    PreparedActorPublication,
};
use bevy::prelude::{App, Plugin};
use session_scope::SessionScopeExt;

/// Installs retained actor presentation state; the host sets frame ordering explicitly.
pub struct ClientPresentationPlugin;

impl Plugin for ClientPresentationPlugin {
    /// Creates each retained presentation resource once without advancing any simulation.
    fn build(&self, app: &mut App) {
        app.init_session_resource::<ActorFrameState>()
            .init_resource::<ActorFramePartialTick>()
            .init_session_resource::<PreparedActorPublication>()
            .init_resource::<CosmeticEmitterPlacements>()
            .init_resource::<GroundEffectWearers>();
    }
}
