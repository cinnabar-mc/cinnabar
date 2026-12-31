//! Layout and texture preparation, followed by painting only for visible screens.

use std::{borrow::Borrow, cell::RefCell, ops::Range, sync::Arc};

use json_ui::{Draw, DrawNode, FormRender, HitRegion, LayoutEnv};
use ui::FONT_DESIGN_PIXEL_TEXELS;

use super::{
    Art, Canvas, FormEngine, ScreenArt, dependencies, host_edit,
    retained_paint::{PaintInputs, Painted, RetainedPaint, reusable},
    screen::{CustomRenderer, PaintError, PaintFrame},
    text_paint::{
        Measure, label_font, label_font_name, label_metrics, label_positioned, sizing_text,
    },
    tooltip,
};
use crate::{
    frame::{EditText, EngineFrame},
    text_metrics::TextMetrics,
    textures::Textures,
};

impl FormEngine {
    /// Lays out a screen and requests its textures without painting or sampling animations.
    pub fn prepare<R: Borrow<FormRender>>(
        &self,
        art: ScreenArt<'_>,
        frame: &mut PaintFrame<'_>,
        draw: impl FnOnce(&LayoutEnv, [f64; 2]) -> Option<R>,
    ) -> Option<R> {
        prepare_with(self.art(), frame, art, draw, None)
    }

    /// Measures embedded controls before their renderers and texture dependencies are known.
    pub fn layout_only<R>(
        &self,
        frame: &mut PaintFrame<'_>,
        draw: impl FnOnce(&LayoutEnv, [f64; 2]) -> Option<R>,
    ) -> Option<R> {
        layout_with(self.art(), frame, ScreenArt::default(), draw)
    }

    /// The clock value, in seconds, until which `retained` would reuse its last paint while the
    /// paint's other inputs hold: when the first `wait` it drew ends, infinite once every
    /// animation settled. None when it kept no paint or an animation it drew still changes it.
    pub fn retained_holds_until(&self, retained: &RetainedPaint) -> Option<f64> {
        retained.holds_until(&self.animator)
    }

    /// Repeats `retained`'s paint bookkeeping at `now` for a frame that is not painted;
    /// `false` when the paint would now draw differently.
    pub fn repeat_retained(&self, retained: &RetainedPaint, now: f64) -> bool {
        retained.repeat(&self.animator, now)
    }

    /// [`Self::draw`] that reuses `retained`'s last paint while the layout, frame, art, textures
    /// and animations it read are unchanged and its animations settled or wait. `reuse` is the
    /// caller's word that `frame`'s renderers and `art`'s callbacks draw as they did then.
    pub fn draw_retained<R: Borrow<FormRender>>(
        &self,
        retained: &mut RetainedPaint,
        reuse: bool,
        art: ScreenArt<'_>,
        frame: &mut PaintFrame<'_>,
        draw: impl FnOnce(&LayoutEnv, [f64; 2]) -> Option<R>,
    ) -> Result<Option<EngineFrame>, PaintError> {
        self.draw_retained_with_labels(retained, reuse, art, frame, None, draw)
    }

    /// Supplies worker-shaped labels as an optional cache for exact first-paint requests.
    pub fn draw_retained_with_labels<R: Borrow<FormRender>>(
        &self,
        retained: &mut RetainedPaint,
        reuse: bool,
        art: ScreenArt<'_>,
        frame: &mut PaintFrame<'_>,
        prepared_labels: Option<&ui::TextLayoutCache>,
        draw: impl FnOnce(&LayoutEnv, [f64; 2]) -> Option<R>,
    ) -> Result<Option<EngineFrame>, PaintError> {
        draw_reusing(
            Art {
                prepared_labels,
                ..self.art()
            },
            retained,
            reuse,
            art,
            frame,
            draw,
        )
    }
}

