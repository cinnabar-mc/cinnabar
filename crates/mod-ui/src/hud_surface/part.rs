//! One independently cached control: laid out and painted only when its inputs change, then
//! replayed from shared nodes.

use std::sync::{Arc, Weak};

use json_ui::{Catalog, DataSource, DrawNode, Scalar, ViewState};
use ui::{IconRef, UiNode, mod_panel::SurfaceItem};
use ui_engine::{
    cached_screen::CachedScreen,
    engine::{
        CachedFragment, CachedFragmentTextures, FormEngine, ScreenArt,
        item_renderer::ItemRenderer,
        screen::{CustomRenderer, PaintError, PaintFrame},
    },
};

use super::{
    document::PartSpec,
    heads::{BoundHeads, Heads},
};

/// Everything a cached paint depends on beyond the part's own data.
type PaintKey = [u64; 9];

pub(crate) struct Part {
    pub spec: PartSpec,
    catalog: Arc<Catalog>,
    data: Arc<DataSource>,
    revision: u64,
    screen: CachedScreen,
    /// Bound item bindings this part reads and the item each names.
    items: Vec<(String, SurfaceItem)>,
    resolved: Vec<Option<IconRef>>,
    icons: Vec<IconRef>,
    // A strong reference would force the next incremental layout to copy its draws.
    laid: Option<Weak<[DrawNode]>>,
    /// Painted artwork, translated to a zero origin.
    pub nodes: Arc<[UiNode]>,
    pub textures: CachedFragmentTextures,
    /// Painted bounds in canvas logical pixels, before translation.
    pub bounds: Option<ui::UiRect>,
    /// The laid-out root control `[x, y, width, height]` in GUI units, when measured.
    pub rect: Option<[f64; 4]>,
    /// Logical pixels per GUI unit the artwork was painted at.
    pub px: f32,
    key: Option<PaintKey>,
    language: [usize; 3],
    canvas: [f64; 2],
    prepared: Option<u64>,
    /// Whether the part reads host identity bindings.
    identity: bool,
    heads: BoundHeads,
    /// Paints run, for cache tests and measurements.
    pub paints: usize,
}

impl Part {
    /// A part reading `data`; nothing is laid out until it is prepared.
    pub fn new(catalog: Arc<Catalog>, spec: PartSpec, data: DataSource) -> Self {
        use ui::mod_panel::local_player_head::{AVAILABLE, HEAD, NAME, UNAVAILABLE};
        let identity = [NAME, HEAD, AVAILABLE, UNAVAILABLE]
            .iter()
            .any(|name| spec.bindings.contains(*name));
        Self {
            identity,
            spec,
            catalog,
            data: Arc::new(data),
            revision: 0,
            screen: CachedScreen::default(),
            items: Vec::new(),
            resolved: Vec::new(),
            icons: Vec::new(),
            laid: None,
            nodes: Arc::from([]),
            textures: CachedFragmentTextures::default(),
            bounds: None,
            rect: None,
            px: 1.,
            key: None,
            language: [0; 3],
            canvas: [0.; 2],
            prepared: None,
            heads: BoundHeads::default(),
            paints: 0,
        }
    }

    /// The data the part lays out with.
    #[cfg(any(test, feature = "test-support"))]
    pub fn data(&self) -> &DataSource {
        &self.data
    }

    /// Changes one global when its value differs, so the next prepare repaints.
    pub fn set_global(&mut self, name: &str, value: Scalar) {
        if self.data.global_value(name) != Some(&value) {
            Arc::make_mut(&mut self.data).set_global(name, value);
            self.revision += 1;
        }
    }

    /// Replaces a collection's items and defaults.
    pub fn set_collection(
        &mut self,
        name: &str,
        items: Vec<json_ui::CollectionItem>,
        dimensions: Scalar,
    ) {
        let data = Arc::make_mut(&mut self.data);
        data.set_collection(name, items);
        data.set_collection_defaults(name, [("#item_exists".into(), Scalar::Bool(false))].into());
        data.set_global(format!("#collection_{name}_dimensions"), dimensions);
        self.revision += 1;
    }

