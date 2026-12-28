//! Publishes prepared environment resources within the accepted pack transaction.

use bevy::{
    ecs::system::SystemParam,
    prelude::{Local, Res, ResMut},
};
use client_presentation::camera::overlay_publish::ScreenOverlayBase;
use render_scene::{
    AtmosphereTextureAssets, ParticleSimulation, ScreenOverlayScene, WeatherTextureAssets,
};

use super::{EnvironmentBase, PreparedEnvironment};

#[derive(SystemParam)]
pub struct EnvironmentPublication<'w, 's> {
    base: Option<Res<'w, EnvironmentBase>>,
    overlay_base: Option<Res<'w, ScreenOverlayBase>>,
    atmosphere: Option<ResMut<'w, AtmosphereTextureAssets>>,
    weather: Option<ResMut<'w, WeatherTextureAssets>>,
    screen_overlays: Option<ResMut<'w, ScreenOverlayScene>>,
    particles: Option<ResMut<'w, ParticleSimulation>>,
    /// Keep the startup library and atlas ready to restore without parsing assets on the frame.
    startup_particles: Local<'s, Option<Box<particles::ParticleSystem>>>,
}

impl EnvironmentPublication<'_, '_> {
    /// Copies startup resources for the worker, never the currently overridden scene.
    pub fn base(&self) -> Option<EnvironmentBase> {
        let mut base = self.base.as_deref()?.clone();
        base.screen_overlays = self.overlay_base.as_deref().and_then(|base| base.0.clone());
        Some(base)
    }

    /// Removes the retired world's definitions even when the menu reload is deferred.
    pub fn restore_base(&mut self) {
        if let Some(current) = self.particles.as_mut() {
            if let Some(startup) = self.startup_particles.take() {
                client_runtime::session::release_off_frame(std::mem::replace(
                    &mut current.0,
                    *startup,
                ));
            } else {
                current.clear();
            }
        }
        if let Some(base) = self.base() {
            self.publish(PreparedEnvironment {
                atmosphere: Some(super::PreparedAtmosphere {
                    atmosphere: base.atmosphere,
                    weather: base.weather,
                    screen_overlays: base.screen_overlays,
                }),
                particles: None,
                dependencies: Default::default(),
            });
        }
    }

    /// Applies only resources rebuilt by the accepted revision and session generation.
    pub fn publish(&mut self, prepared: PreparedEnvironment) {
        if let Some(next) = prepared.atmosphere {
            if let Some(current) = self.atmosphere.as_mut()
                && current.identity() != next.atmosphere.identity()
            {
                **current = next.atmosphere;
            }
            if let Some(current) = self.weather.as_mut()
                && current.identity() != next.weather.identity()
            {
                **current = next.weather;
            }
            if let Some(scene) = self.screen_overlays.as_mut()
                && scene.textures != next.screen_overlays
            {
                scene.set_textures(next.screen_overlays);
            }
        }
        if let (Some(current), Some(next)) = (self.particles.as_mut(), prepared.particles) {
            let mut previous = std::mem::replace(&mut current.0, next);
            if self.startup_particles.is_none() {
                previous.clear();
                *self.startup_particles = Some(Box::new(previous));
            } else {
                client_runtime::session::release_off_frame(previous);
            }
        }
    }
}
