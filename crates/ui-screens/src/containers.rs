//! Container screens through the engine. The personal inventory and workbench draw from the
//! vanilla crafting screens in their classic survival layout; a storage window picks its screen
//! from its container type. Slot data feeds the vanilla collections; item icons reach
//! `inventory_item_renderer` through an index into this frame's icon table, and `#hover_text`
//! feeds the tooltips.

use std::{collections::BTreeMap, sync::Arc};

use json_ui::{CollectionItem, DataSource, Scalar, ViewState, hit_test};
use protocol::NetworkItemStack;
use serde_json::Value;
use ui::IconRef;
use ui_engine::engine::layout_task::LayoutResources;
use ui_engine::engine::{
    FormEngine, ScreenArt,
    item_renderer::ItemRenderer,
    screen::{CustomRenderer, PaintError, PaintFrame},
};
use ui_engine::frame::EngineFrame;

use crate::container_actions::{InventoryCellHit, Widget};
use crate::container_data;
use crate::container_kinds::{Cell, ContainerKind};
use crate::container_source::{ContainerFrame, ContainerSource};
use crate::{book_screen, furnace_book, recipe_book};
use inventory::inventory_ledger::InventoryTarget;

/// First UI inventory slot of the personal 2x2 and the workbench 3x3 grids.
const PERSONAL_CRAFT_SLOT: u8 = 28;
const WORKBENCH_CRAFT_SLOT: u8 = 32;
mod bindings;
mod cells;
mod held_stack;
#[cfg(test)]
mod held_stack_tests;
mod pack_fallback;
#[cfg(test)]
mod pack_fallback_tests;
mod preparation;
pub mod presses;
mod storage_radio;
use held_stack::{controller_cursor, held_stack};

/// Which screen the engine drew, for mapping its cells back to ledger targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenLayout {
    /// The survival inventory (and the creative one); `book` shows the recipe book.
    Personal {
        book: bool,
    },
    Workbench {
        book: bool,
    },
    /// A chest-like storage window or a station.
    Station(&'static ContainerKind),
    /// A book reader or editor, or a lectern's book.
    Book,
}

impl ScreenLayout {
    /// The vanilla screen this layout draws and its title key.
    pub fn screen(self) -> (&'static str, &'static str) {
        match self {
            Self::Personal { .. } => ("crafting.inventory_screen", "container.crafting"),
            Self::Workbench { .. } => ("crafting.crafting_screen", "container.crafting"),
            Self::Station(kind) => (kind.screen, kind.title_key),
            Self::Book => (book_screen::SCREEN, "book.editTitle"),
        }
    }

    fn craft_slot(self) -> u8 {
        match self {
            Self::Workbench { .. } => WORKBENCH_CRAFT_SLOT,
            _ => PERSONAL_CRAFT_SLOT,
        }
    }

    /// The ledger cell or control under a point of `frame`, which this layout drew (virtual px
    /// equal GUI px).
    pub fn hit(self, frame: &EngineFrame, gui: [f32; 2]) -> Option<InventoryCellHit> {
        let region = hit_test(&frame.hits, [f64::from(gui[0]), f64::from(gui[1])])?;
        self.region_hit(region)
    }

    /// Resolves a region already verified by the frame's hit test.
    fn region_hit(self, region: &json_ui::HitRegion) -> Option<InventoryCellHit> {
        if !matches!(self, ScreenLayout::Book) && region.pressed.as_deref() == Some(CLOSE_BUTTON) {
            return Some(InventoryCellHit::Widget(Widget::Close));
        }
        let widget = || match self {
            ScreenLayout::Station(kind) => furnace_book::hit(kind.screen, region).or_else(|| {
                container_data::widget_hit(kind.screen, region).map(InventoryCellHit::Widget)
            }),
            ScreenLayout::Personal { book } | ScreenLayout::Workbench { book } => {
                recipe_book::book_hit(region, book)
            }
            ScreenLayout::Book => book_screen::book_hit(region),
        };
        if matches!(self, ScreenLayout::Book) {
            return widget();
        }
        if let ScreenLayout::Station(kind) = self
            && furnace_book::hit(kind.screen, region).is_none()
            && container_data::widget_hit(kind.screen, region).is_none()
            && let Some(radio) = storage_radio::hit(region)
        {
            return Some(InventoryCellHit::Widget(radio));
        }
        let (Some(index), Some(collection)) =
            (region.collection_index, region.collection.as_deref())
        else {
            return widget();
        };
        if let Some(player) = player_cell(collection, index) {
            return Some(player);
        }
        let small = u8::try_from(index).ok();
        Some(match collection {
            "inventory_items" | "hotbar_items" => return None,
            "armor_items" => InventoryCellHit::Armor(small?),
            "offhand_items" => InventoryCellHit::Offhand,
            "crafting_input_items" => {
                InventoryCellHit::Craft(self.craft_slot().checked_add(small?)?)
            }
            "crafting_output_items" => InventoryCellHit::CraftOutput,
            collection => match self {
                ScreenLayout::Station(kind) => match kind.cell(collection, index) {
                    Some(cell) => cell.hit(),
                    None => return widget(),
                },
                _ => return widget(),
            },
        })
    }
}

