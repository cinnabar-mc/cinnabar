//! Optional acceptance resources installed by app composition.
use crate::{AcceptanceRun, audio_wire::WireEvidence};
use bevy::prelude::{App, Plugin};
use std::path::PathBuf;

/// Configures the evidence adapters. Runtime composition supplies their explicit ordering.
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
        ))
        .init_resource::<WireEvidence>();
    }
}
