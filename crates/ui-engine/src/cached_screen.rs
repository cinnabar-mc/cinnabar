//! A screen bound and laid out once per model: its resolved tree is kept per catalog and its
//! layout until the data, view, viewport, physical pixel grid, language or texture metadata change.

use std::{collections::BTreeMap, sync::Arc};

use json_ui::{
    Animator, BindState, CachedLibrary, Catalog, CatalogLibrary, Context, DataSource, FormRender,
    LayoutCacheKey, ResolveCache, ResolvedControl, ViewState, bind_incremental, rebind,
    render_bound_cached, render_bound_interactive, resolve_with_limits,
};

/// One screen's resolved tree per catalog and its last layout per model.
#[derive(Default)]
pub struct CachedScreen {
    resolved: Option<ResolvedScreen>,
    /// Factory and grid resolutions for the resolved catalog, kept across binds.
    library: ResolveCache,
    /// The screen's live bindings across data refreshes.
    binding: BindState,
    /// Keeps the live bindings, and what they latched, when only the context or catalog changes.
    /// For contexts that place controls without changing their property bags or bindings; a new
    /// catalog keeps only the controls it declares as before.
    pub keeps_bindings: bool,
    /// Rewrites the screen's tree each time it is resolved or taken prepared; a prepared tree is
    /// shared, so changing one copies it. The registry's own hooks reach only the screens the
    /// engine renders itself.
    pub tree_hook: Option<fn(&mut Arc<ResolvedControl>)>,
    /// Fixed native grids retain their admission settings when the catalog changes.
    virtual_grids: BTreeMap<String, usize>,
    laid: Option<Laid>,
    gated: bool,
    measures: json_ui::MeasureCache,
    /// Layout passes run after binding or display inputs change, for work regressions.
    pub passes: usize,
    /// Animated lengths ignored so far because they were not finite numbers.
    non_finite: u64,
    /// Screens resolved on the frame rather than found prepared.
    #[cfg(any(test, feature = "test-support"))]
    pub resolves: usize,
}

struct ResolvedScreen {
    reference: String,
    catalog: Arc<Catalog>,
    context: Context,
    tree: Option<Arc<ResolvedControl>>,
}

struct Laid {
    reference: String,
    catalog: Arc<Catalog>,
    data: Arc<DataSource>,
    view: ViewState,
    layout: LayoutCacheKey,
    language: [usize; 3],
    /// The metadata revision laid out under; `None` once told that textures changed.
    texture_metadata: Option<u64>,
    /// An animation brought grid cells into view that the next bind must build.
    grid_moved: bool,
    render: FormRender,
    shown: std::sync::OnceLock<Vec<json_ui::DrawNode>>,
}

impl Laid {
    /// Keep inspection of the visible controls in step with a reused layout.
    fn update_view(&mut self, view: &ViewState) {
        if self.view != *view {
            self.shown.take();
            self.view.clone_from(view);
        }
    }

    /// Gated draws can change without layout unless the state also changes hit regions.
    fn matches_view(&self, view: &ViewState, gated: bool) -> bool {
        self.render.same_layout(&self.view, view)
            && ((self.view.hovered == view.hovered
                && self.view.pressed == view.pressed
                && self.view.focused == view.focused
                && self.view.focus_memory.held == view.focus_memory.held)
                || (gated && self.render.same_hit_state(&self.view, view)))
    }
}

impl CachedScreen {
    /// Pending binding and grid feedback requires another layout even with unchanged inputs.
    pub fn needs_feedback(&self) -> bool {
        self.binding.has_pending_visibility()
            || self.laid.as_ref().is_some_and(|laid| laid.grid_moved)
    }

    /// Gate visual state at paint time while keeping the current view's hit regions.
    pub fn gate_interaction(&mut self) {
        if !self.gated {
            self.gated = true;
            self.laid = None;
        }
    }

    /// Restricts binding and factory prototype resolution, invalidating old layout.
    pub fn with_node_limit(mut self, limit: usize) -> Self {
        self.binding = self.binding.with_node_limit(limit);
        self.library = self.library.with_node_limit(self.binding.node_limit());
        self.laid = None;
        self.measures = json_ui::MeasureCache::default();
        self
    }