/// The player inventory slot that row `index` of the `inventory_items` or `hotbar_items` rows
/// shows; `None` for any other collection.
pub fn player_cell(collection: &str, index: usize) -> Option<InventoryCellHit> {
    let index = u8::try_from(index).ok()?;
    match collection {
        "inventory_items" => Some(InventoryCellHit::Player(index.checked_add(9)?)),
        "hotbar_items" => Some(InventoryCellHit::Player(index)),
        _ => None,
    }
}

/// The container screens' retained layout and recipe rows, carried across builds.
#[derive(Default)]
pub struct ContainerScreen {
    /// Whether to suppress the hover text, a pack's bound text included, leaving the pointer and
    /// held stack intact. None while it names a control rather than an item.
    pub hide_item_tooltip: Option<bool>,
    /// The last successful paint's item tooltip before suppression.
    pub item_tooltip: ui::mod_hud::ElementState,
    /// What `hide_item_tooltip` was when the retained paint, which may hold bound text, ran.
    painted_hide: Option<bool>,
    /// The last container screen's layout, other than the personal inventory.
    cache: Option<ScreenCache>,
    /// The personal inventory's layout, kept apart so other containers never evict it and opening
    /// it stays cheap after [`ContainerScreen::prewarm_inventory`].
    inventory: Option<ScreenCache>,
    /// Sources observed by the last closed-inventory preparation.
    prewarmed: Option<preparation::InventoryPreparation>,
    /// At most one closed-screen layout runs in the background.
    preparing: Option<preparation::PendingInventory>,
    preparation_revision: u64,
    /// A readiness update requires another texture request over the retained layout.
    refresh_artwork: bool,
    /// Screens drawn from the base catalog because the installed pack's failed.
    failed: pack_fallback::FailedScreens,
    /// Screens resolved from the catalog, for cache tests.
    resolves: usize,
    bindings: bindings::Projection,
    paint: bindings::Paint,
    pending_feedback: bool,
    /// Immutable creative rows reused across hover and scroll frames.
    book: Option<recipe_book::BookCache>,
    furnace: Option<furnace_book::FurnaceBookCache>,
}

/// What one container paint reads beyond the client's authority.
#[derive(Clone, Copy)]
pub struct ContainerInput<'a> {
    pub layout: ScreenLayout,
    /// The window's title; a custom name shows as stated.
    pub title: &'a str,
    /// Last build's frame of this screen, for this build's hover and focus.
    pub previous: Option<&'a EngineFrame>,
    /// The pointer in GUI px.
    pub pointer: Option<[f32; 2]>,
    /// Whether a controller moves the pointer, which the screen then draws itself.
    pub controller: bool,
    /// The hovered item's full tooltip (name, enchantments, lore), which replaces its bound name.
    pub tooltip: Option<&'a str>,
    /// The scene's animation clocks.
    pub clocks: &'a BTreeMap<String, f64>,
    /// Caller renderers whose pixels or side effects cannot be replayed.
    pub dynamic_renderer: fn(&str) -> bool,
    /// Icons `#item_id_aux` renderers name, from [`container_data::id_aux_icons`].
    pub id_aux: &'a [(i64, IconRef)],
}

impl ContainerScreen {
    /// Animation state of the last visible paint.
    pub fn retained_paint(&self) -> Option<&ui_engine::engine::RetainedPaint> {
        (!self.pending_feedback).then_some(&self.paint.retained)
    }

