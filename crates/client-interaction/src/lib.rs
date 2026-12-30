//! Player interaction resources, camera input and inventory selection.
use bevy::prelude::{App, IntoScheduleConfigs, Plugin, Update};
use client_state::{ClientFrameSet, ClientInteractionSet};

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

/// The desktop event cursor already owns hotbar and pick presses on ordered frames.
#[derive(bevy::prelude::SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UnorderedInput;

/// A missing snapshot still allows the legacy raw wheel reader to run.
fn unordered_input(input: bevy::prelude::Res<client_state::SemanticInputSnapshot>) -> bool {
    input
        .snapshot()
        .is_none_or(|snapshot| snapshot.ordered.is_none())
}

impl Plugin for ClientInteractionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<block_use::BlockUseRuntime>()
            .init_resource::<item_use::ItemUseRuntime>()
            .init_resource::<survival_mining::SurvivalMiningRuntime>()
            .init_resource::<melee::MeleeRuntime>()
            .init_resource::<melee::SwingTracker>()
            .configure_sets(Update, UnorderedInput.run_if(unordered_input))
            .add_systems(
                Update,
                hotbar::queue_hotbar_selection
                    .in_set(UnorderedInput)
                    .after(ClientFrameSet::SemanticFinalize)
                    .before(ClientInteractionSet::HotbarSend)
                    .before(ClientFrameSet::ActorPreparation),
            );
    }
}
