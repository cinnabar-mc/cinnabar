//! Server-form binding, current layout geometry and painting share one cached owner.

use std::sync::{Arc, Mutex};

use json_ui::{
    BoundTree, Catalog, FormModel, FormRender, FormTemplates, GeometryLayout, HitRegion, InputMode,
    LaidTree, LayoutEnv, ViewState, form_template,
};

use super::{
    Art, FormEngine, ScreenArt,
    render::{draw_laid_reusing, layout_with, prepare_with},
    screen::{PaintError, PaintFrame},
};
use crate::frame::EngineFrame;
use ui::FONT_DESIGN_PIXEL_TEXELS;

/// Live bindings and the matching layout for one form template.
pub struct FormCache {
    prepared_labels: Option<Box<ui::TextLayoutCache>>,
    pub(super) binding: Box<json_ui::BindState>,
    model: FormModel,
    components: json_ui::Components,
    catalog: Arc<Catalog>,
    /// A rejected bind retains its input key without publishing a partial tree.
    pub(super) tree: Option<FormTree>,
    /// What `tree` was laid out under; none when it needs a layout.
    pub(super) laid: Option<LaidInputs>,
}

/// The inputs of a form's last layout.
pub(super) struct LaidInputs {
    view: ViewState,
    measured: MeasuredWith,
}

/// What a form's measurements depend on besides its tree.
#[derive(PartialEq)]
struct MeasuredWith {
    layout: json_ui::LayoutCacheKey,
    text: [usize; 3],
    font: assets::FontCatalogIdentity,
    texture_metadata: u64,
}

/// A form's bound tree in its current stage.
pub(super) enum FormTree {
    Bound(Box<BoundTree>),
    /// Paint applies whatever animates.
    Static(Box<LaidTree>),
    Geometry(Box<GeometryForm>),
}

/// A form whose size and offset animations change its layout.
pub(super) struct GeometryForm {
    /// The tree as bound; `layout` animates its own copy.
    bound: BoundTree,
    pub(super) layout: GeometryLayout,
}

type InitialView<'a> = &'a dyn Fn(&[HitRegion], &mut ViewState, [f64; 2]);

impl FormCache {
    /// Restart bindings for changed fields, retaining compatible factory subtrees.
    fn bind(
        templates: &mut FormTemplates,
        previous: Option<Self>,
        model: &FormModel,
        view: &ViewState,
        catalog: &Arc<Catalog>,
        context: &json_ui::Context,
    ) -> Self {
        let _span = tracing::trace_span!("ui.form.bind").entered();
        let components = &view.components;
        let previous = previous.filter(|cache| {
            Arc::ptr_eq(&cache.catalog, catalog)
                && form_template(&cache.model) == form_template(model)
        });
        let (mut binding, bound, laid) = match previous {
            Some(cache) => (
                cache.binding,
                cache.tree.map(FormTree::into_bound),
                cache.laid,
            ),
            None => (Box::default(), None, None),
        };
        let tree = templates
            .bind_incremental(model, catalog, context, components, &mut binding, bound)
            .map(|bound| FormTree::Bound(Box::new(bound)));
        Self {
            prepared_labels: None,
            components: components.clone(),
            model: model.clone(),
            catalog: Arc::clone(catalog),
            binding,
            tree,
            laid,
        }
    }

    /// Updates the retained layout for this view and samples its current geometry.
    fn layout(
        &mut self,
        measured: MeasuredWith,
        env: &LayoutEnv,
        root: [f64; 2],
        view: &ViewState,
        passes: &mut usize,
    ) -> Option<&mut FormTree> {
        let rebound = matches!(self.tree, Some(FormTree::Bound(_)));
        let last = self.laid.take_if(|laid| {
            let same = match self.tree.as_ref() {
                Some(FormTree::Static(tree)) => tree.render().same_layout(&laid.view, view),
                _ => laid.view.same_layout(view),
            };
            rebound || laid.measured != measured || !same
        });
        if self.laid.is_none() {
            let _span = tracing::trace_span!("ui.form.layout").entered();
            let measures = last.is_some_and(|last| last.measured == measured);
            let tree = match self.tree.take()? {
                tree @ FormTree::Geometry(_) if measures => tree,
                tree => {
                    let mut bound = tree.into_bound();
                    if !measures {
                        bound = bound.remeasured();
                    }
                    FormTree::lay_out(bound, root, env, view)
                }
            };
            *passes += 1;
            self.tree = Some(tree);
            self.laid = Some(LaidInputs {
                view: view.clone(),
                measured,
            });
        }
        self.tree.as_mut()
    }
}