/// [`FormEngine::draw_retained`] over borrowed `textures`, for a caller that also borrows the
/// engine's layout caches.
pub(super) fn draw_reusing<R: Borrow<FormRender>>(
    textures: Art<'_>,
    retained: &mut RetainedPaint,
    reuse: bool,
    art: ScreenArt<'_>,
    frame: &mut PaintFrame<'_>,
    draw: impl FnOnce(&LayoutEnv, [f64; 2]) -> Option<R>,
) -> Result<Option<EngineFrame>, PaintError> {
    let render = layout_with(textures, frame, art, draw);
    draw_laid_reusing(
        textures,
        retained,
        reuse,
        art,
        frame,
        render.as_ref().map(Borrow::borrow),
    )
}

/// Requests textures and paints an already laid-out screen, with retained paint when valid.
pub(super) fn draw_laid_reusing(
    textures: Art<'_>,
    retained: &mut RetainedPaint,
    reuse: bool,
    art: ScreenArt<'_>,
    frame: &mut PaintFrame<'_>,
    render: Option<&FormRender>,
) -> Result<Option<EngineFrame>, PaintError> {
    let Some(render) = render else {
        retained.forget();
        return Ok(None);
    };
    let required = reusable(&art).then_some(&mut retained.required);
    require_textures(textures, frame, art, render, required);
    let base = overlay_boundary(render, art);
    if reuse
        && (base.is_some() || reusable(&art))
        && let Some(painted) = retained.replay(textures, frame, art, render, base)
    {
        if let Some(end) = base {
            return paint(
                textures,
                frame,
                art,
                render,
                Some(retained),
                Some(end),
                Some(painted),
            );
        }
        return Ok(Some(painted));
    }
    retained.paints += 1;
    paint(textures, frame, art, render, Some(retained), base, None)
}

/// Split only a static suffix. Interleaved or animated pack tooltips keep their authored order.
fn overlay_boundary(render: &FormRender, art: ScreenArt<'_>) -> Option<usize> {
    if (art.tooltip.is_none() && art.overlay.is_empty())
        || !reusable(&ScreenArt {
            tooltip: None,
            overlay: &[],
            ..art
        })
        || art.overlay.iter().any(|node| node.anim.is_some())
    {
        return None;
    }
    let tooltip = |node: &DrawNode| matches!(&node.draw, Draw::Custom { renderer, .. } if renderer == tooltip::RENDERER);
    let end = render
        .nodes
        .iter()
        .position(tooltip)
        .unwrap_or(render.nodes.len());
    render.nodes[end..]
        .iter()
        .all(|node| tooltip(node) && node.anim.is_none())
        .then_some(end)
}

pub(super) fn layout_with<R>(
    textures: Art<'_>,
    frame: &mut PaintFrame<'_>,
    art: ScreenArt<'_>,
    draw: impl FnOnce(&LayoutEnv, [f64; 2]) -> Option<R>,
) -> Option<R> {
    let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let root = [
        f64::from(frame.content[0] / px),
        f64::from(frame.content[1] / px),
    ];
    {
        let cache = RefCell::new(&mut *frame.layouts);
        let mut atlas = textures.set.lock();
        // A layout omits images whose size is unknown, so finished reads must arrive before it.
        atlas.poll_native_images();
        let view = Textures {
            assets: textures.assets,
            set: textures.set,
            atlas: &atlas,
            images: art.images,
        };
        let measure = Measure {
            layouts: &cache,
            font: frame.font,
            metrics: frame.metrics,
            px,
            translate: frame.translate,
        };
        let env = LayoutEnv {
            text: &measure,
            textures: &view,
        };
        draw(&env, root)
    }
}

/// Measures a screen and requests all textures its laid-out nodes and renderers use. A retained
/// screen passes the keys it `required` last, reused while still current.
pub(super) fn prepare_with<R: Borrow<FormRender>>(
    textures: Art<'_>,
    frame: &mut PaintFrame<'_>,
    art: ScreenArt<'_>,
    draw: impl FnOnce(&LayoutEnv, [f64; 2]) -> Option<R>,
    required: Option<&mut dependencies::RequiredKeys>,
) -> Option<R> {
    let render = layout_with(textures, frame, art, draw)?;
    require_textures(textures, frame, art, render.borrow(), required);
    Some(render)
}

