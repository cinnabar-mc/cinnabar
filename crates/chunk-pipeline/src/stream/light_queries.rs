use super::*;

/// Offset that includes the block above an actor's upper collision face.
pub(super) const ACTOR_LIGHT_TOP_OFFSET: f32 = 0.01;

/// Default block and sky light when a dimension has no light cell at the requested height.
pub(super) const fn dimension_default_light(dimension: i32) -> [u8; 2] {
    if dimension == 0 { [0, 15] } else { [0, 0] }
}

impl WorldStream {
    /// Retained `(block, sky)` light in the current dimension. Outside its admitted
    /// height uses the dimension default; unresolved or non-finite positions read dark.
    #[must_use]
    pub fn light_level_at(&self, position: [f32; 3]) -> (u8, u8) {
        self.solved_light_at(position).unwrap_or((0, 0))
    }

    /// Render light at ordinary actor AABB endpoints, taking each channel's maximum.
    /// `feet` is the interpolated collision position, independent of camera perspective.
    #[must_use]
    pub fn actor_light_at(
        &self,
        actor: &client_world::ActorSnapshot,
        feet: [f32; 3],
    ) -> Option<(u8, u8)> {
        let Some((min, max)) = actor.bounding_box_at(feet) else {
            return self.solved_light_at(feet);
        };
        let top = [feet[0], max[1] + ACTOR_LIGHT_TOP_OFFSET, feet[2]];
        if !top.iter().all(|value| value.is_finite()) {
            return self.solved_light_at([feet[0], min[1], feet[2]]);
        }
        if !min[1].is_finite() {
            return self.solved_light_at(top);
        }
        self.column_light_at(top.map(floor_to_i32), floor_to_i32(min[1]))
    }

    /// Light that shades a rope. A lead takes the light of the actor it holds, as the base
    /// game's `ActorRenderer::renderLeash` draws it with that actor's
    /// `ActorShaderManager::setupShaderParameters`; light not yet solved leaves it unlit like
    /// the actor's body. A fishing line stays fully lit.
    #[must_use]
    pub fn rope_light(&self, rope: &client_world::RopeView) -> (u8, u8) {
        rope.leashed
            .and_then(|(runtime_id, feet)| {
                self.actor_light_at(self.authority().actor(runtime_id)?, feet)
            })
            .unwrap_or((15, 15))
    }

    /// Retained `(block, sky)` light or the dimension default beyond its height.
    /// `None` identifies invalid coordinates or unresolved light within the height range.
    #[must_use]
    pub fn solved_light_at(&self, position: [f32; 3]) -> Option<(u8, u8)> {
        if !position.iter().all(|value| value.is_finite()) {
            return None;
        }
        let block = position.map(floor_to_i32);
        self.column_light_at(block, block[1])
    }

    /// Both endpoints share the dimension, horizontal block and usually the light volume.
    fn column_light_at(&self, top: [i32; 3], bottom: i32) -> Option<(u8, u8)> {
        let dimension = self.authority.current_dimension();
        column_light(
            top,
            bottom,
            dimension,
            self.authority.dimension_range(dimension),
            |key| self.lighting.store.light(key).map(Arc::as_ref),
        )
    }
}

/// Read each distinct in-range section once, even when its light is unresolved.
fn column_light<'a>(
    [x, top, z]: [i32; 3],
    bottom: i32,
    dimension: i32,
    range: Option<DimensionRange>,
    mut lookup: impl FnMut(SubChunkKey) -> Option<&'a SubChunkLight>,
) -> Option<(u8, u8)> {
    const SIDE: i32 = world::SUB_CHUNK_SIDE as i32;
    let chunk = ChunkKey::new(dimension, x.div_euclid(SIDE), z.div_euclid(SIDE));
    let local = |v: i32| v.rem_euclid(SIDE) as u8;
    let (x, z) = (local(x), local(z));
    let mut sample = |section_y: i32, first: i32, last: i32| {
        if let Some(range) = range {
            let offset = i64::from(section_y) - i64::from(range.base_sub_chunk_y);
            if offset < 0 || offset >= range.sub_chunk_count as i64 {
                let [block, sky] = dimension_default_light(dimension);
                return Some((block, sky));
            }
        }
        let light = lookup(SubChunkKey::from_chunk(chunk, section_y))?;
        let channel = |channel| {
            let value = light.get(channel, x, local(first), z).unwrap_or(0);
            if first == last {
                value
            } else {
                value.max(light.get(channel, x, local(last), z).unwrap_or(0))
            }
        };
        Some((channel(LightChannel::Block), channel(LightChannel::Sky)))
    };
    let top_section = top.div_euclid(SIDE);
    let bottom_section = bottom.div_euclid(SIDE);
    if top_section == bottom_section {
        return sample(top_section, top, bottom);
    }
    let top = sample(top_section, top, top);
    let bottom = sample(bottom_section, bottom, bottom);
    match (top, bottom) {
        (Some(top), Some(bottom)) => Some((top.0.max(bottom.0), top.1.max(bottom.1))),
        (top, bottom) => top.or(bottom),
    }
}

#[test]
fn column_light_reads_only_distinct_in_range_sections() {
    let light = SubChunkLight::uniform(7, 10, 1).unwrap();
    let range = Some(DimensionRange {
        base_sub_chunk_y: -1,
        sub_chunk_count: 2,
    });
    for (top, bottom, sections, expected) in [
        (-1, -1, 1, Some((7, 10))),
        (-1, -3, 1, Some((7, 10))),
        (2, 0, 1, None),
        (1, -1, 2, Some((7, 10))),
        (16, 15, 1, Some((0, 0))),
        (17, 16, 0, Some((0, 0))),
    ] {
        let mut reads = 0;
        let result = column_light([0, top, 0], bottom, 1, range, |key| {
            reads += 1;
            (key.y == -1).then_some(&light)
        });
        assert_eq!(result, expected);
        assert_eq!(reads, sections);
    }
}
