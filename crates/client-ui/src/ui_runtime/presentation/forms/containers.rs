//! Projects the client's inventory authority and frame into the container screens: which screen
//! the open window draws, its title and tooltip, and the cells its hits address.

use std::{any::Any, sync::Arc};

use protocol::{ScreenRecipe, WindowKind};
use ui::{IconRef, UiNode};
use ui_engine::engine::screen::{CustomRenderer, PaintFrame};
use ui_engine::frame::EngineFrame;
use ui_engine::text_metrics::TextMetrics;
use ui_screens::container_actions::InventoryCellHit;
use ui_screens::container_data::id_aux_icons;
use ui_screens::container_kinds::{mount_kind, storage_kind, window_kind};
use ui_screens::container_source::{
    AnvilCost, BookView, ContainerFrame, ContainerSource, NameSources, ScreenView,
};
use ui_screens::containers::{ContainerInput, ScreenLayout};
use ui_screens::furnace_book::Entries;
use ui_screens::recipe_book::BookEntry;

use super::super::{HudFrame, UiPresentationRuntime};
use super::preview_renderer::PreviewRenderer;
use crate::ui_runtime::{
    UiRuntime, inventory_actions::recipe_book_entries,
    presentation::inventory_pointer::InventoryScreen,
};
use assets::entity::mount::MountEquipment;

/// The client's authority as the container screens read it.
pub(crate) struct ContainerAuthority<'a> {
    player: &'a player_state::PlayerState,
    runtime: &'a UiRuntime,
    screen: ScreenView<'a>,
}

impl<'a> ContainerAuthority<'a> {
    pub(crate) fn new(player: &'a player_state::PlayerState, runtime: &'a UiRuntime) -> Self {
        let state = runtime.screen_state();
        let screen = ScreenView {
            mount_equipment: state.mount_equipment,
            mount_chest: state.mount_chest,
            anvil_name: &state.anvil_name,
            anvil_caret: None,
            cartography_name: &state.cartography_name,
            cartography_caret: None,
            anvil_cost: if runtime
                .inventory_ledger(player)
                .created_output_stack()
                .is_some()
            {
                None
            } else {
                runtime.anvil_preview(player).map(|preview| AnvilCost {
                    levels: preview.outcome.cost,
                    too_expensive: preview.outcome.too_expensive,
                    affordable: runtime.anvil_affordable(player, &preview),
                })
            },
            recipe_choice: state.recipe_choice,
            beacon: state.beacon,
            beacon_level: state.beacon_level,
            loom_pattern: state.loom_pattern.as_deref(),
            crafter_disabled: std::array::from_fn(|slot| state.crafter.is_disabled(slot as u8)),
            crafter_powered: state.crafter.powered,
            furnace_book_open: runtime
                .furnace_options(player)
                .is_some_and(|options| options.layout == protocol::FurnaceLayout::RecipeBook),
            furnace_tab: runtime
                .furnace_options(player)
                .map(|options| options.left_tab.index()),
            inventory: runtime.inventory_controller(player).unwrap_or_else(|| {
                inventory::InventoryController::new(
                    Default::default(),
                    inventory::InventoryContext::Personal,
                    false,
                )
            }),
            creative_expanded: &state.creative_expanded,
            search: &state.search,
            search_caret: None,
            container_scroll: &state.container_scroll,
            storage_radios: &state.storage_radios,
            text_focused: state.text_focused(),
            book: state.book.as_ref().map(|book| BookView {
                pages: &book.pages,
                page: book.page,
                spread: book.spread(),
                editable: book.editable,
                signing: book.signing,
                title: &book.title,
                author: &book.author,
                editing: book.editing,
                caret: None,
            }),
        };
        Self {
            player,
            runtime,
            screen,
        }
    }
}

impl ContainerAuthority<'_> {
    /// Shows the focused search box's, anvil name box's or book field's caret, `shown` by its
    /// blink.
    fn show_caret(&mut self, shown: impl FnOnce(u64) -> bool) {
        let state = self.runtime.screen_state();
        let Some(caret) = state.field_caret() else {
            return;
        };
        let caret = launcher::menu::MenuCaret {
            byte: caret.byte,
            selection: caret.selection,
            revision: caret.revision,
            shown: shown(caret.revision),
        };
        if let Some(book) = self.screen.book.as_mut() {
            book.caret = Some(caret);
        } else if state.anvil_focused {
            self.screen.anvil_caret = Some(caret);
        } else if state.cartography_focused {
            self.screen.cartography_caret = Some(caret);
        } else {
            self.screen.search_caret = Some(caret);
        }
    }
}

