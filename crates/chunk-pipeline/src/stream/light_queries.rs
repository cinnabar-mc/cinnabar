use super::*;

/// Offset that includes the block above an actor's upper collision face.
const ACTOR_LIGHT_TOP_OFFSET: f32 = 0.01;

/// Default block and sky light when a dimension has no light cell at the requested height.
pub(super) const fn dimension_default_light(dimension: i32) -> [u8; 2] {
    if dimension == 0 { [0, 15] } else { [0, 0] }
}

/// Nether and End, whose ambient brightness is always zero.
const UNLIT_DIMENSIONS: [i32; 2] = [1, 2];
/// Blocks above a dimension's floor below which the camera counts as deep.
const DEEP_HEIGHT: f32 = 55.0;
/// Light added to the sky light at a deep camera, and at any other.
const DEEP_AMBIENT_LIGHT: f32 = 0.35;
const AMBIENT_LIGHT: f32 = 3.5;
/// Light at which ambient brightness is full.
const FULL_AMBIENT_LIGHT: f32 = 10.0;

impl WorldStream {
    /// Returns the column's light revision in publication order, or none after eviction.
    #[must_use]
    pub fn column_light_revision(&self, key: ChunkKey) -> Option<u64> {
        self.lighting.store.column_revision(key)
    }

    /// Returns the last solved light for an authoritative section, including solved darkness.
    #[must_use]
    pub fn solved_light_section(&self, key: SubChunkKey) -> Option<&SubChunkLight> {
        if !self.authority.terrain().is_sub_chunk_loaded(key) {
            return None;
        }
        let ownership = self.lighting.sections.ownership(key)?;
        let light = self.lighting.store.light(key)?;
        (ownership.light_revision == light.generation()).then_some(light.as_ref())
    }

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
        let top_y = max[1] + ACTOR_LIGHT_TOP_OFFSET;
        let top = self.solved_light_at([feet[0], top_y, feet[2]]);
        if top_y.floor() == min[1].floor() {
            return top;
        }
        let bottom = self.solved_light_at([feet[0], min[1], feet[2]]);
        match (top, bottom) {
            (Some(top), Some(bottom)) => Some((top.0.max(bottom.0), top.1.max(bottom.1))),
            (top, bottom) => top.or(bottom),
        }
    }

    /// Brightness in `0.0..=1.0` around `camera` from sky light alone: block light and the time of
    /// day do not count. `None` while the camera's light is unresolved. The sky light at the
    /// camera approximates the base game's share of drawn chunks that any sky light reaches.
    #[must_use]
    pub fn ambient_brightness_at(&self, camera: [f32; 3]) -> Option<f32> {
        let dimension = self.authority.current_dimension();
        if UNLIT_DIMENSIONS.contains(&dimension) {
            return Some(0.0);
        }
        let (_, sky) = self.solved_light_at(camera)?;
        let floor = self
            .authority
            .dimension_range(dimension)
            .map_or(0, |range| range.base_sub_chunk_y * 16);
        let added = if camera[1] < floor as f32 + DEEP_HEIGHT {
            DEEP_AMBIENT_LIGHT
        } else {
            AMBIENT_LIGHT
        };
        Some((f32::from(sky) + added).min(FULL_AMBIENT_LIGHT) / FULL_AMBIENT_LIGHT)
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
        let dimension = self.authority.current_dimension();
        let section_y = block[1].div_euclid(16);
        if let Some(range) = self.authority.dimension_range(dimension) {
            let offset = i64::from(section_y) - i64::from(range.base_sub_chunk_y);
            if offset < 0 || offset >= range.sub_chunk_count as i64 {
                let [block, sky] = dimension_default_light(dimension);
                return Some((block, sky));
            }
        }
        let key = SubChunkKey::new(
            dimension,
            block[0].div_euclid(16),
            section_y,
            block[2].div_euclid(16),
        );
        let light = self.lighting.store.light(key)?;
        let local = |axis: usize| block[axis].rem_euclid(16) as u8;
        let (x, y, z) = (local(0), local(1), local(2));
        Some((
            light.get(LightChannel::Block, x, y, z).unwrap_or(0),
            light.get(LightChannel::Sky, x, y, z).unwrap_or(0),
        ))
    }
}