    /// Removes one global, so the part reads it as unbound, as a part built without it does.
    /// Retained bindings keep the last value a global answered, so the next prepare binds
    /// afresh.
    pub fn unset_global(&mut self, name: &str) {
        if self.data.global_value(name).is_some() {
            Arc::make_mut(&mut self.data).remove_global(name);
            self.screen = CachedScreen::default();
            self.revision += 1;
        }
    }

    /// Names the item an item binding draws; none stops resolving the binding, leaving its
    /// global to the caller. Item ownership changes invalidate paint even when the global
    /// still holds the same icon index.
    pub fn set_item(&mut self, name: &str, item: Option<SurfaceItem>) {
        let position = self.items.iter().position(|(binding, _)| binding == name);
        match (position, item) {
            (Some(position), Some(item)) if self.items[position].1 == item => return,
            (Some(position), Some(item)) => self.items[position].1 = item,
            (Some(position), None) => {
                self.items.remove(position);
                if self.items.is_empty() {
                    self.icons.clear();
                }
            }
            (None, Some(item)) => self.items.push((name.to_owned(), item)),
            (None, None) => return,
        }
        self.resolved.clear();
        self.prepared = None;
        self.laid = None;
    }

    /// Rebinds player pictures on first paint and when the roster changes.
    pub fn write_heads(&mut self, heads: &Heads, surface: &ui::mod_panel::Surface, granted: bool) {
        let names = self.spec.bindings.iter();
        let rebound = self
            .heads
            .write(heads, &mut self.data, surface, granted, names);
        if rebound.restart {
            self.screen.restart_bindings();
        }
        if rebound.changed || rebound.restart {
            self.revision += 1;
        }
    }

    /// Applies host identity bindings when this part reads them.
    pub fn write_identity(&mut self, identity: &crate::local_player_identity::LocalPlayerIdentity) {
        if !self.identity {
            return;
        }
        let before = Arc::as_ptr(&self.data);
        identity.write(&mut self.data);
        if Arc::as_ptr(&self.data) != before {
            self.revision += 1;
        }
    }

    /// Lays out and paints the part at `canvas` GUI units when any input changed, keeping the
    /// shared nodes of an unchanged paint. With `measure`, also records the root's laid-out
    /// rectangle.
    pub fn prepare(
        &mut self,
        engine: &FormEngine,
        frame: &mut PaintFrame<'_>,
        canvas: [f64; 2],
        icon: &dyn Fn(&str, u32) -> Option<IconRef>,
        measure: bool,
    ) -> Result<(), PaintError> {
        self.layout(engine, frame, canvas, icon, measure);
        self.paint(engine, frame)
    }

    /// Resolve visibility and collect the current draw paths before any part takes atlas space.
    pub fn layout(
        &mut self,
        engine: &FormEngine,
        frame: &mut PaintFrame<'_>,
        canvas: [f64; 2],
        icon: &dyn Fn(&str, u32) -> Option<IconRef>,
        measure: bool,
    ) {
        let mut changed = self.resolve_icons(icon);
        let px = frame.metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
        let key = [
            frame.font as *const _ as usize as u64,
            u64::from(px.to_bits()),
            u64::from(frame.metrics.gui_scale.to_bits()),
            u64::from(frame.metrics.dpi_scale.get().to_bits()),
            u64::from(frame.metrics.line_height_64),
            u64::from(frame.metrics.baseline_64),
            u64::from(frame.solid_page),
            engine as *const _ as usize as u64,
            engine.textures.metadata_revision(),
        ];
        changed |= self.canvas != canvas || (measure && self.rect.is_none());
        if !changed
            && self
                .laid
                .as_ref()
                .is_some_and(|laid| laid.strong_count() != 0)
            && self.key == Some(key)
            && self.language == frame.language
            && self.prepared == Some(self.revision)
        {
            return;
        }
        if self.key != Some(key) {
            self.screen.invalidate_textures();
        }
        let language = frame.language;
        let Some(render) = engine.layout_only(frame, |env, _| {
            self.screen.render_shared_with(
                &self.spec.reference,
                &self.catalog,
                crate::personal_context(),
                Arc::clone(&self.data),
                (canvas, px, language),
                env,
                &ViewState::default(),
            )
        }) else {
            self.nodes = Arc::from([]);
            self.bounds = None;
            self.rect = None;
            self.laid = None;
            self.prepared = None;
            self.textures = CachedFragmentTextures::default();
            return;
        };
        if measure {
            self.rect = Some(render.report.root_rect);
        }
        let laid = Arc::downgrade(&render.nodes);
        self.textures.set_nodes(&render.nodes);
        if changed
            || self.key != Some(key)
            || self
                .laid
                .as_ref()
                .is_none_or(|old| !Weak::ptr_eq(old, &laid))
        {
            self.prepared = None;
        } else if self.prepared.is_some() {
            self.prepared = Some(self.revision);
        }
        self.laid = Some(laid);
        self.key = Some(key);
        self.canvas = canvas;
        self.language = language;
        self.px = px;
    }