    /// Shares container data and layout preparation between prewarming and visible painting. A
    /// failed paint leaves `frame` as it was.
    fn render(
        &mut self,
        engine: &FormEngine,
        source: &dyn ContainerSource,
        items: &ContainerFrame<'_>,
        input: ContainerInput<'_>,
        frame: &mut PaintFrame<'_>,
        prepare: Option<LayoutResources>,
    ) -> Result<Option<EngineFrame>, PaintError> {
        let ContainerInput {
            layout,
            title,
            previous,
            pointer,
            controller,
            tooltip,
            clocks,
            id_aux,
            dynamic_renderer,
        } = input;
        let (reference, _) = layout.screen();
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
            frame.language,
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
        if let Some(resources) = prepare {
            self.start_preparing(
                engine,
                context,
                Arc::unwrap_or_clone(data),
                view,
                frame,
                resources,
            );
            return Ok(None);
        }
        let icons = &mut self.bindings.icons;
        let base_icons = icons.len();
        let mut overlay = held_stack(
            source.player().inventory.ledger().cursor_stack(),
            items.cursor_icon,
            items.cursor_durability,
            pointer,
            icons,
        );
        overlay.extend(pointer.filter(|_| controller).map(controller_cursor));
        // The search box, anvil name box or book field draws its caret or selection.
        let edit = screen
            .search_caret
            .or(screen.anvil_caret)
            .or(screen.cartography_caret)
            .or(screen.book.as_ref().and_then(|book| book.caret))
            .as_ref()
            .map(crate::menu_caret::feedback);
        let bounds = ui_engine::engine::PaintBounds::default();
        let hide = self.hide_item_tooltip;
        let select = |_, node: &json_ui::DrawNode| {
            matches!(&node.draw, json_ui::Draw::Custom { renderer, .. } if renderer == ui_engine::engine::tooltip::RENDERER)
                .then_some((0, hide?))
        };
        let art = ScreenArt {
            select_paint: Some(ui_engine::engine::PaintSelection {
                bounds: std::slice::from_ref(&bounds),
                select: &select,
            }),
            view: Some(&view),
            tooltip,
            pointer,
            clocks: Some(clocks),
            overlay: &overlay,
            edit,
            ..ScreenArt::default()
        };
        let mut item_renderer = ItemRenderer { icons, id_aux };
        let rollback = (frame.nodes.len(), *frame.next);
        let text = (frame.metrics.scale.get(), frame.language);
        let caller = std::mem::take(&mut frame.renderers);
        let cache = if matches!(layout, ScreenLayout::Personal { .. }) {
            &mut self.inventory
        } else {
            &mut self.cache
        };
        let catalog = self.failed.catalog(engine, reference);
        let resolved = |cache: &Option<ScreenCache>| {
            cache.as_ref().map(|cached| Arc::as_ptr(&cached.resolved))
        };
        let before = resolved(cache);

        let paints = self.paint.retained.paints;
        let baseline = engine.base_catalog();
        let drawn = {
            let mut renderers: Vec<&mut dyn CustomRenderer> = Vec::with_capacity(caller.len() + 1);
            renderers.push(&mut item_renderer);
            for renderer in caller.iter_mut() {
                renderers.push(&mut **renderer);
            }
            let mut paint_frame = frame.with_renderers(&mut renderers);
            let now = paint_frame.now;
            let draw = |env: &json_ui::LayoutEnv<'_>, root| {
                ScreenCache::render(
                    cache, catalog, baseline, reference, &context, &data, &view, root, env, text,
                )?;
                let animator = &mut engine.animator();
                cache.as_mut()?.animate(env, animator, now, Some(clocks))
            };
            let reusable = self.painted_hide == hide
                && self
                    .paint
                    .matches(&icons[..base_icons], id_aux, dynamic_renderer);
            engine.draw_retained(
                &mut self.paint.retained,
                reusable,
                art,
                &mut paint_frame,
                draw,
            )
        };
        frame.renderers = caller;
        icons.truncate(base_icons);
        let repainted = self.paint.retained.paints != paints;
        // A replayed paint draws hover text again only under the host's text or an overlay.
        if repainted || tooltip.is_some() || !overlay.is_empty() {
            let px = frame.metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
            self.item_tooltip = ui::mod_hud::ElementState::from_paint(bounds.get(), px);
            self.painted_hide = hide;
        }
        if repainted {
            self.paint
                .remember(cache.as_ref(), icons, id_aux, dynamic_renderer);
        }
        if resolved(cache) != before {
            self.resolves += 1;
        }
        if !matches!(drawn, Ok(Some(_))) {
            frame.nodes.truncate(rollback.0);
            *frame.next = rollback.1;
        } else if let Some(cached) = cache {
            self.pending_feedback =
                cached.data.is_none() || cached.binding.has_pending_visibility();
            cached.live = true;
        }
        drawn
    }

    /// Layouts the retained container screens have run.
    pub fn layouts(&self) -> usize {
        [&self.cache, &self.inventory]
            .into_iter()
            .flatten()
            .map(|cache| cache.layouts)
            .sum()
    }

    /// Controls the retained container screens' layouts placed rather than spliced unchanged
    /// from their previous layout.
    pub fn placed(&self) -> usize {
        [&self.cache, &self.inventory]
            .into_iter()
            .flatten()
            .map(|cache| cache.placed)
            .sum()
    }

    /// Screens the container paints have resolved from the catalog.
    pub fn resolves(&self) -> usize {
        self.resolves
    }

    /// Controls rebuilt over the personal inventory's retained lifetime, for work regressions.
    #[cfg(any(test, feature = "test-support"))]
    pub fn inventory_rebuilt(&self) -> usize {
        self.inventory
            .as_ref()
            .map_or(0, |cache| cache.binding.rebuilt_total())
    }
}