    /// Opts one admitted native grid into bounded tile creation before its first bind.
    pub fn virtualize_clipped_grid(&mut self, collection: &str, initial: usize) {
        if self.virtual_grids.get(collection) == Some(&initial) {
            return;
        }
        self.virtual_grids.insert(collection.to_owned(), initial);
        self.binding.virtualize_clipped_grid(collection, initial);
    }
    /// Starts from a worker-resolved root belonging to this exact catalog and context.
    pub fn from_resolved(
        reference: &str,
        catalog: Arc<Catalog>,
        context: Context,
        tree: Arc<ResolvedControl>,
    ) -> Self {
        Self {
            resolved: Some(ResolvedScreen {
                reference: reference.to_owned(),
                catalog,
                context,
                tree: Some(tree),
            }),
            ..Self::default()
        }
    }

    /// Starts the live bindings afresh, as creating the screen again would.
    pub fn restart_bindings(&mut self) {
        self.binding = BindState::new().with_node_limit(self.binding.node_limit());
        for (name, initial) in &self.virtual_grids {
            self.binding.virtualize_clipped_grid(name, *initial);
        }
        self.laid = None;
    }

    /// Texture metadata participates in layout, including tiled sprite sizes. The next render
    /// lays sprites out again, keeping the bound tree and its text measurements.
    pub fn invalidate_textures(&mut self) {
        if let Some(laid) = &mut self.laid {
            laid.texture_metadata = None;
        }
    }

    /// Whether the last resolution found no root for this catalog and context.
    /// A layout still binding its grid is not a missing root.
    pub fn missing_root(&self) -> bool {
        self.resolved
            .as_ref()
            .is_some_and(|screen| screen.tree.is_none())
    }

    /// Whether the bound HUD has content for an extension to accompany.
    pub fn has_visible_content(&self) -> bool {
        self.laid.as_ref().is_some_and(|laid| {
            laid.render
                .nodes
                .iter()
                .any(|node| node.alpha > 0.0 && node.shown(&laid.view))
        })
    }

    /// The laid-out screen for `data`, rebinding only when an input changed.
    pub fn render(
        &mut self,
        reference: &str,
        catalog: &Arc<Catalog>,
        context: &Context,
        data: Arc<DataSource>,
        at: ([f64; 2], f32, [usize; 3]),
        env: &json_ui::LayoutEnv,
    ) -> Option<&FormRender> {
        self.render_shared_with(
            reference,
            catalog,
            context,
            data,
            at,
            env,
            &ViewState::default(),
        )
    }

    /// [`Self::render`] under the caller's pointer, focus and scroll state.
    #[allow(clippy::too_many_arguments)]
    pub fn render_with(
        &mut self,
        reference: &str,
        catalog: &Arc<Catalog>,
        context: &Context,
        data: DataSource,
        (root, px, language): ([f64; 2], f32, [usize; 3]),
        env: &json_ui::LayoutEnv,
        view: &ViewState,
    ) -> Option<&FormRender> {
        self.render_shared_with(
            reference,
            catalog,
            context,
            Arc::new(data),
            (root, px, language),
            env,
            view,
        )
    }

