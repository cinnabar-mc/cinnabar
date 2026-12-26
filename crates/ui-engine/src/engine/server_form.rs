//! Server-form binding, current layout geometry and painting share one cached owner.

use std::sync::{Arc, Mutex};

use json_ui::{
    BoundTree, Catalog, FormModel, FormRender, FormTemplates, GeometryLayout, InputMode, LaidTree,
    LayoutEnv, ViewState, form_template,
};

use super::{
    Art, FormEngine, ScreenArt,
    render::draw_reusing,
    screen::{PaintError, PaintFrame},
};
use crate::frame::EngineFrame;
use ui::FONT_DESIGN_PIXEL_TEXELS;

/// Live bindings and the matching layout for one form template.
pub struct FormCache {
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

impl FormEngine {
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
        let current = self.cache.as_ref().is_some_and(|cache| {
            cache.model == *model
                && cache.components.same_bindings(&view.components)
                && Arc::ptr_eq(&cache.catalog, &self.catalog)
        });
        if !current {
            self.passes[0] += 1;
            let components = &view.components;
            let previous = self.cache.take().filter(|cache| {
                Arc::ptr_eq(&cache.catalog, &self.catalog)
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
            let tree = self
                .form_templates
                .bind_incremental(
                    model,
                    &self.catalog,
                    &self.form_context,
                    components,
                    &mut binding,
                    bound,
                )
                .map(|bound| FormTree::Bound(Box::new(bound)));
            self.cache = Some(FormCache {
                components: components.clone(),
                model: model.clone(),
                catalog: Arc::clone(&self.catalog),
                binding,
                tree,
                laid,
            });
        }
        let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let now = frame.now;
        let text = frame.language;
        let font = frame.font.identity();
        let art = Art {
            assets: &self.assets,
            set: &self.textures,
            animator: &self.animator,
            dependencies: &self.dependencies,
        };
        let (cache, passes) = (&mut self.cache, &mut self.passes[1]);
        let retained = &mut self.form_paint;
        let screen_art = ScreenArt {
            view: Some(view),
            ..ScreenArt::default()
        };
        let drawn = draw_reusing(art, retained, reuse, screen_art, frame, move |env, root| {
            let cache = cache.as_mut()?;
            let measured = MeasuredWith {
                layout: json_ui::LayoutCacheKey::new(root, px, env),
                text,
                font,
                texture_metadata: env.textures.metadata_revision(),
            };
            let rebound = matches!(cache.tree, Some(FormTree::Bound(_)));
            let last = cache.laid.take_if(|laid| {
                let same = match cache.tree.as_ref() {
                    Some(FormTree::Static(tree)) => tree.render().same_layout(&laid.view, view),
                    _ => laid.view.same_layout(view),
                };
                rebound || laid.measured != measured || !same
            });
            if cache.laid.is_none() {
                let measures = last.is_some_and(|last| last.measured == measured);
                let tree = match cache.tree.take()? {
                    // Its next sample lays it out for the new view over what it measured.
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
                cache.tree = Some(tree);
                cache.laid = Some(LaidInputs {
                    view: view.clone(),
                    measured,
                });
            }
            cache.tree.as_mut()?.frame(art.animator, now, env, view)
        })?;
        Ok(drawn.map(|mut drawn| {
            drawn.cancel_target = drawn.cancel_target.or_else(|| {
                let target = self.form_templates.screen_cancel(&self.catalog);
                target.map(str::to_owned)
            });
            drawn
        }))
    }
}