/// Binds a layout may run to build the grid cells it newly shows.
const GRID_PASSES: usize = 2;

/// `catalog` in `context`, answering from the screen's kept `resolutions`.
fn library<'a>(
    catalog: &'a json_ui::Catalog,
    context: &'a json_ui::Context,
    resolutions: &'a json_ui::ResolveCache,
) -> json_ui::CachedLibrary<'a> {
    json_ui::CachedLibrary {
        library: json_ui::CatalogLibrary { catalog, context },
        cache: resolutions,
    }
}

/// The last container screen's resolved tree, its binding and its layout, each
/// kept while its inputs stay the same: a hover, press or focus change only
/// filters the laid-out nodes, and a screen sitting open reuses it all.
struct ScreenCache {
    catalog: Arc<json_ui::Catalog>,
    reference: &'static str,
    context: json_ui::Context,
    resolved: Arc<json_ui::ResolvedControl>,
    /// The data `tree` or the layout's `FormRender::bound` was bound against.
    data: Option<Arc<DataSource>>,
    /// The bound tree while no layout holds it, so a relayout never clones it.
    tree: Option<json_ui::ResolvedControl>,
    /// The tree's measurements under `measured`, reused while scrolling.
    measures: json_ui::MeasureCache,
    /// Outlives `laid`, which data and texture changes drop.
    measured: Option<json_ui::LayoutCacheKey>,
    laid: Option<(ViewState, json_ui::LayoutCacheKey, Arc<json_ui::FormRender>)>,
    /// The open screen's live bindings across data refreshes.
    binding: json_ui::BindState,
    /// Preparation may refresh only until the first successful visible paint.
    live: bool,
    factory_inputs: bool,
    /// Grid and factory templates kept across binds, so their unchanged instances stand.
    resolutions: json_ui::ResolveCache,
    /// Language tables used by the retained measurements.
    language: [usize; 3],
    /// Layouts run for this screen, for cache tests.
    layouts: usize,
    /// Controls those layouts placed rather than spliced, for cache tests.
    placed: usize,
    /// Animated lengths ignored so far because they were not finite numbers.
    non_finite: u64,
}

impl ScreenCache {
    /// The tree the last bind produced, taken back from the layout that holds it. Measurements
    /// address its controls, so a copy taken from a still-shared layout starts them over.
    fn bound_tree(&mut self) -> Option<json_ui::ResolvedControl> {
        if let Some(tree) = self.tree.take() {
            return Some(tree);
        }
        let (_, _, render) = self.laid.take()?;
        Some(Arc::try_unwrap(render).map_or_else(
            |shared| {
                self.measures = json_ui::MeasureCache::default();
                shared.bound.clone()
            },
            |render| render.bound,
        ))
    }

    /// Releases texture-dependent measurements and layout while retaining the live bound tree
    /// and its text measurements.
    fn invalidate_textures(&mut self) {
        self.tree = self.bound_tree();
        if let Some(tree) = &self.tree {
            self.measures.forget_textures(tree);
        }
    }

