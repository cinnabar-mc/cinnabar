//! Server-form binding, current layout geometry and painting share one cached owner.

use std::sync::{Arc, Mutex};

use json_ui::{
    BoundTree, FormModel, FormRender, FormTemplates, GeometryLayout, InputMode, LaidTree,
    LayoutEnv, ViewState, bind_form_over,
};

use super::{
    Art, FormCache, FormEngine, ScreenArt,
    render::render_with,
    screen::{PaintError, PaintFrame},
};
use crate::frame::EngineFrame;
use ui::FONT_DESIGN_PIXEL_TEXELS;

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
    /// Unsupported components retain their original paint-time lifecycle.
    Static(Box<LaidTree>),
    Geometry(Box<GeometryForm>),
}

/// A form whose automatic entrances change its layout.
pub(super) struct GeometryForm {
    /// The tree as bound; `layout` animates its own copy.
    bound: BoundTree,
    pub(super) layout: GeometryLayout,
}

impl FormTree {
    /// Selects automatic entrances while other programs keep their paint lifecycle.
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

    /// Publishes the current form's paint and input geometry; only automatic entrances pre-sample.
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

    /// Renders `model` with supported layout animations; returns none without its template.
    pub fn render(
        &mut self,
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
            self.cache = Some(FormCache {
                components: components.clone(),
                model: model.clone(),
                catalog: Arc::clone(&self.catalog),
                tree: bind_form_over(
                    model,
                    &self.catalog,
                    &self.form_context,
                    components,
                    &mut self.form_templates,
                )
                .map(|bound| FormTree::Bound(Box::new(BoundTree::new(bound)))),
                laid: None,
            });
        }
        let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let now = frame.now;
        let text = frame.language;
        let font = frame.font.identity();
        let texture_metadata = self.textures.metadata_revision();
        let art = Art {
            assets: &self.assets,
            set: &self.textures,
            animator: &self.animator,
            dependencies: &self.dependencies,
        };
        let (cache, passes) = (&mut self.cache, &mut self.passes[1]);
        let screen_art = ScreenArt {
            view: Some(view),
            ..ScreenArt::default()
        };
        let drawn = render_with(art, frame, screen_art, move |env, root| {
            let cache = cache.as_mut()?;
            let measured = MeasuredWith {
                layout: json_ui::LayoutCacheKey::new(root, px, env),
                text,
                font,
                texture_metadata,
            };
            let last = cache
                .laid
                .take_if(|laid| laid.measured != measured || !laid.view.same_layout(view));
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
