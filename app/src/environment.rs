//! App-owned environment systems and cross-subsystem adapters.

use bevy::prelude::Resource;
use meshing::CameraMedium;
use mod_render::FogSuppression;

mod atmosphere;
mod diagnostics;
mod seasonal_foliage;
mod time_override;

/// The loaded mods' validated weather target and fog request, for the local view only; the
/// server's weather and fog keep receiving updates.
#[derive(Resource, Default)]
pub(crate) struct ModEnvironment {
    pub(crate) weather: Option<[f32; 2]>,
    pub(crate) fog: FogSuppression,
    pub(crate) hidden_visuals: mod_api::presentation::HiddenVisuals,
}

impl session_scope::ProcessScoped for ModEnvironment {}

/// Session-scoped environment contribution from server-offered client parts.
#[derive(Resource, Default)]
pub(crate) struct ClientPartEnvironment {
    pub(crate) time: Option<u32>,
    pub(crate) weather: Option<[f32; 2]>,
    pub(crate) fog: FogSuppression,
    pub(crate) hidden_visuals: mod_api::presentation::HiddenVisuals,
}

impl session_scope::SessionScoped for ClientPartEnvironment {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}
mod weather;

pub(crate) use atmosphere::update_atmosphere_frame;
pub(crate) use diagnostics::log_world_lighting;
pub(crate) use seasonal_foliage::update_seasonal_foliage;
pub(crate) use time_override::{FixedTime, VisualTimeOverride, rendered_clock};
pub(crate) use weather::{
    load_optional_weather_textures, update_lightning, update_precipitation_scene,
};

/// Camera-medium observation published by the app's world adapter.
#[derive(Resource, Default)]
pub(crate) struct CameraMediumState(pub(crate) CameraMedium);