    /// The screen just rendered under `env`, with its size and offset animations applied to layout
    /// at `now`. It lays out once more only when one changed a length.
    fn animate(
        &mut self,
        env: &json_ui::LayoutEnv,
        animator: &mut json_ui::Animator,
        now: f64,
        clocks: Option<&std::collections::BTreeMap<String, f64>>,
    ) -> Option<Arc<json_ui::FormRender>> {
        let skipped = self.non_finite;
        let changed =
            self.measures
                .sample_animations(animator, now, clocks, env, &mut self.non_finite);
        if skipped == 0 && self.non_finite > 0 {
            tracing::warn!(
                target: "json_ui",
                reference = self.reference,
                "screen animation reached a length that is not finite; keeping the last one"
            );
        }
        if changed {
            let (view, layout, _) = self.laid.as_ref()?;
            let (view, layout) = (view.clone(), *layout);
            let tree = self.bound_tree()?;
            let render =
                json_ui::render_bound_gated(tree, layout.root(), env, &view, &mut self.measures);
            self.placed += self.measures.placed();
            // Cells and scroll state an animation newly shows bind next frame.
            let grid_moved = self.binding.show_grid_cells(&render.report);
            let scrolled =
                self.binding.publish_scrolls(&render.report) && self.binding.observes_scroll();
            if grid_moved || scrolled {
                self.data = None;
            }
            self.layouts += 1;
            self.laid = Some((view, layout, Arc::new(render)));
        }
        self.laid.as_ref().map(|(_, _, render)| Arc::clone(render))
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        cache: &mut Option<Self>,
        catalog: &Arc<json_ui::Catalog>,
        baseline: &Arc<json_ui::Catalog>,
        reference: &'static str,
        context: &json_ui::Context,
        data: &DataSource,
        view: &ViewState,
        root: [f64; 2],
        env: &json_ui::LayoutEnv,
        text: (f32, [usize; 3]),
    ) -> Option<Arc<json_ui::FormRender>> {
        let same_screen = |cached: &Self| {
            Arc::ptr_eq(&cached.catalog, catalog)
                && cached.reference == reference
                && cached.context == *context
                && cached.factory_inputs == data.has_factory_inputs()
        };
        if !cache.as_ref().is_some_and(same_screen) {
            let resolved = Arc::new(json_ui::resolve_screen(reference, catalog, context)?);
            let virtualize_recipe_book = Arc::ptr_eq(catalog, baseline)
                || json_ui::screen_templates_unchanged(
                    &resolved, reference, catalog, baseline, context, data,
                );
            *cache = Some(Self {
                catalog: Arc::clone(catalog),
                reference,
                context: context.clone(),
                resolved,
                data: None,
                tree: None,
                measures: json_ui::MeasureCache::default(),
                measured: None,
                laid: None,
                binding: recipe_book::screen_binding(virtualize_recipe_book),
                live: false,
                factory_inputs: data.has_factory_inputs(),
                resolutions: json_ui::ResolveCache::default(),
                language: text.1,
                layouts: 0,
                placed: 0,
                non_finite: 0,
            });
        }
        let cached = cache.as_mut()?;
        let layout = json_ui::LayoutCacheKey::new(root, text.0, env);
        let text_changed = cached.language != text.1;
        let layout_changed = cached.measured.replace(layout) != Some(layout);
        if text_changed {
            cached.language = text.1;
        }
        if text_changed || layout_changed {
            cached.measures = json_ui::MeasureCache::default();
        }
        let fresh = |(laid_view, laid_layout, _): &(ViewState, json_ui::LayoutCacheKey, _)| {
            !text_changed && laid_view.scroll == view.scroll && *laid_layout == layout
        };
        // The first visible frame uses the prepared initial result. Its pending scroll
        // feedback applies after painting, just as it does for a freshly opened screen.
        let prepared = !cached.live
            && cached.binding.input_matches(data)
            && cached.laid.as_ref().is_some_and(fresh);
        if cached.data.as_deref() != Some(data) && !prepared {
            // Preparation starts no live lifetime. Changed first-open inputs read fresh once
            // and visibility bindings; equal inputs already have exactly that initial result.
            if !cached.live {
                cached.binding.restart(data);
            }
            let data = Arc::new(data.clone());
            // A refresh rebuilds only the controls it changed and keeps their measurements, so
            // moving one item or switching a tab no longer rebinds and remeasures the screen.
            match cached.bound_tree() {
                Some(mut tree) => {
                    json_ui::rebind_screen(
                        &cached.resolved,
                        &library(&cached.catalog, &cached.context, &cached.resolutions),
                        &data,
                        &mut cached.binding,
                        &mut tree,
                        &mut cached.measures,
                    );
                    cached.tree = Some(tree);
                }
                None => {
                    cached.tree = Some(json_ui::bind_screen_incremental(
                        &cached.resolved,
                        &library(&cached.catalog, &cached.context, &cached.resolutions),
                        &data,
                        &mut cached.binding,
                    ));
                    cached.measures = json_ui::MeasureCache::default();
                }
            }
            cached.data = Some(data);
            cached.laid = None;
        }
        // Hover, press and focus only filter the gated nodes; scroll lays out again. A data
        // change lays out again but splices the subtrees it left unchanged.
        if !cached.laid.as_ref().is_some_and(fresh) {
            let tree = cached.bound_tree()?;
            let mut render =
                json_ui::render_bound_gated(tree, root, env, view, &mut cached.measures);
            cached.placed += cached.measures.placed();
            // Long grids build only the cells around those in view: bind what this layout
            // newly shows and lay out again, before anything draws.
            for _ in 0..GRID_PASSES {
                let Some(data) = cached
                    .data
                    .clone()
                    .filter(|_| cached.binding.show_grid_cells(&render.report))
                else {
                    break;
                };
                let mut tree = render.bound;
                json_ui::rebind_screen(
                    &cached.resolved,
                    &library(&cached.catalog, &cached.context, &cached.resolutions),
                    &data,
                    &mut cached.binding,
                    &mut tree,
                    &mut cached.measures,
                );
                render = json_ui::render_bound_gated(tree, root, env, view, &mut cached.measures);
                cached.placed += cached.measures.placed();
            }
            // Scroll views publish their end state; views reading it rebind next frame.
            if cached.binding.publish_scrolls(&render.report) && cached.binding.observes_scroll() {
                cached.data = None;
            }
            cached.layouts += 1;
            cached.laid = Some((view.clone(), layout, Arc::new(render)));
        }
        cached
            .laid
            .as_ref()
            .map(|(_, _, render)| Arc::clone(render))
    }
}

