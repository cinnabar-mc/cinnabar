//! Filled-map images: requesting the ones the player holds and turning them into canvases.

use bevy::prelude::{Res, ResMut};
use client_runtime::network::NetworkHandle;
use client_shell::ui_resources::UiRuntimeResource;

use super::BlockEntityRuntime;
use client_packs::resource_packs::PackApplication;
use session_world::ClientWorld;

/// Requests each missing held or framed map once per session after output admission.
pub(super) fn request_missing_maps(
    mut runtime: ResMut<BlockEntityRuntime>,
    network: Option<Res<NetworkHandle<PackApplication>>>,
    mut world: ResMut<ClientWorld>,
    player: Res<client_state::PlayerRuntime>,
    ui: Option<Res<UiRuntimeResource>>,
) {
    let Some(network) = network else {
        runtime.missing_maps.clear();
        return;
    };
    let Some(stream) = world.stream() else {
        runtime.missing_maps.clear();
        return;
    };
    let held = client_presentation::presentation::equipment::local_held_map_ids(
        &player,
        stream,
        ui.as_deref().map(|ui| &ui.0),
    );
    let mut held = held
        .into_iter()
        .flatten()
        .filter(|id| stream.map_image(*id).is_none())
        .peekable();
    // Borrowing either resource mutably marks it changed, so a frame with nothing to request
    // leaves both alone.
    if runtime.missing_maps.is_empty() && held.peek().is_none() {
        return;
    }
    let runtime = &mut *runtime;
    runtime.missing_maps.extend(held);
    runtime.missing_maps.sort_unstable();
    runtime.missing_maps.dedup();
    let Some(stream) = world.stream_mut() else {
        return;
    };
    for id in std::mem::take(&mut runtime.missing_maps) {
        if !stream.map_is_known(id)
            && network
                .send_inventory_packet(protocol::map_info_request_packet(id))
                .is_ok()
        {
            stream.admit_map_request(id);
        }
    }
}

/// Cache key for a map image at one revision, decoration visibility and texture catalog.
pub(super) fn map_cache_key(
    map_id: i64,
    revision: u64,
    show_decorations: bool,
    texture_generation: u64,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (map_id, revision, show_decorations, texture_generation).hash(&mut hasher);
    hasher.finish()
}

/// Resolves a framed map's atlas cell, drawing decorations when the item enables them.
pub(super) fn framed_map(
    stream: &chunk_pipeline::WorldStream,
    scene: &mut render_model::BlockEntityScene,
    id: i64,
    show_decorations: bool,
    texture_generation: u64,
    equipment: Option<&client_presentation::presentation::equipment::EquipmentRuntime>,
    rotation_degrees: f32,
) -> Option<render_model::block_entity::FramedMap> {
    let image = stream.map_image(id)?;
    let image = scene.map_rect(
        map_cache_key(id, image.revision, show_decorations, texture_generation),
        || {
            map_canvas(
                &image.pixels,
                &image.decorations,
                show_decorations,
                equipment,
            )
        },
    )?;
    Some(render_model::block_entity::FramedMap {
        image,
        rotation_degrees,
    })
}

/// A 128x128 RGBA8 canvas from packed map pixels and their server decorations.
pub(super) fn map_canvas(
    pixels: &[u32],
    decorations: &[protocol::MapDecoration],
    show_decorations: bool,
    equipment: Option<&client_presentation::presentation::equipment::EquipmentRuntime>,
) -> Vec<u8> {
    client_presentation::map_render::map_canvas(pixels, decorations, show_decorations, |id| {
        equipment.and_then(|equipment| equipment.map_texture(id))
    })
}
