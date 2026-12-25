//! Optional acceptance resources installed by app composition.
use crate::AcceptanceRun;
use bevy::prelude::{App, Plugin};
use std::path::PathBuf;

/// Configures a timed run. Runtime composition supplies its explicit ordering.
pub struct AcceptancePlugin {
    pub seconds: Option<u64>,
    pub metrics_out: Option<PathBuf>,
    pub require_transparent_presentation: bool,
}

impl Plugin for AcceptancePlugin {
    /// Installs acceptance state without acquiring network or gameplay ownership.
    fn build(&self, app: &mut App) {
        app.insert_resource(AcceptanceRun::new(
            self.seconds,
            self.metrics_out.clone(),
            self.require_transparent_presentation,
        ));
    }
}