/// A stack's hover text as retail 1.26.70 binds it: `§o` for a custom name, a colour code, the
/// name and `§r`, then each lore line after `\n§5§o`, then `§r§r`. Server packs read lore out of
/// this text and slice it by byte offset, so the codes count.
pub(crate) fn hover_text(
    names: &std::collections::HashMap<(i32, u32), Arc<str>>,
    stack: &NetworkItemStack,
) -> String {
    let custom = protocol::item_custom_name(&stack.extra_data);
    let italic = if custom.is_some() { "§o" } else { "" };
    let name = custom.or_else(|| names.get(&(stack.network_id, stack.metadata)).cloned());
    let display = protocol::item_display(&stack.extra_data);
    if name.is_none() && display.lore.is_empty() {
        return String::new();
    }
    let color = if protocol::item_has_enchantment_list(&stack.extra_data) {
        "§b"
    } else {
        "§f"
    };
    let mut text = format!("{italic}{color}{}§r", name.as_deref().unwrap_or_default());
    for line in display.lore.iter() {
        // A label lays out no more than this, so later lines could never show.
        if text.len() >= ui::UiLimits::MAX_LAYOUT_TEXT_BYTES {
            break;
        }
        text.push_str("\n§5§o");
        text.push_str(line);
    }
    text.push_str("§r§r");
    text
}

/// Builds collections with one icon-table entry per cell, keeping later bindings stable.
struct Cells<'a> {
    names: &'a std::collections::HashMap<(i32, u32), Arc<str>>,
    facts: &'a inventory::SessionItemFacts,
    icons: &'a mut Vec<IconRef>,
}