    /// Reuse a controller revision without cloning or comparing all its bags.
    #[allow(clippy::too_many_arguments)]
    pub fn render_shared_with(
        &mut self,
        reference: &str,
        catalog: &Arc<Catalog>,
        context: &Context,
        data: Arc<DataSource>,
        (root, px, language): ([f64; 2], f32, [usize; 3]),
        env: &json_ui::LayoutEnv,
        view: &ViewState,
    ) -> Option<&FormRender> {
        let texture_metadata = Some(env.textures.metadata_revision());
        let layout = LayoutCacheKey::new(root, px, env);
        let fresh = self.laid.as_ref().is_some_and(|laid| {
            !self.binding.has_pending_visibility()
                && !laid.grid_moved
                && laid.reference == reference
                && Arc::ptr_eq(&laid.catalog, catalog)
                && laid.layout == layout
                && laid.language == language
                && laid.texture_metadata == texture_metadata
                && self
                    .resolved
                    .as_ref()
                    .is_some_and(|resolved| resolved.context == *context)
                && (Arc::ptr_eq(&laid.data, &data) || laid.data == data)
                && laid.matches_view(view, self.gated)
        });
        if fresh && self.gated {
            self.laid.as_mut()?.update_view(view);
        }
        if !fresh {
            let current = self.resolved.as_ref().is_some_and(|resolved| {
                resolved.reference == reference
                    && Arc::ptr_eq(&resolved.catalog, catalog)
                    && resolved.context == *context
            });
            if !current {
                let found = crate::prepared::find(catalog, reference, context);
                let mut tree = found.unwrap_or_else(|| {
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        self.resolves += 1;
                    }
                    resolve_with_limits(
                        catalog,
                        reference,
                        context,
                        usize::MAX,
                        self.binding.node_limit(),
                    )
                    .control
                    .map(Arc::new)
                });
                if let (Some(hook), Some(tree)) = (self.tree_hook, &mut tree) {
                    hook(tree);
                }
                let kept_catalog = self
                    .resolved
                    .as_ref()
                    .filter(|resolved| self.keeps_bindings && resolved.reference == reference)
                    .map(|resolved| Arc::ptr_eq(&resolved.catalog, catalog));
                match kept_catalog {
                    Some(true) => {}
                    Some(false) => self.binding.reload(),
                    None => self.restart_bindings(),
                }
                self.resolved = Some(ResolvedScreen {
                    reference: reference.to_owned(),
                    catalog: Arc::clone(catalog),
                    context: context.clone(),
                    tree,
                });
                self.library = ResolveCache::default().with_node_limit(self.binding.node_limit());
            }
            let tree = self.resolved.as_ref()?.tree.as_ref()?;
            let library = CachedLibrary {
                library: CatalogLibrary { catalog, context },
                cache: &self.library,
            };
            let previous = self.laid.take().filter(|_| current);
            let bound = match previous {
                Some(mut laid) => {
                    let same_measures = laid.layout == layout && laid.language == language;
                    let same_textures = laid.texture_metadata == texture_metadata;
                    let same_frame = same_measures && same_textures;
                    let same_view = laid.matches_view(view, self.gated);
                    let mut bound = laid.render.bound;
                    if !same_measures {
                        self.measures = json_ui::MeasureCache::default();
                    } else if !same_textures {
                        self.measures.forget_textures(&bound);
                    }
                    let changed = rebind(
                        tree,
                        &data,
                        &library,
                        &mut self.binding,
                        &mut bound,
                        &mut self.measures,
                    );
                    if !changed && same_frame && same_view {
                        laid.render.bound = bound;
                        laid.update_view(view);
                        laid.data = data;
                        laid.grid_moved = false;
                        self.laid = Some(laid);
                        return self.laid.as_ref().map(|laid| &laid.render);
                    }
                    bound
                }
                None => {
                    self.measures = json_ui::MeasureCache::default();
                    bind_incremental(tree, &data, &library, &mut self.binding)
                }
            };
            self.passes += 1;
            let layout_screen = if self.gated {
                render_bound_interactive
            } else {
                render_bound_cached
            };
            let mut render = layout_screen(bound, root, env, view, &mut self.measures);
            let mut grid_passes = 0;
            while self.binding.show_grid_cells(&render.report) {
                if grid_passes == 3 {
                    return None;
                }
                grid_passes += 1;
                let mut bound = render.bound;
                rebind(
                    tree,
                    &data,
                    &library,
                    &mut self.binding,
                    &mut bound,
                    &mut self.measures,
                );
                render = layout_screen(bound, root, env, view, &mut self.measures);
                self.passes += 1;
            }
            self.laid = Some(Laid {
                shown: Default::default(),
                reference: reference.to_owned(),
                catalog: Arc::clone(catalog),
                render,
                data,
                view: view.clone(),
                layout,
                language,
                texture_metadata,
                grid_moved: false,
            });
        }
        self.laid.as_ref().map(|laid| &laid.render)
    }

    /// The screen just rendered under `env`, with its size and offset animations applied to
    /// layout at `now`. It lays out once more only when one changed a length. A screen whose
    /// owner never calls this moves those controls at paint, without their siblings.
    pub fn animate(
        &mut self,
        env: &json_ui::LayoutEnv,
        animator: &mut Animator,
        now: f64,
        clocks: Option<&BTreeMap<String, f64>>,
    ) -> Option<&FormRender> {
        let Laid {
            reference, view, ..
        } = self.laid.as_ref()?;
        let skipped = self.non_finite;
        let changed =
            self.measures
                .sample_animations(animator, now, clocks, env, view, &mut self.non_finite);
        if skipped == 0 && self.non_finite > 0 {
            tracing::warn!(
                target: "json_ui",
                reference,
                "screen animation reached a length that is not finite; keeping the last one"
            );
        }
        if changed {
            // The old output is dropped here, so the new layout takes it over without a copy.
            let Laid {
                reference,
                catalog,
                data,
                view,
                layout,
                language,
                texture_metadata,
                render: FormRender { bound, .. },
                ..
            } = self.laid.take()?;
            let layout_screen = if self.gated {
                render_bound_interactive
            } else {
                render_bound_cached
            };
            let render = layout_screen(bound, layout.root(), env, &view, &mut self.measures);
            self.passes += 1;
            let grid_moved = self.binding.show_grid_cells(&render.report);
            self.laid = Some(Laid {
                shown: Default::default(),
                reference,
                catalog,
                data,
                view,
                layout,
                language,
                texture_metadata,
                grid_moved,
                render,
            });
        }
        self.laid.as_ref().map(|laid| &laid.render)
    }
}