impl FormTree {
    /// Samples animations before layout when it can apply any of them.
    fn lay_out(bound: BoundTree, root: [f64; 2], env: &LayoutEnv, view: &ViewState) -> Self {
        match GeometryLayout::new(bound.control(), root, env, view) {
            Some(layout) => Self::Geometry(Box::new(GeometryForm { bound, layout })),
            None => Self::Static(Box::new(bound.lay_out_gated(root, env, view))),
        }
    }

    fn into_bound(self) -> BoundTree {
        match self {
            Self::Bound(bound) => *bound,
            Self::Static(laid) => laid.into_bound(),
            Self::Geometry(form) => form.bound,
        }
    }

    /// Publishes the current form's paint and input geometry.
    fn frame(
        &mut self,
        animator: &Mutex<json_ui::Animator>,
        now: f64,
        env: &LayoutEnv,
        view: &ViewState,
    ) -> Option<Arc<FormRender>> {
        match self {
            Self::Bound(_) => None,
            Self::Static(laid) => Some(Arc::clone(laid.render())),
            Self::Geometry(form) => {
                let skipped = form.layout.non_finite_samples();
                let render = form.layout.sample(
                    &mut animator.lock().unwrap_or_else(|poison| poison.into_inner()),
                    now,
                    None,
                    env,
                    view,
                );
                if skipped == 0 && form.layout.non_finite_samples() > 0 {
                    tracing::warn!(
                        target: "server_form",
                        "form animation reached a length that is not finite; keeping the last one"
                    );
                }
                Some(render)
            }
        }
    }
}

/// One server form owns the templates until its layout completes or the screen closes.
pub(super) enum PendingLayout {
    Working(super::layout_task::LayoutTask<Box<(FormTemplates, FormCache, usize)>>),
    Failed,
}

impl FormEngine {
    /// Only matching bindings can supply the next layout. View and measurement changes
    /// are checked separately by FormCache::layout before publishing pixels or hits.
    fn form_current(&self, model: &FormModel, view: &ViewState) -> bool {
        self.cache.as_ref().is_some_and(|cache| {
            cache.model == *model
                && cache.components.same_bindings(&view.components)
                && Arc::ptr_eq(&cache.catalog, &self.catalog)
        })
    }