impl Cells<'_> {
    /// Empty cells reserve their index so later slots keep the same bindings.
    fn reserve_icon(&mut self, icon: Option<IconRef>) {
        self.icons.push(icon.unwrap_or(IconRef {
            color_mask: None,
            page: 0,
            uv: [0; 4],
            glint: false,
        }));
    }

    fn cell(
        &mut self,
        stack: Option<&NetworkItemStack>,
        icon: Option<IconRef>,
        durability: Option<f32>,
    ) -> CollectionItem {
        let index = self.icons.len();
        self.reserve_icon(icon);
        let mut item =
            CollectionItem::default().with("#item_renderer_data", Scalar::Json(Value::Null));
        if stack.is_some() && icon.is_some() {
            item = item.with("#item_renderer_data", Scalar::Num(index as f64));
        }
        let count = stack.map_or(0, |stack| stack.count);
        let hover = stack.map_or_else(String::new, |stack| hover_text(self.names, stack));
        let trim_material = stack
            .and_then(|stack| protocol::item_trim(&stack.extra_data))
            .map_or_else(String::new, |trim| trim.material.to_string());
        item.with(
            "#inventory_stack_count",
            Scalar::Text(if count > 1 {
                count.to_string()
            } else {
                String::new()
            }),
        )
        .with("#hover_text", Scalar::Text(hover))
        // The text as the item carries it, a material nobody knows included.
        .with("#armor_trim_material", Scalar::Text(trim_material))
        .with(
            "#item_id_aux",
            Scalar::Int(i64::from(
                stack.map_or(-1, |stack| self.facts.id_aux(stack)),
            )),
        )
        .with("#is_selected_slot", Scalar::Bool(false))
        // The classic cell art; the controller always answers the background.
        .with("#container_item_background", Scalar::Int(0))
        .with("#container_item_modifier", Scalar::Int(0))
        .with(
            "#item_durability_visible",
            Scalar::Bool(durability.is_some()),
        )
        .with("#item_durability_total_amount", Scalar::Num(1000.0))
        .with(
            "#item_durability_current_amount",
            Scalar::Num(f64::from(durability.unwrap_or(1.0)) * 1000.0),
        )
    }
}

/// A recipe-book ghost: the missing item on the red cell art.
fn ghost_cell(item: CollectionItem) -> CollectionItem {
    item.with(
        "#container_item_background",
        Scalar::Int(GHOST_CELL_BACKGROUND),
    )
}

/// `#container_item_background` for a cell the selected recipe still needs.
const GHOST_CELL_BACKGROUND: i64 = 3;

/// The player's main inventory (slots 9 to 35) and hotbar as vanilla's `inventory_items` and
/// `hotbar_items` rows, reserving an icon entry even for empty cells.
pub fn player_rows(
    player_runtime: &player_state::PlayerState,
    frame: &ContainerFrame<'_>,
    icons: &mut Vec<IconRef>,
) -> [Vec<CollectionItem>; 2] {
    let mut cells = Cells {
        names: frame.item_names,
        facts: player_runtime.inventory.ledger().item_facts(),
        icons,
    };
    player_slots(player_runtime, frame, |stack, icon, bar| {
        cells.cell(stack, icon, bar)
    })
}

/// The main and hotbar rows in their stable icon-table order.
fn player_slots<T>(
    player: &player_state::PlayerState,
    frame: &ContainerFrame<'_>,
    mut make: impl FnMut(Option<&NetworkItemStack>, Option<IconRef>, Option<f32>) -> T,
) -> [Vec<T>; 2] {
    let ledger = player.inventory.ledger();
    [9..36, 0..9].map(|range| {
        range
            .map(|index| {
                let bar = if index < 9 {
                    frame.hotbar_durability[index]
                } else {
                    frame.player_durability[index]
                };
                make(
                    ledger.displayed_stack(index as u8),
                    frame.inventory_icons[index],
                    bar,
                )
            })
            .collect()
    })
}

/// The bindings `layout` reads; icons the cells name append to `icons`.
pub fn screen_data(
    source: &dyn ContainerSource,
    frame: &ContainerFrame<'_>,
    layout: ScreenLayout,
    title: &str,
    icons: &mut Vec<IconRef>,
    caches: (
        &mut Option<recipe_book::BookCache>,
        &mut Option<furnace_book::FurnaceBookCache>,
    ),
) -> DataSource {
    bindings::Rows::default().build(source, frame, layout, title, icons, caches)
}

#[cfg(test)]
mod auto_place_tests;
#[cfg(test)]
mod crafting_grid_tests;
#[cfg(test)]
mod empty_cells_tests;
#[cfg(test)]
mod press_drop_tests;
#[cfg(test)]
mod station_output_tests;
#[cfg(test)]
mod storage_radio_tests;