impl ContainerSource for ContainerAuthority<'_> {
    fn player(&self) -> &player_state::PlayerState {
        self.player
    }

    fn screen(&self) -> &ScreenView<'_> {
        &self.screen
    }

    fn translation(&self, key: &str) -> Option<Arc<str>> {
        self.runtime.translation(key)
    }

    fn experience_level(&self) -> u32 {
        self.runtime.hud().experience().map_or(0, |xp| xp.level)
    }

    fn enchantment_name(&self, id: i16, level: u8) -> String {
        super::super::inventory_tooltip::enchantment_name(self.runtime, id, level)
    }

    fn recipe_filtering(&self) -> bool {
        self.runtime.recipe_filtering(self.player)
    }

    fn item_name_generation(&self) -> u64 {
        self.runtime.item_name_generation()
    }

    fn book_entries(&self) -> Vec<BookEntry<'_>> {
        recipe_book_entries(self.player, self.runtime)
    }

    fn furnace_entries(&self) -> Entries<'_> {
        super::furnace_book::entries(self.player, self.runtime)
    }

    fn furnace_projection(&self) -> Arc<[usize]> {
        super::furnace_book::projection(self.player, self.runtime)
    }

    fn furnace_category(&self, recipe: &ScreenRecipe) -> u8 {
        super::furnace_book::category(self.player, self.runtime, recipe)
    }

    fn name_sources(&self) -> NameSources {
        NameSources {
            components: self
                .runtime
                .session
                .session_items
                .clone()
                .map(|items| items as Arc<dyn Any + Send + Sync>),
            lang: self.runtime.lang_catalog.clone(),
        }
    }
}

/// The frame's icons, durabilities and names as the container screens borrow them.
pub(crate) fn container_frame(frame: &HudFrame) -> ContainerFrame<'_> {
    ContainerFrame {
        item_names: &frame.item_names,
        inventory_icons: &frame.inventory_icons.0,
        player_durability: &frame.durability.player,
        hotbar_durability: &frame.hotbar_durability,
        storage_icons: &frame.storage_icons.0,
        storage_durability: &frame.durability.storage,
        ui_icons: &frame.window_icons.ui,
        ui_durability: &frame.durability.ui,
        crafting: &frame.crafting,
        armor_icons: &frame.armor_icons,
        armor_durability: &frame.armor_durability,
        offhand_icon: frame.offhand_icon,
        offhand_durability: frame.offhand_durability,
        cursor_icon: frame.cursor_icon,
        cursor_durability: frame.cursor_durability,
        recipe_icons: &frame.window_icons.recipe,
        recipe_output: frame.window_icons.recipe_output.as_ref(),
        book_entries: &frame.window_icons.book_entries,
        furnace_entries: &frame.window_icons.furnace_entries,
    }
}

/// The engine screen the open inventory or window draws; `block_entity` is the open block
/// entity's NBT `id`, which picks the chest variant.
pub(super) fn screen_layout(
    player_runtime: &player_state::PlayerState,
    runtime: &UiRuntime,
    block_entity: Option<&str>,
) -> Option<ScreenLayout> {
    let book = super::recipe_book::recipe_book_shown(player_runtime, runtime);
    Some(match InventoryScreen::of_runtime(player_runtime, runtime) {
        InventoryScreen::Personal | InventoryScreen::Creative => ScreenLayout::Personal { book },
        InventoryScreen::Workbench => ScreenLayout::Workbench { book },
        InventoryScreen::Storage(slots) => ScreenLayout::Station(storage_kind(slots, block_entity)),
        InventoryScreen::Window(WindowKind::Horse(equipment), _) => ScreenLayout::Station(
            mount_kind(runtime.screen_state().mount_equipment, equipment),
        ),
        InventoryScreen::Window(kind, _) => ScreenLayout::Station(window_kind(kind)?),
        InventoryScreen::Book => ScreenLayout::Book,
    })
}

/// The vanilla screen the open inventory or container draws, including the storage variant
/// (barrel, shulker box, ender chest) its retained block entity selects.
pub fn container_screen_reference(
    player_runtime: &player_state::PlayerState,
    runtime: &UiRuntime,
) -> Option<&'static str> {
    let block_entity = runtime
        .session
        .storage_block
        .as_ref()
        .filter(|(position, _)| {
            runtime.inventory_ledger(player_runtime).window_position() == Some(*position)
        })
        .map(|(_, id)| &**id);
    screen_layout(player_runtime, runtime, block_entity).map(|layout| layout.screen().0)
}

