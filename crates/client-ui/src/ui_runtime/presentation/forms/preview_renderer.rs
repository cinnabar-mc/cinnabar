//! The player preview raster, posed and framed as each vanilla player renderer asks.

use std::{cell::Cell, collections::HashSet, sync::Arc};

use json_ui::{
    Catalog, ControlRef, RawControl,
    vanilla::{Binding, Reference, Renderer},
};
use serde_json::Value;
use ui::{IconRef, UiVisual};

use super::super::{
    UiPresentationRuntime,
    player_preview::{
        PreviewRequest,
        controller::{self, PreviewControl},
    },
};
use ui_engine::engine::{
    Canvas,
    screen::{CustomDraw, CustomRenderer, PaintError},
};

/// The preview raster, posed and framed as each vanilla player renderer asks.
#[derive(Default)]
pub(in crate::ui_runtime::presentation) struct PreviewRenderer<'a> {
    pub(super) preview: Option<IconRef>,
    /// The player's and a ground pet's shared bounds, where the control must hold both.
    pub(super) pair: Option<super::super::player_preview::fitting::OrbitBounds>,
    /// Where a drawn player renderer records how it wants the model posed.
    pub(super) view: Option<&'a Cell<Option<PreviewRequest>>>,
    pub(super) control: Option<&'a Cell<Option<PreviewControl>>>,
    pub(super) rotation: f32,
}

impl CustomRenderer for PreviewRenderer<'_> {
    fn paint(
        &mut self,
        node: &CustomDraw<'_>,
        canvas: &mut Canvas<'_>,
    ) -> Result<bool, PaintError> {
        if !Self::handles(node.renderer) {
            return Ok(false);
        }
        if let Some((visual, bounds)) = self.player_preview(canvas, node) {
            canvas.push(visual, bounds)?;
        }
        Ok(true)
    }
}

impl PreviewRenderer<'_> {
    /// The player-model custom controls handled by this shared renderer.
    pub(in crate::ui_runtime::presentation) fn handles(renderer: &str) -> bool {
        matches!(
            renderer,
            "live_player_renderer" | "paper_doll_renderer" | "hud_player_renderer"
        )
    }
    /// The preview raster for `node`; the pose is requested for the next raster.
    fn player_preview(
        &self,
        canvas: &Canvas<'_>,
        node: &CustomDraw<'_>,
    ) -> Option<(UiVisual, [f32; 4])> {
        let preview = self.preview?;
        let (data, dest) = (node.data, node.dest);
        let (view, frame) = crate::ui_runtime::presentation::player_preview::renderer_frame(
            node.renderer,
            data,
            dest,
            canvas.px(),
            canvas.pointer(),
        );
        let view = view.with_menu_rotation(self.rotation);
        let frame = view.fit_pair(frame, dest, canvas.px(), self.pair);
        if let Some(request) = self.view {
            request.set(Some(PreviewRequest::new(view, node.renderer, data)));
        }
        if let Some(control) = self.control
            && controller::rotation(data) == Some("gesture_x")
        {
            control.set(Some(PreviewControl {
                bounds: crate::ui_runtime::presentation::rect(dest[0], dest[1], dest[2], dest[3])
                    .ok()?,
                gui_pixel: canvas.px(),
            }));
        }
        Some((
            UiVisual::Sprite {
                texture_page: preview.page,
                uv: preview.uv,
                color: node.alpha([255; 4]),
            },
            frame,
        ))
    }
}

impl UiPresentationRuntime {
    /// Whether the next frame's HUD may draw the player model while the paper doll is hidden: the
    /// last frame drew the model, or a pack's HUD has one of its own that may show at any time.
    pub fn hud_may_draw_player_model(&mut self) -> bool {
        self.player_model_drawn() || self.hud_has_player_model()
    }

    /// [`has_player_model`] for the live catalog, searched once per catalog.
    fn hud_has_player_model(&mut self) -> bool {
        let Some(engine) = self.engine.as_deref() else {
            return false;
        };
        searched(
            &mut self.screens.hud_player_model,
            engine.catalog(),
            &HUD_SCREENS,
        )
    }