    /// Sample placements after batching and repaint only when the artwork or its samples changed.
    pub fn paint(
        &mut self,
        engine: &FormEngine,
        frame: &mut PaintFrame<'_>,
    ) -> Result<(), PaintError> {
        let Some(laid) = self.laid.as_ref().and_then(Weak::upgrade) else {
            return Ok(());
        };
        let moved = engine.refresh_fragment_textures(&mut self.textures, &laid);
        drop(laid);
        if !moved && self.prepared == Some(self.revision) {
            return Ok(());
        }
        self.prepared = None;
        let (canvas, px, language) = (self.canvas, self.px, self.language);
        let mut items = ItemRenderer {
            icons: &self.icons,
            id_aux: &[],
        };
        let mut renderers: [&mut dyn CustomRenderer; 1] = [&mut items];
        let mut nodes = Vec::new();
        let mut next = 0;
        let content = canvas.map(|axis| axis as f32 * px);
        let mut output = PaintFrame {
            nodes: &mut nodes,
            next: &mut next,
            layouts: &mut *frame.layouts,
            font: frame.font,
            metrics: frame.metrics,
            solid_page: frame.solid_page,
            safe_area: ui::SafeArea::ZERO,
            content,
            translate: frame.translate,
            language,
            now: frame.now,
            renderers: &mut renderers,
        };
        engine.draw(ScreenArt::default(), &mut output, |env, _| {
            self.screen.render_shared_with(
                &self.spec.reference,
                &self.catalog,
                crate::personal_context(),
                Arc::clone(&self.data),
                (canvas, px, language),
                env,
                &ViewState::default(),
            )
        })?;
        self.bounds =
            ui_engine::engine::normalize_fragment(&mut nodes, [0., 0., content[0], content[1]])?;
        self.nodes = nodes.into();
        self.prepared = Some(self.revision);
        self.paints += 1;
        Ok(())
    }

    /// Resolves item bindings to icon indices, reporting whether any changed.
    fn resolve_icons(&mut self, icon: &dyn Fn(&str, u32) -> Option<IconRef>) -> bool {
        let mut changed = self.resolved.len() != self.items.len();
        self.resolved.resize(self.items.len(), None);
        for ((_, item), resolved) in self.items.iter().zip(&mut self.resolved) {
            let next = icon(&item.identifier, item.metadata);
            changed |= *resolved != next;
            *resolved = next;
        }
        if changed {
            self.icons.clear();
            let data = Arc::make_mut(&mut self.data);
            for ((name, _), resolved) in self.items.iter().zip(&self.resolved) {
                let value = resolved.map_or(Scalar::Json(serde_json::Value::Null), |icon| {
                    self.icons.push(icon);
                    Scalar::Num((self.icons.len() - 1) as f64)
                });
                data.set_global(name.as_str(), value);
            }
            self.revision += 1;
        }
        changed
    }

