mod changes;
mod full;
mod output;
mod scratch;
mod types;

pub use changes::{LightCellChange, solve_light_changes_with_scratch};
pub use full::solve_light_full_with_scratch;
pub use output::LightSolveOutput;
pub use scratch::LightSolverScratch;
pub use types::{
    BlockPos, BoundaryLightSample, BoundaryLightSection, DimensionLightProfile, EmptyLight,
    LightBlockAccess, LightBlockSample, LightBounds, LightProperties, LightReadAccess,
    LightSolveError, LightSolveStats, SolverLimits,
};

#[cfg(test)]
use {
    crate::LightChannel,
    types::{light_channel_index, split_position},
};

#[cfg(test)]
mod golden_tests;

#[cfg(test)]
mod pending_tests;

#[cfg(test)]
mod oracle_tests;

#[cfg(test)]
mod changes_tests;

#[cfg(test)]
mod halo_tests;