    /// Whether the open server form may draw the player model, so that its first frame already
    /// shows the captured one.
    pub fn form_may_draw_player_model(&mut self, runtime: &crate::ui_runtime::UiRuntime) -> bool {
        let Some(engine) = self.engine.as_deref() else {
            return false;
        };
        runtime.server_forms().active().is_some()
            && searched(
                &mut self.screens.form_player_model,
                engine.catalog(),
                &[Reference::ServerFormThirdPartyServerScreen],
            )
    }
}

/// The HUD's own screens.
const HUD_SCREENS: [Reference; 2] = [
    Reference::HudHudScreen,
    Reference::HudCrosshairHudCrosshairScreen,
];

/// [`has_player_model`], searched once per catalog.
fn searched(
    last: &mut Option<(Arc<Catalog>, bool)>,
    catalog: &Arc<Catalog>,
    screens: &[Reference],
) -> bool {
    if let Some((searched, found)) = last
        && Arc::ptr_eq(searched, catalog)
    {
        return *found;
    }
    let found = has_player_model(catalog, screens);
    *last = Some((Arc::clone(catalog), found));
    found
}

/// Whether `screens` of `catalog` hold a player renderer besides vanilla's paper doll, whose
/// visibility is known before the HUD paints. Follows every control the screens name anywhere, as
/// a factory or variable may create any of them.
fn has_player_model(catalog: &Catalog, screens: &[Reference]) -> bool {
    let mut pending = Vec::new();
    for screen in screens {
        let screen = ControlRef::parse(screen.as_str(), "");
        let Some(screen) = catalog.lookup(&screen.namespace, &screen.name) else {
            continue;
        };
        pending.push(screen);
        for (_, value) in catalog.globals() {
            visit_names(value, &mut |name| {
                pending.extend(named(catalog, screen, name))
            });
        }
    }
    let mut seen = HashSet::new();
    while let Some(control) = pending.pop() {
        if !seen.insert(std::ptr::from_ref(control)) {
            continue;
        }
        let mut found = false;
        for (property, value) in &control.props {
            visit_names(value, &mut |name| {
                if PreviewRenderer::handles(name) {
                    found |= property != "renderer" || !is_paper_doll(control);
                } else {
                    pending.extend(named(catalog, control, name));
                }
            });
        }
        if found {
            return true;
        }
        if let Some(base) = &control.base {
            pending.extend(named(catalog, control, base));
        }
        pending.extend(&control.children);
    }
    false
}

/// Whether `control` is vanilla's HUD paper doll, shown by its visibility binding alone.
fn is_paper_doll(control: &RawControl) -> bool {
    control.props.get("renderer").and_then(Value::as_str)
        == Some(Renderer::HudPlayerRenderer.as_str())
        && matches!(
            control.props.get("bindings").and_then(Value::as_array).map(Vec::as_slice),
            Some([binding])
                if binding["binding_name"] == Binding::PaperDollVisible.as_str()
                    && binding["binding_name_override"] == Binding::Visible.as_str()
        )
}

/// The definition `name` refers to from `control`, when it names one.
fn named<'a>(catalog: &'a Catalog, control: &RawControl, name: &str) -> Option<&'a RawControl> {
    let reference = ControlRef::parse(name, &control.owner_ns);
    let reference = match &control.definition_scope {
        Some(scope) => scope.reference(&reference),
        None => reference,
    };
    catalog.lookup(&reference.namespace, &reference.name)
}

/// Visits every text in `value`, and every key that states a base control.
fn visit_names(value: &Value, visit: &mut dyn FnMut(&str)) {
    match value {
        Value::String(text) => visit(text),
        Value::Array(items) => {
            for item in items {
                visit_names(item, visit);
            }
        }
        Value::Object(members) => {
            for (key, item) in members {
                if key.contains('@') {
                    visit(key);
                }
                visit_names(item, visit);
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

#[cfg(test)]
mod tests;
