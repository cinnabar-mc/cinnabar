//! Optional timed runs and evidence over committed runtime observations.
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use bevy::prelude::Resource;
use chunk_pipeline::ViewCohortStatus;
use world::SubChunkKey;

use self::{mutation::MutationTracker, world_ready::WorldReadySettler};

mod exit;

pub mod mutation;
pub mod world_observation;
pub mod world_ready;

mod run;
pub use exit::AcceptanceExitDecision;

pub const TRANSPARENT_PRESENTATION_EXIT_GRACE: Duration = Duration::from_secs(2);

#[derive(Resource)]
pub struct AcceptanceRun {
    pub duration: Option<Duration>,
    pub deadline: Option<Instant>,
    pub metrics_out: Option<PathBuf>,
    pub mutation_surface_anchor: Option<[i32; 2]>,
    pub mutation: Option<MutationTracker>,
    pub mutation_cohort: Option<ViewCohortStatus>,
    pub world_ready_settler: WorldReadySettler,
    pub world_ready: bool,
    pub require_transparent_presentation: bool,
    pub shutdown_requested: bool,
    pub finished: bool,
}

pub mod audio_wire;
pub mod committed_control;

mod plugin;
pub use plugin::AcceptancePlugin;

pub mod finish;