    /// Replays the cached artwork through `cache`, one per drawn instance, with its canvas
    /// origin at `origin`, scaled by `scale` and clipped to `clip`, in canvas logical pixels.
    pub fn replay(
        &self,
        cache: &mut CachedFragment,
        canvas: &mut ui_engine::engine::Canvas<'_>,
        origin: [f32; 2],
        scale: f32,
        clip: [f32; 4],
        opacity: f32,
    ) -> Result<(), PaintError> {
        if !self.textures.matches(canvas.textures()) {
            return Ok(());
        }
        let Some(bounds) = self.bounds else {
            return Ok(());
        };
        let ratio = canvas.px() / self.px * scale;
        let source = [bounds.width(), bounds.height()];
        let at = [
            origin[0] + bounds.min().x() * ratio,
            origin[1] + bounds.min().y() * ratio,
        ];
        let dest = [
            at[0],
            at[1],
            at[0] + source[0] * ratio,
            at[1] + source[1] * ratio,
        ];
        canvas.paint_cached_fragment(cache, &self.nodes, source, dest, clip, opacity)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ModUi,
        hud_surface::{
            document::Document,
            tests::{Harness, OWNER, publish, surface},
        },
    };
    use serde_json::json;

    #[test]
    fn visibility_change_keeps_the_hud_sprite_visible_when_its_texture_moves() {
        let mut harness = Harness::new();
        let head = render_model::UiTexturePage::owned([8; 2], vec![255; 8 * 8 * 4].into()).unwrap();
        harness
            .engine
            .textures
            .atlas_mut()
            .set_local_player_head(Some(&head));
        let mut hud = surface(json!({"#show":true, "#opacity":0.5}));
        Arc::make_mut(&mut hud).document = json!({"namespace":"hud","root":{
            "type":"image","size":[16,16],"texture":ui_engine::atlas::LOCAL_PLAYER_HEAD,
            "visible":false,"bindings":[
                {"binding_name":"#show","binding_name_override":"#visible"},
                {"binding_name":"#opacity","binding_name_override":"#alpha",
                    "binding_condition":"visibility_changed"}
            ]
        }})
        .to_string();
        let mut ui = ModUi::default();
        publish(&mut ui, &[(OWNER, 1, &hud)]);
        let sprite_page = |harness: &Harness| {
            harness.nodes.iter().find_map(|node| match node.visual() {
                ui::UiVisual::Sprite { texture_page, .. } => Some(*texture_page),
                _ => None,
            })
        };
        harness.paint(&mut ui, false);
        assert_eq!(
            sprite_page(&harness),
            Some(harness.engine.textures.server_page)
        );
        // The draw pass applied the newly visible image's alpha and replaced the prepared nodes.
        let part = &ui.hud_surfaces.layers[0].parts[0];
        assert!(part.laid.as_ref().unwrap().upgrade().is_none());

        harness.engine.textures.server_page += 1;
        harness.paint(&mut ui, false);
        assert_eq!(
            sprite_page(&harness),
            Some(harness.engine.textures.server_page)
        );
    }

    #[test]
    fn measuring_an_embedded_root_adds_no_layout_work() {
        let mut harness = Harness::new();
        let (catalog, spec) = Document::embedded(&surface(json!({})), None, "card").unwrap();
        let mut part = Part::new(catalog, spec, DataSource::new());
        harness.with_frame(|engine, frame| {
            let mut prepare = |value, measure| {
                part.set_global("#unused", Scalar::Num(value));
                test_alloc::count(|| {
                    part.prepare(engine, frame, [100., 60.], &|_, _| None, measure)
                        .unwrap();
                })
                .1
            };
            prepare(0., true);
            prepare(1., false);
            let unmeasured = prepare(2., false);
            assert_eq!(prepare(3., true), unmeasured);
        });
        assert_eq!(part.rect, Some([30., 20., 40., 20.]));
        assert_eq!(part.screen.passes, 1);
        assert_eq!(part.paints, 1);
        // Texture invalidation keeps the layout. Only the screen should own its draw nodes.
        part.screen.invalidate_textures();
        assert!(part.laid.as_ref().unwrap().upgrade().is_some());
        part.screen = CachedScreen::default();
        assert!(part.laid.unwrap().upgrade().is_none());
    }
}
