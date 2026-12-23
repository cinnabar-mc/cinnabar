//! Actor artwork, geometry and equipment, prepared once for whichever world draws actors.

use anyhow::{Context, Result};
use assets::{
    RuntimeActorCatalog, RuntimeAssets, RuntimeBlockEntityAssets, RuntimeEntityAssets,
    RuntimeEquipmentCatalog, RuntimeIconCatalog, RuntimeParticleAssets,
};
use client_presentation::{
    actor_publication::{HandRigBuilder, WorldActorFlames},
    presentation::equipment::EquipmentRuntime,
};
use render_model::ActorArtworkPages;
use render_scene::ActorRenderScene;
use std::sync::Arc;

/// The carriers actors draw from.
pub(in crate::app) struct ActorArtSources<'a> {
    pub actors: &'a RuntimeActorCatalog,
    pub entities: &'a Arc<RuntimeEntityAssets>,
    pub equipment: Option<Arc<RuntimeEquipmentCatalog>>,
    pub icons: Arc<RuntimeIconCatalog>,
    pub terrain: Arc<RuntimeAssets>,
    pub block_entities: Option<Arc<RuntimeBlockEntityAssets>>,
    pub particles: Option<&'a RuntimeParticleAssets>,
}

/// Artwork pages with the geometry and runtimes that select from them.
pub(in crate::app) struct ActorArt {
    pub artwork: ActorArtworkPages,
    pub viewmodel: Option<render_model::ViewmodelGeometry>,
    pub equipment: EquipmentRuntime,
    pub flames: WorldActorFlames,
    pub scene: ActorRenderScene,
    pub hands: HandRigBuilder,
}

impl ActorArt {
    pub fn prepare(sources: ActorArtSources<'_>) -> Result<Self> {
        let entities = sources.entities;
        let artwork = crate::asset_bindings::actor_artwork(sources.actors, entities);
        let viewmodel = render_model::ViewmodelGeometry::from_runtime(entities, &artwork);
        let (equipment, artwork, geometries) = EquipmentRuntime::build(
            Arc::clone(entities),
            sources.equipment,
            sources.icons,
            Some(sources.terrain),
            sources.block_entities,
            artwork,
        );
        let flame = sources
            .particles
            .and_then(|assets| assets.texture(assets::ACTOR_FLAME_TEXTURE));
        let (flames, artwork) = WorldActorFlames::prepare(artwork, flame);
        let mut scene =
            ActorRenderScene::with_runtime_entity_assets_and_equipment(entities, &geometries)
                .map_err(|error| anyhow::anyhow!("prepare actor geometry: {error:?}"))?;
        scene.configure_artwork(artwork.clone());
        if let Some(geometry) = flames.geometry() {
            scene
                .insert_geometry(geometry)
                .map_err(|error| anyhow::anyhow!("prepare actor flames: {error:?}"))?;
        }
        let hands = HandRigBuilder::from_runtime_assets(entities).context("prepare hand rig")?;
        Ok(Self {
            artwork,
            viewmodel,
            equipment,
            flames,
            scene,
            hands,
        })
    }
}
