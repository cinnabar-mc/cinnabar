//! Inputs shared by the visual particle drive and its audio-only path.

use super::*;

/// Local cues and camera authority that place local break, brush and eating particles.
pub(super) type ParticleCues<'w, 's> = (
    MessageReader<'w, 's, client_audio::audio::LocalBlockCue>,
    MessageReader<'w, 's, client_audio::audio::predicted::LocalEatingCue>,
    MessageReader<'w, 's, LocalBrushDust>,
    Option<Res<'w, client_presentation::camera::CameraSettingsAuthority>>,
    Option<Res<'w, client_presentation::camera::ServerCameraView>>,
);

/// Frame inputs and scratch buffers for particle simulation.
pub(super) type ParticleFrameContext<'w, 's> = (
    Option<Res<'w, client_state::RuntimeSettings>>,
    Res<'w, session_world::visibility::CaveVisibilityCache>,
    Option<Res<'w, render_scene::RuntimeStageProfiler>>,
    Option<Res<'w, client_presentation::actor_publication::CosmeticEmitterPlacements>>,
    Local<'s, CosmeticEmitters>,
    Option<Res<'w, client_interaction::movement::LocalPhysicsController>>,
    Local<'s, crate::particles::ground_effects::GroundEffects>,
    Option<Res<'w, client_presentation::actor_publication::GroundEffectWearers>>,
    Option<Res<'w, client_interaction::movement::MovementTicker>>,
    Local<'s, sim::ParticleCollisionScratch>,
    Option<Res<'w, render_scene::ActorRenderFrame>>,
    Option<Res<'w, render_scene::HandRigScene>>,
);