    /// Starts a cold action menu off-thread. A pending result owns the engine's form templates
    /// until collected or cancelled. Direct renders and worker failures use the inline path.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn preparing_action_menu(
        &mut self,
        model: &FormModel,
        view: &ViewState,
        frame: &PaintFrame<'_>,
        resources: impl FnOnce() -> super::layout_task::LayoutResources,
    ) -> bool {
        matches!(model, FormModel::Action(_))
            && self.preparing_server_form(model, view, frame, resources)
    }

    /// Prepares the opening layout of a pack form. An already displayed form keeps
    /// applying edits and focus changes synchronously.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn preparing_server_form(
        &mut self,
        model: &FormModel,
        view: &ViewState,
        frame: &PaintFrame<'_>,
        resources: impl FnOnce() -> super::layout_task::LayoutResources,
    ) -> bool {
        if let Some(layout) = &self.form_layout {
            return matches!(layout, PendingLayout::Working(_));
        }
        if self.form_current(model, view) {
            return false;
        }
        let mut templates = std::mem::take(&mut self.form_templates);
        let previous = self.cache.take();
        let context = self.form_context.clone();
        let catalog = Arc::clone(&self.catalog);
        let view = view.clone();
        let model = model.clone();
        let text = frame.language;
        let font = frame.font.identity();
        let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        self.form_layout = super::layout_task::LayoutTask::spawn_measured(
            resources(),
            frame.metrics,
            frame.content,
            self.textures.metadata_revision(),
            move |env, root, measure| {
                let mut cache =
                    FormCache::bind(&mut templates, previous, &model, &view, &catalog, &context);
                let mut passes = 0;
                let measured = MeasuredWith {
                    layout: json_ui::LayoutCacheKey::new(root, px, env),
                    text,
                    font,
                    texture_metadata: env.textures.metadata_revision(),
                };
                if let Some(FormTree::Static(laid)) =
                    cache.layout(measured, env, root, &view, &mut passes)
                {
                    cache.prepared_labels = Some(Box::new(
                        measure.prepare_labels(&laid.render().nodes, &view),
                    ));
                }
                Box::new((templates, cache, passes))
            },
        )
        .map(PendingLayout::Working);
        self.form_layout.is_some()
    }

    /// Services a bounded metadata batch without waiting. The next paint rechecks the
    /// model, components, view, font, viewport and texture epoch before using this layout.
    pub fn poll_form_layout(&mut self) -> bool {
        let Some(PendingLayout::Working(mut task)) = self.form_layout.take() else {
            return false;
        };
        match task.poll(self) {
            std::task::Poll::Pending => {
                self.form_layout = Some(PendingLayout::Working(task));
                false
            }
            std::task::Poll::Ready(result) => {
                if let Some(prepared) = result {
                    let (templates, cache, passes) = *prepared;
                    self.form_templates = templates;
                    self.cache = Some(cache);
                    self.passes[0] += 1;
                    self.passes[1] += passes;
                } else {
                    self.form_layout = Some(PendingLayout::Failed);
                }
                true
            }
        }
    }

    /// Drop the reply channel on dismissal, direct rendering, input mode or pack changes.
    pub fn cancel_form_layout(&mut self) {
        self.form_layout = None;
    }

    /// The last form's sprite textures, and those resolving to no source.
    #[cfg(any(test, feature = "test-support"))]
    pub fn drawn_sprites(&self) -> (Vec<String>, Vec<String>) {
        let atlas = self.textures.lock();
        let view = crate::textures::Textures {
            assets: &self.assets,
            set: &self.textures,
            atlas: &atlas,
            images: None,
        };
        let mut drawn: Vec<String> = self
            .cache
            .iter()
            .filter(|cache| cache.laid.is_some())
            .flat_map(|cache| cache.tree.iter())
            .flat_map(|tree| match tree {
                FormTree::Bound(_) => std::slice::Iter::default(),
                FormTree::Static(laid) => laid.render().nodes.iter(),
                FormTree::Geometry(form) => form.layout.current().nodes.iter(),
            })
            .filter_map(|node| match &node.draw {
                json_ui::Draw::Sprite { texture, .. } => Some(view.canonical(texture).into_owned()),
                _ => None,
            })
            .collect();
        drawn.sort();
        drawn.dedup();
        let missing = drawn
            .iter()
            .filter(|key| view.sprite(key).is_none())
            .cloned()
            .collect();
        (drawn, missing)
    }

    /// Binds forms for the device the player is using. Packs gate controls on it, so a changed
    /// mode resolves the form again; an unchanged one keeps its tree and layout.
    pub fn set_form_input_mode(&mut self, mode: InputMode) {
        if self.form_context.input_mode() == mode {
            return;
        }
        self.form_context = std::mem::take(&mut self.form_context).with_input_mode(mode);
        self.cancel_form_layout();
        self.form_templates = FormTemplates::default();
        self.cache = None;
    }

    /// The clock value, in seconds, until which the last form would draw the same while its
    /// inputs hold; see [`Self::retained_holds_until`].
    pub fn form_holds_until(&self) -> Option<f64> {
        self.retained_holds_until(&self.form_paint)
    }

    /// [`Self::repeat_retained`] for the last form.
    pub fn repeat_form(&self, now: f64) -> bool {
        self.repeat_retained(&self.form_paint, now)
    }

    /// Form paints run rather than reused.
    #[cfg(any(test, feature = "test-support"))]
    pub fn form_paints(&self) -> usize {
        self.form_paint.paints
    }

    /// Renders `model` with supported layout animations; returns none without its template.
    pub fn render(
        &mut self,
        model: &FormModel,
        view: &ViewState,
        frame: &mut PaintFrame<'_>,
    ) -> Result<Option<EngineFrame>, PaintError> {
        self.render_retained(false, model, view, frame)
    }

    /// [`Self::render`] that reuses the last form's paint while nothing it read changed. `reuse`
    /// is the caller's word that `frame`'s renderers draw as they did then.
    pub fn render_retained(
        &mut self,
        reuse: bool,
        model: &FormModel,
        view: &ViewState,
        frame: &mut PaintFrame<'_>,
    ) -> Result<Option<EngineFrame>, PaintError> {
        self.render_retained_with_initial_view(reuse, model, view, frame, None)
    }

    /// Optionally projects initial focus and hover from the supplied view's current animated hits.
    pub fn render_retained_with_initial_view(
        &mut self,
        reuse: bool,
        model: &FormModel,
        view: &ViewState,
        frame: &mut PaintFrame<'_>,
        initialize: Option<InitialView<'_>>,
    ) -> Result<Option<EngineFrame>, PaintError> {
        self.cancel_form_layout();
        if !self.form_current(model, view) {
            self.passes[0] += 1;
            self.cache = Some(FormCache::bind(
                &mut self.form_templates,
                self.cache.take(),
                model,
                view,
                &self.catalog,
                &self.form_context,
            ));
        }
        let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let now = frame.now;
        let text = frame.language;
        let font = frame.font.identity();
        let prepared = self
            .cache
            .as_mut()
            .and_then(|cache| cache.prepared_labels.take());
        let art = Art {
            prepared_labels: prepared.as_deref(),
            assets: &self.assets,
            set: &self.textures,
            animator: &self.animator,
            dependencies: &self.dependencies,
        };
        let (cache, passes) = (&mut self.cache, &mut self.passes[1]);
        let retained = &mut self.form_paint;
        let measure = |env: &LayoutEnv, root| MeasuredWith {
            layout: json_ui::LayoutCacheKey::new(root, px, env),
            text,
            font,
            texture_metadata: env.textures.metadata_revision(),
        };
        let mut layout = |env: &LayoutEnv, root, view: &ViewState| {
            cache
                .as_mut()?
                .layout(measure(env, root), env, root, view, passes)?
                .frame(art.animator, now, env, view)
        };
        let prepare = ScreenArt::default();
        if initialize.is_some() {
            prepare_with(
                art,
                frame,
                prepare,
                |env, root| layout(env, root, view),
                Some(&mut retained.required),
            );
        }
        let mut initial_view = None;
        let render = layout_with(art, frame, prepare, |env, root| {
            let geometry = layout(env, root, view)?;
            let Some(initialize) = initialize else {
                return Some(geometry);
            };
            let hits = art
                .animator
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .sample_hits(&geometry.hits, now, prepare.clocks, env.textures);
            let viewport = geometry.report.viewport;
            drop(geometry);
            let mut initial = view.clone();
            initialize(&hits, &mut initial, viewport);
            let render = layout(env, root, &initial);
            initial_view = Some(initial);
            render
        });
        let view = initial_view.as_ref().unwrap_or(view);
        let screen_art = ScreenArt {
            view: Some(view),
            ..ScreenArt::default()
        };
        // Only pace paint-only animations. Forms with moving hit regions keep their
        // layout samples and input timing on the same clock.
        if render.as_ref().is_some_and(|render| {
            render.hits.iter().all(|hit| {
                hit.anim
                    .as_ref()
                    .is_none_or(|anim| anim.movers.is_empty() && anim.clip_movers.is_empty())
            })
        }) && matches!(
            cache.as_ref().and_then(|cache| cache.tree.as_ref()),
            Some(FormTree::Static(_))
        ) {
            art.animator
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .hold_display_fades();
        }
        let _span = tracing::trace_span!("ui.form.paint").entered();
        let drawn = draw_laid_reusing(art, retained, reuse, screen_art, frame, render.as_deref());
        if initial_view.is_some() {
            art.animator
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .finish_hit_sample();
        }
        let drawn = drawn?;
        Ok(drawn.map(|mut drawn| {
            drawn.cancel_target = drawn.cancel_target.or_else(|| {
                let target = self.form_templates.screen_cancel(&self.catalog);
                target.map(str::to_owned)
            });
            drawn
        }))
    }
}