#[cfg(test)]
mod tests;

impl CachedScreen {
    /// The current state's draws for inspection. Painting reads the gated layout directly.
    pub fn shown_nodes(&self) -> &[json_ui::DrawNode] {
        let Some(laid) = self.laid.as_ref().filter(|_| self.gated) else {
            return self.nodes();
        };
        laid.shown.get_or_init(|| {
            laid.render
                .nodes
                .iter()
                .filter(|node| node.shown(&laid.view))
                .cloned()
                .collect()
        })
    }

    /// A rebind may change the sources of a draw without changing its pixels.
    pub fn binding_generation(&self) -> u64 {
        self.binding.generation()
    }

    /// Labels drawing the current channel, in paint order.
    pub fn hud_text_draws(&self, kind: json_ui::HudText, current: &str) -> Vec<usize> {
        self.binding.hud_text_draws(self.nodes(), kind, current)
    }

    /// The channel texts the current labels hold, including any kept past a newer request.
    pub fn hud_texts(&self, kind: json_ui::HudText) -> Vec<Arc<str>> {
        self.binding.hud_texts(kind)
    }

    /// Indices in the current draw list paired with the boss rows they show.
    pub fn boss_bar_draws(&self) -> Vec<(usize, usize)> {
        self.binding.boss_bar_draws(self.nodes())
    }

    /// Read a draw from this layout only when its state gates permit painting.
    pub fn shown_draw(&self, index: usize) -> Option<&json_ui::DrawNode> {
        let laid = self.laid.as_ref()?;
        let node = laid.render.nodes.get(index)?;
        (!self.gated || node.shown(&laid.view)).then_some(node)
    }

    /// Identity for projections of the current draw list. Keep only a weak reference.
    pub fn shared_nodes(&self) -> Option<&Arc<[json_ui::DrawNode]>> {
        self.laid.as_ref().map(|laid| &laid.render.nodes)
    }

    /// The last laid-out draw nodes, in virtual px.
    pub fn nodes(&self) -> &[json_ui::DrawNode] {
        self.laid
            .as_ref()
            .map_or(&[], |laid| laid.render.nodes.as_ref())
    }
}
