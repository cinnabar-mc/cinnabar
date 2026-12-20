use bevy::{prelude::Resource, render::extract_resource::ExtractResource};
use render_model::NametagScene;
use std::sync::Arc;

/// Main-world holder of this frame's [`NametagScene`], cloned into the render world.
#[derive(Resource, ExtractResource, Clone, Debug, Default, PartialEq)]
#[extract_app(bevy::render::RenderApp)]
pub struct NametagSceneResource(pub Arc<NametagScene>);

impl std::ops::Deref for NametagSceneResource {
    type Target = NametagScene;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for NametagSceneResource {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}