/// The stack, icon, and durability a station cell shows.
fn station_cell<'a>(
    player_runtime: &'a player_state::PlayerState,
    frame: &ContainerFrame<'a>,
    cell: Cell,
) -> (Option<&'a NetworkItemStack>, Option<IconRef>, Option<f32>) {
    let ledger = player_runtime.inventory.ledger();
    match cell {
        Cell::Storage(slot) => {
            let index = usize::from(slot);
            (
                ledger.furnace_visual_stack(slot),
                frame.storage_icons.get(index).copied().flatten(),
                frame.storage_durability.get(index).copied().flatten(),
            )
        }
        Cell::Ui(slot) => {
            let index = usize::from(slot);
            (
                ledger.target_stack(InventoryTarget::Craft(slot)),
                frame.ui_icons.get(index).copied().flatten(),
                frame.ui_durability.get(index).copied().flatten(),
            )
        }
        Cell::Output => {
            if matches!(
                ledger.window_kind(),
                Some(protocol::WindowKind::Trade { .. } | protocol::WindowKind::Cartography)
            ) {
                return frame.recipe_output.map_or((None, None, None), |output| {
                    (Some(&output.stack), output.icon, output.durability)
                });
            }
            let index = usize::from(protocol::CREATED_OUTPUT_SLOT);
            match (ledger.created_output_stack(), frame.recipe_output) {
                // Station predictions fill the result until the server states one.
                (None, Some(output))
                    if matches!(
                        ledger.window_kind(),
                        Some(
                            protocol::WindowKind::Anvil
                                | protocol::WindowKind::Grindstone
                                | protocol::WindowKind::Smithing
                        )
                    ) =>
                {
                    (Some(&output.stack), output.icon, output.durability)
                }
                (stack, _) => (
                    stack,
                    frame.ui_icons.get(index).copied().flatten(),
                    frame.ui_durability.get(index).copied().flatten(),
                ),
            }
        }
    }
}

/// The button the pack's close (X) controls press, as `$close_button_to_button_id`.
const CLOSE_BUTTON: &str = "button.menu_exit";

/// Context flags (`$container_size` and `$container_rows_1..6`) that `virtual_container_screen`
/// reads to size its desktop panel and grid. Every row flag is set explicitly because an unset
/// `$flag` is truthy in JSON-UI `requires` blocks.
fn virtual_container_context(mut context: json_ui::Context, slots: usize) -> json_ui::Context {
    use json_ui::vanilla::Variable;
    const ROW_FLAGS: [Variable; 6] = [
        Variable::ContainerRows1,
        Variable::ContainerRows2,
        Variable::ContainerRows3,
        Variable::ContainerRows4,
        Variable::ContainerRows5,
        Variable::ContainerRows6,
    ];
    let slots = slots.clamp(1, protocol::MAX_VIRTUAL_CONTAINER_SLOTS);
    let rows = slots.div_ceil(9).clamp(1, ROW_FLAGS.len());
    context = context.with_var(Variable::ContainerSize.key(), Value::from(slots));
    for (index, variable) in ROW_FLAGS.iter().enumerate() {
        context = context.with_flag(variable.key(), index + 1 == rows);
    }
    context
}

/// The classic survival layout on desktop: no recipe book, no creative tabs.
fn survival_globals(data: &mut DataSource, title: &str) {
    for (name, value) in [
        ("#is_survival_layout", true),
        ("#is_recipe_book_layout", false),
        ("#is_creative_mode", false),
        ("#is_creative_layout", false),
        ("#is_creative_layout_button_visible", false),
        ("#is_left_tab_inventory", true),
        ("#needs_crafting_table", false),
        ("#show_persistent_bundle_hover_text", true),
        ("#gamepad_helper_visible", false),
        // Desktop screens show their close (X) button; it presses `CLOSE_BUTTON`.
        ("#close_button_visible", true),
        ("#filtering_enabled", false),
    ] {
        data.set_global(name, Scalar::Bool(value));
    }
    data.set_global("#crafting_label_text", Scalar::Text(title.to_owned()));
}

#[cfg(test)]
#[path = "containers/texture_metadata_tests.rs"]
mod texture_metadata_tests;

#[cfg(test)]
mod review_tests;
