//! Detached first layout for a newly opened window.
use super::*;
use std::task::Poll;
use ui_engine::engine::layout_task::LayoutTask;

pub(super) struct Pending {
    catalog: Arc<json_ui::Catalog>,
    layout: ScreenLayout,
    resolved: bool,
    task: LayoutTask<Option<ScreenCache>>,
}

impl ContainerScreen {
    /// Projects identical controller, focus and scroll inputs for worker and live layout.
    pub(super) fn layout_inputs(
        &mut self,
        engine: &FormEngine,
        source: &dyn ContainerSource,
        items: &ContainerFrame<'_>,
        input: ContainerInput<'_>,
        language: [usize; 3],
    ) -> (json_ui::Context, Arc<DataSource>, ViewState) {
        let ContainerInput {
            layout,
            title,
            previous,
            pointer,
            ..
        } = input;
        let mut context = engine
            .context()
            .clone()
            .with_var("container_title", Value::String(title.to_owned()))
            .with_flag("localize_title", false);
        match layout {
            ScreenLayout::Station(kind) => {
                for flag in kind.flags {
                    context = context.with_flag(flag, true);
                }
                if source.player().inventory.ledger().window_kind()
                    == Some(protocol::WindowKind::VirtualContainer)
                {
                    context = virtual_container_context(
                        context,
                        source
                            .player()
                            .inventory
                            .ledger()
                            .storage_slot_count()
                            .unwrap_or(1),
                    );
                }
                if furnace_book::active(source.player()) {
                    context = furnace_book::context(context);
                }
            }
            ScreenLayout::Book => context = book_screen::context(context),
            _ => context = recipe_book::context(context),
        }
        let mut data = self.bindings.project(
            source,
            items,
            input,
            language,
            (&mut self.book, &mut self.furnace),
        );
        let screen = source.screen();
        if let Some(frame) = previous.filter(|_| !screen.storage_radios.is_empty()) {
            storage_radio::select(Arc::make_mut(&mut data), &frame.hits, screen.storage_radios);
        }
        let view = ViewState {
            hovered: previous
                .zip(pointer)
                .and_then(|(frame, point)| {
                    hit_test(&frame.hits, [f64::from(point[0]), f64::from(point[1])])
                })
                .map(|region| region.key.clone()),
            // The anvil's name, the search field or the book page shows focused
            // while it takes typing.
            focused: match (previous, &screen.book) {
                (Some(frame), Some(book)) => book_screen::focused(&frame.hits, book),
                _ => previous
                    .filter(|_| screen.text_focused)
                    .and_then(|frame| {
                        frame
                            .hits
                            .iter()
                            .find(|region| region.kind == json_ui::HitKind::EditBox)
                    })
                    .map(|region| region.key.clone()),
            },
            scroll: screen.container_scroll.clone(),
            ..ViewState::default()
        };

        (context, data, view)
    }

    /// Releases uninstalled work when its window closes or texture sources change.
    pub fn cancel_opening(&mut self) {
        self.opening = None;
    }

    /// Polls the first layout. Live paint checks the current data, view and measurements
    /// before reuse and handles pack fallback if the worker failed.
    pub fn opening_pending(
        &mut self,
        engine: &FormEngine,
        source: &dyn ContainerSource,
        items: &ContainerFrame<'_>,
        input: ContainerInput<'_>,
        frame: &PaintFrame<'_>,
        resources: impl FnOnce() -> LayoutResources,
    ) -> bool {
        let layout = input.layout;
        let personal = matches!(layout, ScreenLayout::Personal { .. });
        if personal && self.collect_preparation(engine, false).is_pending() {
            return true;
        }
        let reference = layout.screen().0;
        let catalog = self.failed.catalog(engine, reference);
        if let Some(mut pending) = self.opening.take()
            && pending.layout == layout
            && Arc::ptr_eq(&pending.catalog, catalog)
        {
            match pending.task.poll(engine) {
                Poll::Pending => {
                    self.opening = Some(pending);
                    return true;
                }
                Poll::Ready(result) => {
                    let slot = if personal {
                        &mut self.inventory
                    } else {
                        &mut self.cache
                    };
                    *slot = result.flatten();
                    self.resolves += usize::from(pending.resolved && slot.is_some());
                    return false;
                }
            }
        }
        let (context, data, view) =
            self.layout_inputs(engine, source, items, input, frame.language);
        let slot = if personal {
            &mut self.inventory
        } else {
            &mut self.cache
        };
        let compatible = slot.as_ref().is_some_and(|cache| {
            Arc::ptr_eq(&cache.catalog, catalog)
                && cache.reference == reference
                && cache.context == context
                && cache.factory_inputs == data.has_factory_inputs()
        });
        if compatible
            && slot
                .as_ref()
                .is_some_and(|cache| cache.binding.input_matches(&data))
        {
            return false;
        }
        let previous = if compatible { slot.take() } else { None };
        let baseline = Arc::clone(engine.base_catalog());
        let worker_catalog = Arc::clone(catalog);
        let resolved = self
            .templates
            .iter()
            .find(|t| {
                t.reference == reference && t.context == context && Arc::ptr_eq(&t.catalog, catalog)
            })
            .map(|t| Arc::clone(&t.resolved));
        let text = (frame.metrics.scale.get(), frame.language);
        self.opening = LayoutTask::spawn_measured(
            resources(),
            frame.metrics,
            frame.content,
            engine.textures.metadata_revision(),
            move |env, root, measure| {
                let mut cache = previous.or_else(|| {
                    resolved.map(|resolved| {
                        ScreenCache::from_template(
                            &worker_catalog,
                            &baseline,
                            reference,
                            &context,
                            &data,
                            text.1,
                            resolved,
                        )
                    })
                });
                let render = ScreenCache::render(
                    &mut cache,
                    &worker_catalog,
                    &baseline,
                    reference,
                    &context,
                    &data,
                    &view,
                    root,
                    env,
                    text,
                )?;
                cache.as_mut()?.prepared_labels =
                    Some(Box::new(measure.prepare_labels(&render.nodes, &view)));
                cache
            },
        )
        .map(|task| Pending {
            catalog: Arc::clone(catalog),
            layout,
            resolved: !compatible,
            task,
        });
        self.opening.is_some()
    }
}

