//! Material timelines for carried sheets. Repeated faces share one set of sampled tiles.
use super::*;
use assets::{Animation, TextureRef};

/// A carried sheet's initial pixels and the materials that update them in the world.
#[derive(Debug, PartialEq)]
pub struct HeldSheet {
    pub sprite: IconSprite,
    pub animation: Option<Arc<SheetAnimation>>,
}

/// One timeline per distinct animated material, independent of the other faces' periods.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SheetAnimation {
    pub tracks: Vec<FaceAnimation>,
}

/// The terrain schedule, rebased to its own frame slice, and its carried-resolution tiles.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FaceAnimation {
    pub faces: u8,
    pub animation: Animation,
    pub frames: Box<[TextureRef]>,
    pub tiles: BTreeMap<TextureRef, Arc<[u8]>>,
}

/// Composes the initial sheet while retaining each distinct frame at carried resolution.
pub(super) fn compose(
    faces: [u32; 6],
    materials: &[Material],
    animations: &[Animation],
    frames: &[TextureRef],
    sample: impl Fn(Material) -> Option<IconSprite>,
) -> Option<HeldSheet> {
    let mut tiles: Vec<IconSprite> = Vec::with_capacity(faces.len());
    let mut tracks = Vec::new();
    for (slot, id) in faces.into_iter().enumerate() {
        if let Some(previous) = faces[..slot].iter().position(|&other| other == id) {
            tiles.push(tiles[previous].clone());
            continue;
        }
        let mut material = *materials.get(id as usize)?;
        if material.animation == NO_ANIMATION {
            tiles.push(sample(material)?);
            continue;
        }
        let mut animation = *animations.get(material.animation as usize)?;
        let sequence = frames
            .get(animation.frame_start as usize..)?
            .get(..animation.frame_count as usize)?;
        if animation.ticks_per_frame == 0 {
            return None;
        }
        material.animation = NO_ANIMATION;
        material.texture = *sequence.first()?;
        let initial = sample(material)?;
        if sequence.iter().any(|&frame| frame != material.texture) {
            let mut pixels = BTreeMap::from([(material.texture, initial.rgba8.clone())]);
            for &frame in sequence {
                if let std::collections::btree_map::Entry::Vacant(entry) = pixels.entry(frame) {
                    entry.insert(
                        sample(Material {
                            texture: frame,
                            ..material
                        })?
                        .rgba8,
                    );
                }
            }
            animation.frame_start = 0;
            tracks.push(FaceAnimation {
                faces: faces.iter().enumerate().fold(0, |mask, (index, &face)| {
                    mask | (u8::from(face == id) << index)
                }),
                animation,
                frames: sequence.into(),
                tiles: pixels,
            });
        }
        tiles.push(initial);
    }
    Some(HeldSheet {
        sprite: compose_block_item_sheet(&tiles.try_into().ok()?)?,
        animation: (!tracks.is_empty()).then(|| Arc::new(SheetAnimation { tracks })),
    })
}
