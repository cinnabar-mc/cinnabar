//! Painting for the host-owned touch layout editor.
use super::*;
impl HudEditor {
    /// Paints the current draft and its editing controls.
    pub fn paint(&mut self, engine: Option<&FormEngine>, paint_frame: &mut PaintFrame<'_>) {
        let Some(renderer) = engine else {
            self.finish(false);
            return;
        };
        if !self.open {
            return;
        }
        let px = paint_frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let content = paint_frame.content;
        let viewport = [f64::from(content[0] / px), f64::from(content[1] / px)];
        if viewport[0] < 220. || viewport[1] < 120. {
            self.finish(false);
            return;
        }
        if self.viewport != viewport {
            self.data_dirty = true;
            self.viewport = viewport;
            self.catalog = None;
            self.frame = None;
            self.cancel_pointer_input();
        }
        if self.data_dirty {
            let data = self.data();
            if *self.data != data {
                self.data = Arc::new(data);
            }
            self.data_dirty = false;
        }
        let rollback = (paint_frame.nodes.len(), *paint_frame.next);
        let language = paint_frame.language;
        // Keep pointer feedback outside the editor borrow while measuring native hit bounds.
        let view = std::mem::take(&mut self.view);
        let art = ScreenArt {
            view: Some(&view),
            ..Default::default()
        };
        let result = renderer.draw(art, paint_frame, |env, root| {
            if self.catalog.is_none() {
                let catalog = match template::catalog(&self.draft, viewport) {
                    Ok(catalog) => catalog,
                    Err(error) => {
                        tracing::warn!(%error, "HUD editor template rejected");
                        return None;
                    }
                };
                self.catalog = Some(Arc::new(catalog));
                self.screen = CachedScreen::default();
            }
            self.screen.render_shared_with(
                SCREEN,
                self.catalog.as_ref().expect("installed"),
                &Context::default(),
                Arc::clone(&self.data),
                (root, px, language),
                env,
                &view,
            )
        });
        self.view = view;
        match result {
            Ok(Some(frame)) => self.frame = Some(frame),
            result => {
                paint_frame.nodes.truncate(rollback.0);
                *paint_frame.next = rollback.1;
                self.finish(false);
                if let Err(error) = result {
                    tracing::warn!(%error, "HUD editor disabled after rendering failure");
                }
            }
        }
    }
}