/// The player's main inventory and hotbar rows, as the container screens bind them.
pub(super) fn player_rows(
    player_runtime: &player_state::PlayerState,
    frame: &HudFrame,
    icons: &mut Vec<IconRef>,
) -> [Vec<json_ui::CollectionItem>; 2] {
    ui_screens::containers::player_rows(player_runtime, &container_frame(frame), icons)
}

/// The beacon pyramid level under `position`: how many full layers of base blocks, up to four,
/// sit directly beneath it. `beacon_base` answers `None` for an unreadable cell, and the level
/// is `None` when such a cell decides it.
pub fn beacon_pyramid_level(
    position: [i32; 3],
    beacon_base: impl Fn([i32; 3]) -> Option<bool>,
) -> Option<u8> {
    let [x, y, z] = position;
    for layer in 1..=4 {
        let cells = (-layer..=layer)
            .flat_map(|dx| (-layer..=layer).map(move |dz| [x + dx, y - layer, z + dz]));
        let mut unknown = false;
        for cell in cells {
            match beacon_base(cell) {
                Some(true) => {}
                // Every lower layer is complete, so a known gap settles the level.
                Some(false) => return u8::try_from(layer - 1).ok(),
                None => unknown = true,
            }
        }
        if unknown {
            return None;
        }
    }
    Some(4)
}

/// Refreshes mount equipment and chest limits for the currently open window.
pub fn observe_mount_window(
    player_runtime: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    world: client_world::ui_read::InventoryUi<'_>,
) -> bool {
    let ledger = runtime.inventory_ledger(player_runtime);
    let Some(WindowKind::Horse(rules)) = ledger.window_kind() else {
        return false;
    };
    let actor_id = ledger.window_actor();
    let actor = actor_id.and_then(|unique| world.container_actor(unique));
    let identifier = actor.and_then(|actor| match &actor.kind {
        protocol::ActorKind::Entity { identifier } => Some(identifier.clone()),
        protocol::ActorKind::Player { .. } => None,
    });
    let equipment = actor_id.map_or(MountEquipment::Unresolved, |unique| {
        world.actor_mount_equipment(unique)
    });
    let chest = actor.map(|actor| actor.mount_chest_slots(rules.slots()));
    let screen = runtime.screen_state_mut();
    let changed = screen.mount_identifier != identifier
        || screen.mount_equipment != equipment
        || screen.mount_chest != chest;
    screen.mount_identifier = identifier;
    screen.mount_equipment = equipment;
    screen.mount_chest = chest;
    changed
}

/// Returns whether the open station or mount supplied new screen state.
pub fn observe_station_block(
    player_runtime: &player_state::PlayerState,
    runtime: &mut UiRuntime,
    world: Option<client_world::ui_read::InventoryUi<'_>>,
    station_triggered: impl FnOnce([i32; 3]) -> Option<bool>,
    beacon_level: impl FnOnce([i32; 3]) -> Option<u8>,
    now_millis: u64,
) -> bool {
    let ledger = runtime.inventory_ledger(player_runtime);
    let (Some(kind), Some(position), Some(world)) =
        (ledger.window_kind(), ledger.window_position(), world)
    else {
        return false;
    };
    if matches!(kind, WindowKind::Horse(_)) {
        return observe_mount_window(player_runtime, runtime, world);
    }
    let nbt = world.block_entity_compound(position.into());
    let integer = |key: &str| nbt.as_ref().and_then(|nbt| nbt.integer(key));
    match kind {
        // The level is not part of the beacon's block data; it comes from the blocks below.
        WindowKind::Beacon => {
            let level = beacon_level(position)
                .or_else(|| integer("Levels").and_then(|levels| u8::try_from(levels).ok()));
            std::mem::replace(&mut runtime.screen_state_mut().beacon_level, level) != level
        }
        WindowKind::Crafter => {
            let disabled = integer("disabled_slots").map_or(0, |mask| mask as u16);
            let powered = station_triggered(position);
            let crafter = &mut runtime.screen_state_mut().crafter;
            let previous = crafter.clone();
            crafter.observe(disabled, powered, now_millis);
            *crafter != previous
        }
        _ => false,
    }
}

