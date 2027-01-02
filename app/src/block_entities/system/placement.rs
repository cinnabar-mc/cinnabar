//! Builds fixed item placements with compatible frame visuals.

use std::sync::Arc;

use super::{HeldItem, StaticItemPlacement};
use bevy::prelude::{Local, ResMut};
use render_scene::{CulledItemPlacementsResource, StaticItemPlacementsResource};

/// Reuse the previous buffers without touching published resources on a repeated frame.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct Placements<'w, 's> {
    items: ResMut<'w, StaticItemPlacementsResource>,
    hidden: ResMut<'w, CulledItemPlacementsResource>,
    next: Local<'s, StaticItemPlacementsResource>,
    culled: Local<'s, CulledItemPlacementsResource>,
}

impl Placements<'_, '_> {
    /// Starts staging this frame's items and visibility.
    pub(super) fn begin(
        &mut self,
        camera: Option<super::Mat4>,
    ) -> (
        &mut Vec<StaticItemPlacement>,
        &mut CulledItemPlacementsResource,
    ) {
        self.next.0.0.clear();
        self.culled.begin(camera);
        (&mut self.next.0.0, &mut self.culled)
    }

    /// Swap only changed buffers so readers can retain their previous work.
    pub(super) fn publish(&mut self) {
        if *self.items != *self.next {
            std::mem::swap(&mut *self.items, &mut *self.next);
        }
        if !self.hidden.same_visibility(&self.culled) {
            std::mem::swap(&mut *self.hidden, &mut *self.culled);
        }
    }
}

/// Retains a frame's compiled block identity alongside its artwork and fixed pose.
pub(super) fn held_placement(
    item: &HeldItem,
    world_from_item: [[f32; 4]; 3],
    light: Option<(u8, u8)>,
    frame_stream: Option<&chunk_pipeline::WorldStream>,
) -> StaticItemPlacement {
    StaticItemPlacement {
        identifier: Arc::clone(&item.identifier),
        metadata: item.metadata,
        shield_pattern: item.shield_pattern.clone(),
        trim: item.trim.clone(),
        potted_block: None,
        allow_block_models: frame_stream.is_some(),
        carried_block: frame_stream.and_then(|stream| {
            match stream
                .authority()
                .named_item_visual(&item.identifier, item.metadata)
            {
                assets::ItemVisualRoute::BlockItem(visual) => Some(visual),
                _ => None,
            }
        }),
        world_from_item,
        world_from_block: None,
        light,
    }
}

/// The placements of an overlay host's item overlays at `block`: each item flat on its face as
/// an inventory slot shows it, at full brightness. An item on a face past east is left out.
pub(super) fn overlay_item_placements<'a>(
    items: &'a [(u8, world::OverlayItem)],
    block: [i32; 3],
    stream: &'a chunk_pipeline::WorldStream,
) -> impl Iterator<Item = StaticItemPlacement> + 'a {
    items.iter().filter_map(move |(face, item)| {
        let stack = HeldItem {
            shield_pattern: None,
            trim: None,
            identifier: Arc::clone(&item.name),
            metadata: u32::from(item.damage.max(0).unsigned_abs()),
        };
        let mut placement = held_placement(&stack, [[0.0; 4]; 3], Some((15, 15)), Some(stream));
        placement.world_from_item = render_model::overlay_item_transform(
            block,
            *face,
            item.size,
            item.x,
            item.y,
            placement.carried_block.is_some(),
        )?;
        Some(placement)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::*;

    #[test]
    fn repeated_placements_and_culls_leave_both_resources_clean() {
        let mut app = App::new();
        app.init_resource::<StaticItemPlacementsResource>()
            .init_resource::<CulledItemPlacementsResource>()
            .add_systems(
                Update,
                |mut placements: Placements, mut pass: Local<u32>| {
                    let (items, hidden) = placements.begin(Some(Mat4::IDENTITY));
                    if *pass < 2 {
                        items.push(held_placement(
                            &HeldItem {
                                identifier: "test:item".into(),
                                metadata: 0,
                                shield_pattern: None,
                                trim: None,
                            },
                            [[0.0; 4]; 3],
                            None,
                            None,
                        ));
                        hidden.cull(0..1, [0.0; 3], [1.0; 3]);
                    }
                    placements.publish();
                    let changed = matches!(*pass, 0 | 2);
                    assert_eq!(placements.items.is_changed(), changed);
                    assert_eq!(placements.hidden.is_changed(), changed);
                    *pass += 1;
                },
            );
        for _ in 0..4 {
            app.update();
        }
    }
}