pub(super) struct Template {
    catalog: Arc<json_ui::Catalog>,
    context: json_ui::Context,
    reference: &'static str,
    resolved: Arc<json_ui::ResolvedControl>,
}

impl ScreenCache {
    /// Starts fresh binding state for the actual slot data even when the definition was warmed.
    pub(super) fn from_template(
        catalog: &Arc<json_ui::Catalog>,
        baseline: &Arc<json_ui::Catalog>,
        reference: &'static str,
        context: &json_ui::Context,
        data: &DataSource,
        language: [usize; 3],
        resolved: Arc<json_ui::ResolvedControl>,
    ) -> Self {
        let virtualize_recipe_book = Arc::ptr_eq(catalog, baseline)
            || json_ui::screen_templates_unchanged(
                &resolved, reference, catalog, baseline, context, data,
            );
        Self {
            catalog: Arc::clone(catalog),
            reference,
            context: context.clone(),
            resolved,
            prepared_labels: None,
            data: None,
            tree: None,
            measures: json_ui::MeasureCache::default(),
            measured: None,
            laid: None,
            binding: recipe_book::screen_binding(virtualize_recipe_book),
            live: false,
            factory_inputs: data.has_factory_inputs(),
            resolutions: json_ui::ResolveCache::default(),
            language,
            layouts: 0,
            placed: 0,
            non_finite: 0,
        }
    }
}

impl ContainerScreen {
    /// Captures only the default chest contexts. Custom titles resolve against their own variables.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn chest_templates(
        &self,
        engine: &FormEngine,
        source: &dyn ContainerSource,
    ) -> impl FnOnce() -> Vec<Template> + Send + 'static + use<> {
        let inputs = crate::container_kinds::chest_kinds().map(|kind| {
            let title = source
                .translation(kind.title_key)
                .map_or_else(|| kind.title_key.to_owned(), |s| s.to_string());
            let context = engine
                .context()
                .clone()
                .with_var("container_title", Value::String(title))
                .with_flag("localize_title", false);
            let catalog = Arc::clone(self.failed.catalog(engine, kind.screen));
            let known = self
                .templates
                .iter()
                .find(|t| {
                    t.context == context
                        && t.reference == kind.screen
                        && Arc::ptr_eq(&catalog, &t.catalog)
                })
                .map(|t| Arc::clone(&t.resolved));
            (kind.screen, context, catalog, known)
        });
        move || {
            inputs
                .into_iter()
                .filter_map(|(reference, context, catalog, known)| {
                    let resolved = known.or_else(|| {
                        json_ui::resolve_screen(reference, &catalog, &context).map(Arc::new)
                    })?;
                    Some(Template {
                        reference,
                        context,
                        catalog,
                        resolved,
                    })
                })
                .collect()
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
impl ContainerScreen {
    /// Drains a station job deterministically for comparison with synchronous paint.
    pub(super) fn finish_station(&mut self, engine: &FormEngine) {
        self.cache = Some(
            self.opening
                .take()
                .unwrap()
                .task
                .finish(engine)
                .unwrap()
                .unwrap(),
        );
    }
}