impl UiPresentationRuntime {
    /// Draws the open inventory or container.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::ui_runtime::presentation) fn append_container_scene(
        &mut self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        size: [f32; 2],
    ) {
        let previous = self.projections.previous_container.take();
        if !runtime.inventory_open() {
            return;
        }
        let block_entity = self.hud.hud_frame.window_text.block_entity.as_deref();
        let Some(layout) = screen_layout(player_runtime, runtime, block_entity) else {
            return;
        };
        self.projections.container = self
            .render_container(
                player_runtime,
                runtime,
                layout,
                previous.as_ref().map(|(frame, _)| frame),
                nodes,
                next,
                metrics,
                size,
                false,
            )
            .map(|frame| (frame, layout));
    }

    /// Prepares the closed inventory's resolution, layout and textures without painting it or
    /// applying live bindings before the first open.
    pub(in crate::ui_runtime::presentation) fn prewarm_engine_inventory(
        &mut self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        metrics: TextMetrics,
        size: [f32; 2],
    ) {
        if runtime.inventory_open() {
            return;
        }
        let Some(renderer) = self.engine.as_deref() else {
            return;
        };
        let source = ContainerAuthority::new(player_runtime, runtime);
        if !self.screens.containers.prewarm_inventory(
            renderer,
            &source,
            self.hud
                .inventory_preparation_revision
                .load(std::sync::atomic::Ordering::Relaxed),
        ) {
            return;
        }
        let book = super::recipe_book::recipe_book_shown(player_runtime, runtime);
        let layout = ScreenLayout::Personal { book };
        // The scene policy reads the open screen's flags from the engine's own resolved roots.
        renderer.scene_settings(layout.screen().0, renderer.context());
        let (mut nodes, mut next) = (Vec::new(), 0);
        let _ = self.render_container(
            player_runtime,
            runtime,
            layout,
            None,
            &mut nodes,
            &mut next,
            metrics,
            size,
            true,
        );
        self.projections.preparing_inventory = self.engine_inventory_preparation_pending();
    }

    /// Requests closed-screen artwork only when its retained preparation sources changed.
    pub(in crate::ui_runtime::presentation) fn inventory_preparation_needed(
        &self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
    ) -> bool {
        if runtime.inventory_open() {
            return false;
        }
        let Some(engine) = self.engine.as_deref() else {
            return false;
        };
        self.screens.containers.needs_inventory_preparation(
            engine,
            &ContainerAuthority::new(player, runtime),
            self.hud
                .inventory_preparation_revision
                .load(std::sync::atomic::Ordering::Relaxed),
        )
    }

    /// Prepares or paints `layout`; only a visible paint publishes frame geometry.
    #[allow(clippy::too_many_arguments)]
    fn render_container(
        &mut self,
        player_runtime: &player_state::PlayerState,
        runtime: &UiRuntime,
        layout: ScreenLayout,
        previous: Option<&EngineFrame>,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        [width, height]: [f32; 2],
        prepare: bool,
    ) -> Option<EngineFrame> {
        let window_text = &self.hud.hud_frame.window_text;
        let renderer = self.engine.as_deref()?;
        let (_, title_key) = layout.screen();
        // A mount's screen is titled with its own entity name.
        let mount_key = runtime
            .screen_state()
            .mount_identifier
            .as_deref()
            .and_then(|id| id.strip_prefix("minecraft:"))
            .map(|name| format!("entity.{name}.name"));
        let title_key = mount_key.as_deref().unwrap_or(title_key);
        // A custom name shows as stated, else the block's own title.
        let title = window_text.custom_title.clone().unwrap_or_else(|| {
            runtime
                .translation(title_key)
                .map_or_else(|| title_key.to_owned(), |title| title.to_string())
        });
        let mut source = ContainerAuthority::new(player_runtime, runtime);
        if !prepare {
            let blink = &mut self.screens.container_caret;
            source.show_caret(|revision| blink.tracked(revision, &self.time.clock));
        }
        let items = container_frame(&self.hud.hud_frame);
        let id_aux = id_aux_icons(&source, &items, |id| self.item_icon(id, 0));
        // The hovered item's full tooltip (name, enchantments, lore) replaces its
        // bound name, so hovering changes no data.
        let item_hovered = runtime
            .screen_state()
            .hover
            .is_some_and(|hit| hit.is_item_cell());
        let tooltip = item_hovered
            .then(|| tooltip_text(&window_text.tooltip))
            .flatten();
        let preview_view = std::cell::Cell::new(None);
        let preview_control = std::cell::Cell::new(None);
        let mut preview = PreviewRenderer {
            pair: self.live_pair_bounds(),
            preview: self.hud.hud_frame.player_preview,
            view: Some(&preview_view),
            control: Some(&preview_control),
            rotation: runtime.screen_state().doll_turn,
        };
        let mut renderers: [&mut dyn CustomRenderer; 1] = [&mut preview];
        let translate = |key: &str| runtime.translation(key);
        let time = self.time.clock.engine();
        let mut paint_frame = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics,
            solid_page: self.images.solid_texture_page,
            safe_area: self.safe_area,
            content: [width, height],
            translate: &translate,
            language: runtime.text_generation(),
            now: time.seconds(),
            nodes,
            next,
            renderers: &mut renderers,
        };
        let input = ContainerInput {
            layout,
            title: &title,
            previous,
            pointer: runtime.inventory_pointer_gui(),
            controller: runtime.screen_state().controller.position().is_some(),
            tooltip: tooltip.as_deref(),
            bundle: window_text.bundle.as_ref().filter(|_| item_hovered),
            clocks: &self.time.scene_clock,
            dynamic_renderer: PreviewRenderer::handles,
            id_aux: &id_aux,
        };
        let element = ui::mod_hud::VanillaElement::ItemTooltips;
        // The hover text over a tab or button names no item.
        self.screens.containers.hide_item_tooltip = runtime
            .screen_state()
            .hover
            .is_none_or(|hit| hit.is_item_cell())
            .then(|| self.screens.mod_ui.hidden_hud_elements().contains(element));
        let drawn = if prepare {
            let translator = runtime.translator();
            let resources = ui_engine::engine::layout_task::LayoutResources {
                font: Arc::clone(&self.text.font),
                layouts: ui::TextLayoutCache::new(
                    super::super::TEXT_CACHE_ENTRIES,
                    super::super::TEXT_CACHE_BYTES,
                ),
                translate: Arc::new(move |key| translator.lookup(key)),
            };
            self.screens.containers.prepare(
                renderer,
                &source,
                &items,
                input,
                &mut paint_frame,
                resources,
            );
            None
        } else {
            self.screens
                .containers
                .paint(renderer, &source, &items, input, &mut paint_frame)
        };
        if drawn.is_some() {
            self.hud.hud_elements.states[element.index()] = self.screens.containers.item_tooltip;
        }
        if prepare {
            time.holds_until(Some(f64::INFINITY));
        } else if let (Some(old), Some(new)) = (previous, &drawn)
            && old.hits == new.hits
            && old.scale == new.scale
            && old.origin == new.origin
        {
            time.holds_until(
                self.screens
                    .containers
                    .retained_paint()
                    .and_then(|paint| renderer.retained_holds_until(paint)),
            );
        }
        if let Some(request) = preview_view.get() {
            self.preview.player_preview_view =
                self.preview.screen_turn.view(request, &self.time.clock);
        }
        self.projections.container_doll = preview_control.get().map(|control| {
            let (min, max) = (control.bounds.min(), control.bounds.max());
            [min.x(), min.y(), max.x(), max.y()].map(|edge| f64::from(edge / control.gui_pixel))
        });
        drawn
    }

    /// Screens the container paints have resolved, for cache tests.
    #[cfg(test)]
    pub fn engine_container_resolves(&self) -> usize {
        self.screens.containers.resolves()
    }

    /// Layouts the current container screen has run, for cache tests.
    #[cfg(test)]
    pub fn engine_container_layouts(&self) -> usize {
        self.screens.containers.layouts()
    }

    /// Controls the current container screen's layouts placed rather than spliced, for cache
    /// tests.
    #[cfg(test)]
    pub fn engine_container_placed(&self) -> usize {
        self.screens.containers.placed()
    }

    /// Controls rebuilt over the personal inventory's retained lifetime, for work regressions.
    #[cfg(test)]
    pub fn engine_inventory_rebuilt(&self) -> usize {
        self.screens.containers.inventory_rebuilt()
    }

    /// Keeps projected slot inputs until a pending or ready inventory has actually painted.
    pub(in crate::ui_runtime::presentation) fn inventory_inputs_needed(
        &self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
    ) -> bool {
        self.inventory_preparation_needed(player, runtime)
            || self.screens.containers.retains_prepared_inventory_inputs()
    }

    /// Whether the closed inventory still owns unfinished preparation work, which only builds
    /// service.
    pub(in crate::ui_runtime::presentation) fn engine_inventory_preparation_pending(&self) -> bool {
        self.screens.containers.inventory_preparation_pending()
    }

    /// The container frame the last build drew, if any.
    pub fn engine_container_frame(&self) -> Option<&EngineFrame> {
        self.projections.container.as_ref().map(|(frame, _)| frame)
    }

    /// The drawn frame paired with the layout that resolves its collection rows.
    pub fn engine_container_projection(&self) -> Option<(&EngineFrame, ScreenLayout)> {
        self.projections
            .container
            .as_ref()
            .map(|(frame, layout)| (frame, *layout))
    }

    /// The layout the open container's text field last painted with, for stepping its caret.
    pub fn container_edit_layout(&self) -> Option<&ui::TextLayout> {
        self.engine_container_frame()?.edit_layout()
    }

    /// The ledger cell under a container-screen point (virtual px equal GUI px).
    pub fn engine_container_hit(&self, gui: [f32; 2]) -> Option<InventoryCellHit> {
        let (frame, layout) = self.projections.container.as_ref()?;
        layout.hit(frame, gui)
    }

    /// The cells the drawn container screen shows, each with a point a press there reaches.
    pub fn engine_container_cells(&self) -> Vec<(InventoryCellHit, [f32; 2])> {
        let Some((frame, layout)) = self.projections.container.as_ref() else {
            return Vec::new();
        };
        let (hits, cells) = self
            .projections
            .container_cells
            .get_or_init(|| (frame.hits.clone(), layout.cells(frame)));
        if std::sync::Arc::ptr_eq(hits, &frame.hits) {
            cells.clone()
        } else {
            layout.cells(frame)
        }
    }

    /// The item tabs the engine-drawn container screen shows and lets a press open.
    pub fn engine_container_tabs(&self) -> impl Iterator<Item = u8> {
        self.engine_container_frame()
            .into_iter()
            .flat_map(|frame| frame.hits.iter())
            .filter(|region| region.enabled)
            .filter_map(ui_screens::recipe_book::item_tab)
    }

    /// Whether a press at `gui` takes hold of the open container's doll: on the control tracking
    /// its gesture, or on the doll itself where none does.
    pub fn container_doll_at(&self, gui: [f32; 2]) -> bool {
        let (Some([left, top, right, bottom]), Some((frame, _))) =
            (self.projections.container_doll, &self.projections.container)
        else {
            return false;
        };
        let point = gui.map(f64::from);
        let mut tracked = frame
            .hits
            .iter()
            .filter(|region| region.enabled && region.widget.gesture.is_some())
            .peekable();
        if tracked.peek().is_some() {
            return tracked.any(|region| region.contains(point));
        }
        (left..right).contains(&point[0]) && (top..bottom).contains(&point[1])
    }

    /// The press sound the pack declares on the enabled container-screen control under a point.
    pub fn engine_container_press_sound(&self, gui: [f32; 2]) -> Option<&json_ui::ControlSound> {
        let (frame, _) = self.projections.container.as_ref()?;
        json_ui::hit_test(&frame.hits, [f64::from(gui[0]), f64::from(gui[1])])?
            .sound
            .as_ref()
    }
}

/// Tooltip lines as one `#hover_text`, each coloured by its format code.
pub(in crate::ui_runtime::presentation) fn tooltip_text(
    lines: &[crate::ui_runtime::presentation::hud_layout::TooltipLine],
) -> Option<String> {
    (!lines.is_empty()).then(|| {
        lines
            .iter()
            .map(|line| {
                let rgb = [line.color[0], line.color[1], line.color[2]];
                let descriptor = ui::FORMATTING_COLORS
                    .iter()
                    .find(|entry| entry.name.is_some() && entry.fallback_rgb == rgb);
                // Each TooltipLine was independently styled. Reset before its
                // prefix so a custom name's bold/italic/color cannot leak.
                match descriptor {
                    Some(entry) => format!("§r§{}{}", entry.code, line.text),
                    None => format!("§r{}", line.text),
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    })
}

#[cfg(test)]
mod tooltip_tests;

#[cfg(test)]
mod book_order_tests;

#[cfg(test)]
mod beacon_level_tests;
