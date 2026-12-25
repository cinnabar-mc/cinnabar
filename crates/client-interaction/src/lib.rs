//! Player interaction resources, camera input and inventory selection.
use bevy::prelude::{App, IntoScheduleConfigs, Plugin, Update};
use client_state::{ClientFrameSet, ClientInteractionSet};
use session_scope::SessionScopeExt;

mod audio_observations;
pub mod block_use;
pub mod camera;
pub mod hotbar;
pub mod item_use;
pub mod melee;
pub mod movement;
mod presentation_observations;
pub mod survival_mining;

/// Installs interaction authority and the input systems that use the shared frame contract.
#[derive(Default)]
pub struct ClientInteractionPlugin;

impl Plugin for ClientInteractionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<block_use::BlockUseRuntime>()
            .init_resource::<item_use::ItemUseRuntime>()
            .init_resource::<survival_mining::SurvivalMiningRuntime>()
            .init_resource::<melee::MeleeRuntime>()
            .init_resource::<melee::SwingTracker>()
            .init_session_resource::<hotbar::WheelAccumulator>()
            .add_systems(
                Update,
                hotbar::queue_hotbar_selection
                    .after(ClientFrameSet::SemanticFinalize)
                    .before(ClientInteractionSet::HotbarSend)
                    .before(ClientFrameSet::ActorPreparation),
            );
    }
}
