//! Immutable paper and image planes shared by both held map slots.
use super::*;

/// The paper background and map-image planes share one reserved geometry pair.
pub(super) const MAP_MESH_COUNT: usize = 2;

impl EquipmentRuntime {
    /// Shares a map texture at its authored resolution, preferring the session pack.
    #[must_use]
    pub fn map_texture(&self, identifier: &str) -> Option<crate::map_render::MapIconTexture> {
        let texture = self
            .pack
            .as_ref()
            .and_then(|pack| pack.catalog.as_ref())
            .into_iter()
            .chain(self.catalog.as_ref())
            .find_map(|catalog| catalog.texture(identifier))?;
        Some(crate::map_render::MapIconTexture {
            width: texture.width,
            height: texture.height,
            rgba8: Arc::clone(&texture.rgba8),
        })
    }

    /// Identifies the map texture catalog generation so map caches rebuild after a pack swap.
    #[must_use]
    pub fn map_texture_generation(&self) -> u64 {
        let pack = self
            .pack
            .as_ref()
            .and_then(|pack| pack.catalog.as_ref())
            .map_or(0, |catalog| Arc::as_ptr(catalog) as usize as u64);
        let base = self
            .catalog
            .as_ref()
            .map_or(0, |catalog| Arc::as_ptr(catalog) as usize as u64);
        pack.rotate_left(32) ^ base
    }

    /// Shares pack paper at its authored resolution, falling back to the startup pack.
    pub(crate) fn map_background(&self) -> Option<render_model::HandItemAtlas> {
        let texture = self.map_texture(assets::entity::MAP_BACKGROUND_TEXTURE_IDENTIFIER)?;
        Some(render_model::HandItemAtlas {
            animation: None,
            width: texture.width,
            height: texture.height,
            layers: 1,
            rgba8: texture.rgba8.into(),
        })
    }

    /// Registers two static planes once; pixel updates change only their image binding.
    pub(crate) fn map_meshes(&mut self) -> [EntityRigId; MAP_MESH_COUNT] {
        if let Some(meshes) = self.mesh_slots.maps {
            return meshes;
        }
        let meshes =
            [ReservedItemMesh::MapPaper, ReservedItemMesh::MapImage].map(ReservedItemMesh::rig);
        for (index, id) in meshes.into_iter().enumerate() {
            let (min, max, z) = if index == 0 {
                (-7.0, 135.0, 0.0)
            } else {
                (0.0, protocol::MAP_IMAGE_SIDE as f32, -0.01)
            };
            let corners = [[min, min, z], [max, min, z], [max, max, z], [min, max, z]];
            let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
            let vertices: Vec<_> = [3, 2, 1, 3, 1, 0]
                .map(|corner| render_model::ActorRigVertex {
                    position: corners[corner],
                    normal: [0.0, 0.0, -1.0],
                    uv: uv[corner],
                    back_uv: uv[corner],
                    bone_index: 0,
                    surface: render_model::ActorRigSurface::default(),
                    glint_origin: [0.0; 2],
                })
                .into();
            self.pending.push(
                ActorRigGeometry::new(id, vertices, vec![[0.0; 3]]).expect("finite map planes"),
            );
        }
        self.mesh_slots.maps = Some(meshes);
        meshes
    }
}
