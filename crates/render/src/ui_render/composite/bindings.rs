use super::*;

/// Keeps the two scene orientations without retaining replaced views indefinitely.
#[derive(Default)]
pub(super) struct CompositeBindings {
    pub(super) entries: Vec<([TextureViewId; 2], BindGroupLayoutId, BindGroup)>,
    tiles: Option<Buffer>,
    sparse: Option<(BindGroupLayoutId, BindGroup)>,
}

impl CompositeBindings {
    /// Detached filter targets never enter a scene composite.
    pub(super) fn tiles(&self) -> &Buffer {
        self.tiles.as_ref().expect("retained UI tile mask")
    }

    /// Reuses a binding until one source or its layout changes; at most two pairs stay resident.
    pub(super) fn get(
        &mut self,
        device: &RenderDevice,
        layout: &BindGroupLayout,
        sources: [&TextureView; 2],
        live_scenes: [TextureViewId; 2],
    ) -> BindGroup {
        self.entries
            .retain(|(views, _, _)| live_scenes.contains(&views[1]));
        let key = sources.map(TextureView::id);
        if let Some((_, _, group)) = self
            .entries
            .iter()
            .find(|(views, id, _)| *views == key && *id == layout.id())
        {
            return group.clone();
        }
        let group = device.create_bind_group(
            "UI composite bind group",
            layout,
            &BindGroupEntries::with_indices((
                (0, sources[0]),
                (1, sources[1]),
                (TILE_BINDING, self.tiles().as_entire_binding()),
            )),
        );
        if self.entries.len() == 2 {
            self.entries.remove(0);
        }
        self.entries.push((key, layout.id(), group.clone()));
        group
    }

    /// The sparse pass reads only the retained HUD and its occupancy mask.
    pub(super) fn sparse(
        &mut self,
        device: &RenderDevice,
        layout: &BindGroupLayout,
        layer: &TextureView,
    ) -> BindGroup {
        if let Some((id, group)) = &self.sparse
            && *id == layout.id()
        {
            return group.clone();
        }
        let group = device.create_bind_group(
            "sparse HUD",
            layout,
            &BindGroupEntries::with_indices((
                (0, layer),
                (TILE_BINDING, self.tiles().as_entire_binding()),
            )),
        );
        self.sparse = Some((layout.id(), group.clone()));
        group
    }

    /// Each retained raster owns exactly one immutable tile buffer binding.
    pub(super) fn retained(tiles: Buffer) -> Self {
        Self {
            tiles: Some(tiles),
            ..default()
        }
    }
}