/// Requests the texture dependencies of the current layout.
fn require_textures(
    textures: Art<'_>,
    frame: &PaintFrame<'_>,
    art: ScreenArt<'_>,
    render: &FormRender,
    required: Option<&mut dependencies::RequiredKeys>,
) {
    let _span = tracing::trace_span!("ui.require_textures").entered();
    let base = textures
        .dependencies
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .get(&render.nodes, art);
    let mut atlas = textures.set.lock();
    let view = |atlas| Textures {
        assets: textures.assets,
        set: textures.set,
        atlas,
        images: art.images,
    };
    match required {
        // Keys depend only on the layout, carrier, renderers' paths and texture sources.
        Some(required) => {
            let rendered = dependencies::renderer_paths(&base, frame.renderers);
            let sources = dependencies::KeySources {
                layout: Arc::downgrade(&render.nodes),
                carrier: std::ptr::from_ref(textures.assets).addr(),
                revision: textures.set.revision(&atlas),
            };
            if !required.current(&sources, &rendered) {
                let paths = dependencies::paths_with_rendered(&base, &rendered);
                let keys = view(&atlas).atlas_keys(paths.into_iter());
                required.remember(sources, &rendered, &keys);
            }
            atlas.require(required.keys().iter().map(AsRef::as_ref));
        }
        None => {
            let paths = dependencies::paths(&base, art, frame.renderers);
            let drawn = view(&atlas).atlas_keys(paths.into_iter());
            atlas.require(drawn.iter().map(std::ops::Deref::deref));
        }
    }
}

/// Paints a prepared screen and publishes its input geometry.
pub(super) fn render_with<R: Borrow<FormRender>>(
    textures: Art<'_>,
    frame: &mut PaintFrame<'_>,
    art: ScreenArt<'_>,
    draw: impl FnOnce(&LayoutEnv, [f64; 2]) -> Option<R>,
) -> Result<Option<EngineFrame>, PaintError> {
    let Some(render) = prepare_with(textures, frame, art, draw, None) else {
        return Ok(None);
    };
    paint(textures, frame, art, render.borrow(), None, None, None)
}

