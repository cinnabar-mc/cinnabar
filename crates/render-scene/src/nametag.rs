use bevy::{prelude::Resource, render::extract_resource::ExtractResource};
use render_model::NametagScene;
use std::{ops::Deref, sync::Arc};

/// This frame's published [`NametagScene`]. The render world shares it, so replace it to change it.
#[derive(Resource, ExtractResource, Clone, Debug, Default, PartialEq)]
#[extract_app(bevy::render::RenderApp)]
pub struct NametagSceneResource(Arc<NametagScene>);

impl From<NametagScene> for NametagSceneResource {
    fn from(scene: NametagScene) -> Self {
        Self(Arc::new(scene))
    }
}

impl Deref for NametagSceneResource {
    type Target = NametagScene;

    fn deref(&self) -> &NametagScene {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::render::RenderApp;

    /// The main thread extracts every changed scene while it holds up the render thread.
    #[test]
    fn extraction_shares_the_published_scene() {
        let scene = NametagSceneResource::from(NametagScene {
            records: vec![Default::default(); 1024],
            ..Default::default()
        });
        let (extracted, allocations) = test_alloc::count(|| {
            <NametagSceneResource as ExtractResource<RenderApp>>::extract_resource(&scene)
        });
        assert_eq!(allocations, 0);
        assert_eq!(extracted, scene);
    }
}