/// Paints `render`, and records into `retained` what a later frame needs to reuse the paint.
fn paint(
    textures: Art<'_>,
    frame: &mut PaintFrame<'_>,
    art: ScreenArt<'_>,
    render: &FormRender,
    mut retained: Option<&mut RetainedPaint>,
    base: Option<usize>,
    replayed: Option<EngineFrame>,
) -> Result<Option<EngineFrame>, PaintError> {
    let mut kept_nodes = retained
        .as_deref_mut()
        .filter(|_| replayed.is_none())
        .map(RetainedPaint::invalidate)
        .unwrap_or_default();
    let recording = replayed.is_none() && retained.is_some();
    let start_id = *frame.next;
    let clip = retained.as_deref().and_then(RetainedPaint::clip);
    let start = frame.nodes.len();
    let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let atlas = textures.set.lock();
    let controls = retained
        .as_deref_mut()
        .filter(|_| recording && art.images.is_none())
        .map(|retained| {
            retained
                .controls
                .begin(frame, art, textures.set.revision(&atlas), &render.nodes);
            &mut retained.controls
        });
    let layouts = &mut *frame.layouts;
    let mut canvas = Canvas {
        prepared_labels: textures.prepared_labels,
        textures: Textures {
            assets: textures.assets,
            set: textures.set,
            atlas: &atlas,
            images: art.images,
        },
        solid_page: frame.solid_page,
        edit: host_edit::Target::from_frame(render, art),
        edit_layout: None,
        art,
        now: frame.now,
        screen: [0.0, 0.0, frame.content[0], frame.content[1]],
        window: frame.safe_area.window_bounds(frame.content),
        layouts,
        font: frame.font,
        metrics: frame.metrics,
        px,
        translate: frame.translate,
        nodes: &mut *frame.nodes,
        next: &mut *frame.next,
        clip,
        length_scale: 1.0,
        residual: None,
        paint_bounds: None,
        filter: None,
        animator: textures
            .animator
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()),
    };
    let end = base.unwrap_or(render.nodes.len());
    let overlay = |canvas: &mut Canvas<'_>, renderers: &mut [&mut dyn CustomRenderer]| {
        paint_nodes(canvas, &render.nodes[end..], end, art, renderers, None)
    };
    if let Some(mut frame_data) = replayed {
        frame_data.top = overlay(&mut canvas, frame.renderers)?;
        return Ok(Some(frame_data));
    }
    if recording {
        canvas.animator.record();
    }
    let base_art = if base.is_some() {
        ScreenArt {
            overlay: &[],
            ..art
        }
    } else {
        art
    };
    let painted = paint_nodes(
        &mut canvas,
        &render.nodes[..end],
        0,
        base_art,
        &mut *frame.renderers,
        controls,
    );
    // Recording stops even when painting failed, so later samples are not collected.
    let animation = recording.then(|| canvas.animator.finish_record());
    let mut top = painted?;
    let (base_end, base_next, base_clip) = (canvas.nodes.len(), *canvas.next, canvas.clip);
    if base.is_some() {
        top = overlay(&mut canvas, frame.renderers)?;
    }
    // Presses land where controls are drawn, not where a moving screen will settle.
    let hits = canvas.animator.drawn_hits(&render.hits);
    let edit_layout = canvas.edit_layout.take();
    drop(canvas);
    let origin = [frame.safe_area.left(), frame.safe_area.top()];
    let painted = EngineFrame {
        hits,
        report: render.report.clone(),
        cancel_target: render.cancel_target.clone(),
        origin,
        scale: px,
        panel: render
            .root_panel
            .map(|rect| [rect.x, rect.y, rect.w, rect.h]),
        edit_texts: edit_texts(
            &render.hits,
            &render.nodes,
            origin[0],
            frame.metrics,
            frame.font,
            frame.translate,
            art.view
                .and_then(|view| view.focused.as_deref())
                .zip(edit_layout.as_ref()),
        ),
        top,
    };
    if let (Some(retained), Some(animation)) = (retained, animation)
        && !animation.playing()
    {
        let events_fired = textures
            .animator
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .events_fired();
        if base.is_none() && !reusable(&art) {
            retained.remember_transient(animation, events_fired);
            return Ok(Some(painted));
        }
        kept_nodes.extend_from_slice(&frame.nodes[start..base_end]);
        retained.remember(Painted {
            inputs: PaintInputs::of(frame, &art, (start, start_id)),
            layout: Arc::downgrade(&render.nodes),
            textures: textures.set.revision(&atlas),
            events_fired,
            animation,
            base,
            clip: base_clip,
            nodes: kept_nodes,
            next: base_next,
            frame: painted.clone(),
        });
    }
    Ok(Some(painted))
}

/// Paints `render`'s shown nodes, then `art`'s overlay, returning the output ranges that must
/// stay above anything drawn after the screen.
fn paint_nodes(
    canvas: &mut Canvas<'_>,
    nodes: &[DrawNode],
    offset: usize,
    art: ScreenArt<'_>,
    renderers: &mut [&mut dyn CustomRenderer],
    mut controls: Option<&mut super::control_paint::Controls>,
) -> Result<Vec<Range<usize>>, PaintError> {
    let view = art.view;
    let mut top: Vec<Range<usize>> = Vec::new();
    let overlay_start = nodes.len();
    for (index, node) in nodes.iter().chain(art.overlay).enumerate() {
        if !art.omits(node) && view.is_none_or(|view| node.shown(view)) {
            canvas.enter_filter(node)?;
            let start = canvas.nodes.len();
            let fade = canvas.animator.fade_cursor();
            let slot = controls
                .as_deref_mut()
                .filter(|_| index < overlay_start)
                .and_then(|controls| controls.slot(offset + index, node));
            if let Some((observer, hide)) = art
                .select_paint
                .as_ref()
                .and_then(|select| select.for_node(offset + index, node))
                .or_else(|| {
                    art.paint_bounds
                        .filter(|observer| node.paint_region == Some(observer.region))
                        .map(|observer| (observer.bounds, false))
                })
            {
                let rollback = (*canvas.next, canvas.clip);
                let (painted, bounds) =
                    canvas.capture_paint_bounds(|canvas| canvas.paint(node, renderers, slot, hide));
                if let Some(bounds) = bounds {
                    observer.include(bounds);
                }
                painted?;
                if hide {
                    canvas.nodes.truncate(start);
                    (*canvas.next, canvas.clip) = rollback;
                }
            } else {
                canvas.paint(node, renderers, slot, false)?;
            }
            if canvas.animator.fade_cursor() != fade
                && art.opacity_scale.is_none()
                && !matches!(node.draw, Draw::Custom { .. })
            {
                let leaves = &canvas.nodes[start..];
                if matches!(leaves, [_])
                    || matches!(leaves, [clip,_] if matches!(clip.visual(), ui::UiVisual::None))
                {
                    canvas.animator.fade_target(fade, canvas.nodes.len() - 1);
                }
            }
            let lifted = index >= overlay_start
                || matches!(&node.draw, Draw::Custom { renderer, .. } if renderer == tooltip::RENDERER);
            if lifted && canvas.nodes.len() > start {
                match top.last_mut() {
                    Some(last) if last.end == start => last.end = canvas.nodes.len(),
                    _ => top.push(start..canvas.nodes.len()),
                }
            }
        }
    }
    canvas.close_filter()?;
    Ok(top)
}

/// Each edit box's text label as painted, including its effective scale and named face. `edited`
/// is the focused box and the layout its text painted with.
fn edit_texts(
    hits: &[HitRegion],
    nodes: &[DrawNode],
    left: f32,
    metrics: TextMetrics,
    font: &assets::RuntimeFontCatalog,
    translate: &dyn Fn(&str) -> Option<std::sync::Arc<str>>,
    edited: Option<(&str, &Arc<ui::TextLayout>)>,
) -> Vec<EditText> {
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    let mut fields = hits
        .iter()
        .filter_map(|region| {
            let (target, ..) = region.widget.edit.as_ref()?.text_target.as_ref()?;
            Some((region, target.as_str()))
        })
        .peekable();
    let Some(first) = fields.next() else {
        return Vec::new();
    };
    // Single-edit screens keep their allocation-free search. For a form with many
    // fields, index each text control once, retaining the first draw of a shared key.
    let labels = fields.peek().is_some().then(|| {
        let mut labels = std::collections::HashMap::new();
        for node in nodes {
            if matches!(node.draw, Draw::Text { .. }) {
                labels.entry(node.key.as_str()).or_insert(node);
            }
        }
        labels
    });
    std::iter::once(first)
        .chain(fields)
        .filter_map(|(region, target)| {
            let node = match &labels {
                Some(labels) => *labels.get(target)?,
                None => nodes
                    .iter()
                    .find(|node| node.key == target && matches!(node.draw, Draw::Text { .. }))?,
            };
            match &node.draw {
                Draw::Text {
                    text,
                    scale,
                    localize,
                    options,
                    ..
                } => {
                    let text = sizing_text(text, *localize, options, translate);
                    let face = label_font(font, &text, options);
                    let label = label_metrics(metrics, font, face, *scale);
                    let name = label_font_name(font, &text, options);
                    Some(EditText {
                        key: region.key.clone(),
                        left: left
                            + label_positioned(
                                [node.dest.x, node.dest.y, node.dest.w, node.dest.h],
                                face,
                                metrics.gui_scale,
                                px,
                            )[0],
                        scale: label.factor(),
                        effect_scale_1024: label.effect_scale_1024(),
                        font: (!std::ptr::eq(face, font)).then(|| name.to_owned()),
                        layout: edited
                            .filter(|(key, _)| *key == region.key)
                            .map(|(_, layout)| Arc::clone(layout)),
                    })
                }
                _ => None,
            }
        })
        .collect()
}
