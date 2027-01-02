//! Container data and icon slots retained separately from the pointer and held stack.

use super::cell_data::ghost_cell;
use super::*;
use protocol::WindowKind;

const TOGGLABLE_SLOT_KEY: &str = "gui.togglable_slot";
const CELL: &str = "textures/ui/cell_image";

/// Station art and controller answers that can change independently of a slot's stack.
#[derive(PartialEq)]
enum Decoration {
    Plain,
    Valid(bool),
    Toggle(std::sync::Arc<str>),
    Bottle,
    Fuel,
    Loom,
}

impl Decoration {
    /// Resolves the station-specific part of the cell key before building its bag.
    fn of(source: &dyn ContainerSource, collection: &str, empty: bool) -> Self {
        let ledger = source.player().inventory.ledger();
        if let Some(valid) = crate::trading::slot_valid(ledger, collection) {
            return Self::Valid(valid);
        }
        match collection {
            "container_items" if ledger.window_kind() == Some(WindowKind::Crafter) && empty => {
                Self::Toggle(
                    source
                        .translation(TOGGLABLE_SLOT_KEY)
                        .unwrap_or_else(|| TOGGLABLE_SLOT_KEY.into()),
                )
            }
            "brewing_result_items" => Self::Bottle,
            "brewing_fuel_item" => Self::Fuel,
            "loom_input_items" | "loom_dye_items" | "loom_material_items" => Self::Loom,
            _ => Self::Plain,
        }
    }

    /// Adds only the fields the station's template reads.
    fn apply(&self, item: CollectionItem, empty: bool) -> CollectionItem {
        match self {
            Self::Valid(valid) => item.with(
                json_ui::vanilla::Binding::ItemValid.as_str(),
                Scalar::Bool(*valid),
            ),
            Self::Toggle(text) => item.with("#hover_text", Scalar::Text(text.to_string())),
            Self::Bottle => item.with("#empty_bottle_image_visible", Scalar::Bool(empty)),
            Self::Fuel => item.with("#empty_fuel_image_visible", Scalar::Bool(empty)),
            Self::Loom => item.with("#empty_image_visible", Scalar::Bool(empty)).with(
                "#container_cell_background_texture",
                Scalar::Text(CELL.to_owned()),
            ),
            Self::Plain => item,
        }
    }
}

#[derive(PartialEq)]
enum Style {
    Plain,
    Armor,
    Offhand,
    Ghost,
    Station(Decoration),
}

struct Slot {
    stack: Option<NetworkItemStack>,
    name: Option<Arc<str>>,
    armour: bool,
    icon_index: Option<usize>,
    durability: Option<f32>,
    style: Style,
    item: Arc<CollectionItem>,
}

#[derive(Default)]
pub(super) struct Rows {
    slots: Vec<Slot>,
    next: usize,
    #[cfg(test)]
    built: usize,
    #[cfg(test)]
    hovers: usize,
}

impl Rows {
    /// Only an icon's presence and index enter the bag. Artwork itself belongs to paint.
    fn cell(
        &mut self,
        cells: &mut Cells<'_>,
        stack: Option<&NetworkItemStack>,
        icon: Option<IconRef>,
        durability: Option<f32>,
        style: Style,
    ) -> Arc<CollectionItem> {
        let index = self.next;
        self.next += 1;
        let name = stack.and_then(|stack| cells.names.get(&(stack.network_id, stack.metadata)));
        let armour = stack.is_some_and(|stack| cells.facts.humanoid_armour(stack.network_id));
        let icon_index = stack.and(icon).map(|_| cells.icons.len());
        if let Some(old) = self.slots.get(index)
            && old.stack.as_ref() == stack
            && old.name.as_ref() == name
            && old.armour == armour
            && old.icon_index == icon_index
            && old.durability == durability
            && old.style == style
        {
            cells.reserve_icon(icon);
            return Arc::clone(&old.item);
        }
        #[cfg(test)]
        {
            self.built += 1;
            self.hovers += usize::from(stack.is_some());
        }
        let item = cells.cell(stack, icon, durability);
        let empty = stack.is_none();
        let item = Arc::new(match &style {
            Style::Plain => item,
            Style::Ghost => ghost_cell(item),
            Style::Armor => item.with("#empty_armor_image_visible", Scalar::Bool(empty)),
            Style::Offhand => item.with("#empty_offhand_image_visible", Scalar::Bool(empty)),
            Style::Station(decoration) => decoration.apply(item, empty),
        });
        let slot = Slot {
            stack: stack.cloned(),
            name: name.cloned(),
            armour,
            icon_index,
            durability,
            style,
            item: Arc::clone(&item),
        };
        if let Some(old) = self.slots.get_mut(index) {
            *old = slot;
        } else {
            self.slots.push(slot);
        }
        item
    }

    /// Projects controller globals and shares unchanged slot bags with the previous bind.
    pub(super) fn build(
        &mut self,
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
        let (book_cache, furnace_cache) = caches;
        let player_runtime = source.player();
        let ledger = player_runtime.inventory.ledger();
        let mut data = DataSource::new();
        // Bindings the controller does not answer read as false, as in vanilla.
        data.set_strict(true);
        // The survival defaults go first, so the recipe book's layout globals override them.
        survival_globals(&mut data, title);
        // The recipe book's icons go first: its rows name icons by table index, so behind the
        // inventory's icons a moved item would shift every row and rebind the whole book.
        if let ScreenLayout::Personal { book } | ScreenLayout::Workbench { book } = layout {
            recipe_book::book_data(source, &mut data, frame, icons, book, book_cache);
        }
        let mut cells = Cells {
            names: frame.item_names,
            facts: ledger.item_facts(),
            icons,
        };
        self.next = 0;
        let [inventory, hotbar] = player_slots(player_runtime, frame, |stack, icon, bar| {
            self.cell(&mut cells, stack, icon, bar, Style::Plain)
        });
        data.set_shared_rows("inventory_items", inventory.into());
        data.set_shared_rows("hotbar_items", hotbar.into());
        match layout {
            ScreenLayout::Personal { .. } | ScreenLayout::Workbench { .. } => {
                let width = if matches!(layout, ScreenLayout::Workbench { .. }) {
                    3
                } else {
                    2
                };
                let first = layout.craft_slot();
                let icon = |index: usize| frame.crafting.icons.get(index).copied().flatten();
                let grid = (0..width * width)
                    .map(|index| {
                        let slot = first + index as u8;
                        match ledger.target_stack(InventoryTarget::Craft(slot)) {
                            Some(stack) => {
                                let bar = frame
                                    .ui_durability
                                    .get(usize::from(slot))
                                    .copied()
                                    .flatten();
                                self.cell(&mut cells, Some(stack), icon(index), bar, Style::Plain)
                            }
                            None => match ledger.crafting_ghost_stack(slot) {
                                Some(ghost) => self.cell(
                                    &mut cells,
                                    Some(ghost),
                                    icon(index),
                                    None,
                                    Style::Ghost,
                                ),
                                None => {
                                    self.cell(&mut cells, None, icon(index), None, Style::Plain)
                                }
                            },
                        }
                    })
                    .collect();
                data.set_shared_rows("crafting_input_items", grid);
                let output = match frame.crafting.output.as_ref() {
                    // An unfilled recipe-book selection shows its result as a ghost too.
                    Some((icon, stack)) if frame.crafting.output_is_ghost => {
                        self.cell(&mut cells, Some(stack), *icon, None, Style::Ghost)
                    }
                    Some((icon, stack)) => {
                        self.cell(&mut cells, Some(stack), *icon, None, Style::Plain)
                    }
                    None => self.cell(&mut cells, None, None, None, Style::Plain),
                };
                data.set_shared_rows("crafting_output_items", [output].into());
                let armor = (0..4u8)
                    .map(|slot| {
                        let stack = ledger.target_stack(InventoryTarget::Armor(slot));
                        self.cell(
                            &mut cells,
                            stack,
                            frame.armor_icons[usize::from(slot)],
                            frame.armor_durability[usize::from(slot)],
                            Style::Armor,
                        )
                    })
                    .collect();
                data.set_shared_rows("armor_items", armor);
                let offhand = ledger.target_stack(InventoryTarget::Offhand);
                let offhand = self.cell(
                    &mut cells,
                    offhand,
                    frame.offhand_icon,
                    frame.offhand_durability,
                    Style::Offhand,
                );
                data.set_shared_rows("offhand_items", [offhand].into());
            }
            ScreenLayout::Station(kind) => {
                if furnace_book::active(player_runtime) {
                    furnace_book::data(source, frame, &mut data, cells.icons, furnace_cache);
                }
                for (collection, addressed) in kind.collections {
                    let shown = container_data::collection_len(
                        player_runtime,
                        source.screen().mount_chest,
                        collection,
                        addressed.len(),
                    );
                    let items = addressed[..shown]
                        .iter()
                        .map(|cell| {
                            let (stack, icon, durability) =
                                station_cell(player_runtime, frame, *cell);
                            let style =
                                Style::Station(Decoration::of(source, collection, stack.is_none()));
                            self.cell(&mut cells, stack, icon, durability, style)
                        })
                        .collect();
                    data.set_shared_rows(*collection, items);
                }
                if let Some(window) = ledger.window_kind() {
                    container_data::station_globals(source, &mut data, window);
                    container_data::station_controls(source, &mut data, frame, window);
                }
            }
            ScreenLayout::Book => {
                if let Some(book) = &source.screen().book {
                    book_screen::book_data(&mut data, book);
                }
            }
        }
        self.slots.truncate(self.next);
        data
    }
}

#[derive(Default)]
pub(super) struct Projection {
    rows: Rows,
    pub(super) icons: Vec<IconRef>,
    last: Option<Box<StaticScreen>>,
    #[cfg(test)]
    builds: usize,
}

/// Screens with no live station controls or recipe listings can skip even the row walk.
struct StaticScreen {
    layout: ScreenLayout,
    title: String,
    window: Option<protocol::WindowKind>,
    ledger: inventory::inventory_ledger::InventoryPresentationSnapshot,
    language: [usize; 3],
    names: u64,
    inventory: [Option<IconRef>; 36],
    bars: [Option<f32>; 36],
    hotbar: [Option<f32>; 9],
    storage: Vec<Option<IconRef>>,
    storage_bars: Vec<Option<f32>>,
    mount: (assets::entity::mount::MountEquipment, Option<u16>),
    crafting: Option<Box<CraftingInputs>>,
    data: Arc<DataSource>,
}

struct CraftingInputs {
    controller: inventory::InventoryController,
    game_mode: Option<protocol::PlayerGameMode>,
    search: String,
    grid: crate::inventory_capture::CraftingFrame,
    bars: Vec<Option<f32>>,
    armor: [Option<IconRef>; 4],
    armor_bars: [Option<f32>; 4],
    offhand: Option<IconRef>,
    offhand_bar: Option<f32>,
}

impl StaticScreen {
    /// Live progress, offers, recipe lists and editors refresh their own globals each frame.
    fn capture(
        source: &dyn ContainerSource,
        items: &ContainerFrame<'_>,
        input: ContainerInput<'_>,
        language: [usize; 3],
        data: &Arc<DataSource>,
    ) -> Option<Box<Self>> {
        let ledger = source.player().inventory.ledger();
        let screen = source.screen();
        let crafting = match input.layout {
            ScreenLayout::Personal { book: false } | ScreenLayout::Workbench { book: false } => {
                Some(Box::new(CraftingInputs {
                    controller: screen.inventory,
                    game_mode: source.player().facts.player_game_mode(),
                    search: screen.search.to_owned(),
                    grid: items.crafting.clone(),
                    bars: items.ui_durability.to_vec(),
                    armor: *items.armor_icons,
                    armor_bars: *items.armor_durability,
                    offhand: items.offhand_icon,
                    offhand_bar: items.offhand_durability,
                }))
            }
            ScreenLayout::Station(kind)
                if matches!(
                    ledger.window_kind(),
                    Some(
                        WindowKind::Storage
                            | WindowKind::VirtualContainer
                            | WindowKind::Dropper
                            | WindowKind::Dispenser
                            | WindowKind::Hopper
                            | WindowKind::Horse(_)
                    )
                ) && kind.collections.iter().all(|(_, cells)| {
                    cells.iter().all(|cell| matches!(cell, Cell::Storage(_)))
                }) =>
            {
                None
            }
            _ => return None,
        };
        Some(Box::new(Self {
            layout: input.layout,
            title: input.title.to_owned(),
            ledger: ledger.presentation_snapshot(),
            window: ledger.window_kind(),
            language,
            names: source.item_name_generation(),
            inventory: *items.inventory_icons,
            bars: *items.player_durability,
            hotbar: *items.hotbar_durability,
            storage: items.storage_icons.to_vec(),
            storage_bars: items.storage_durability.to_vec(),
            mount: (screen.mount_equipment, screen.mount_chest),
            crafting,
            data: Arc::clone(data),
        }))
    }

    /// The cursor, focus, radio choices and scroll offsets are applied after projection.
    fn matches(
        &self,
        source: &dyn ContainerSource,
        items: &ContainerFrame<'_>,
        input: ContainerInput<'_>,
        language: [usize; 3],
    ) -> bool {
        let ledger = source.player().inventory.ledger();
        let screen = source.screen();
        self.layout == input.layout
            && self.title == input.title
            && self.window == ledger.window_kind()
            && self.ledger.matches(ledger)
            && self.language == language
            && self.names == source.item_name_generation()
            && self.inventory == *items.inventory_icons
            && self.bars == *items.player_durability
            && self.hotbar == *items.hotbar_durability
            && self.storage == items.storage_icons
            && self.storage_bars == items.storage_durability
            && self.mount == (screen.mount_equipment, screen.mount_chest)
            && self.crafting.as_ref().is_none_or(|craft| {
                craft.controller == screen.inventory
                    && craft.search == screen.search
                    && craft.game_mode == source.player().facts.player_game_mode()
                    && craft.grid == *items.crafting
                    && craft.bars == items.ui_durability
                    && craft.armor == *items.armor_icons
                    && craft.armor_bars == *items.armor_durability
                    && craft.offhand == items.offhand_icon
                    && craft.offhand_bar == items.offhand_durability
            })
    }
}

impl Projection {
    /// Reuses controller data until an input changes. Names can arrive after the ledger snapshot.
    pub(super) fn project(
        &mut self,
        source: &dyn ContainerSource,
        items: &ContainerFrame<'_>,
        input: ContainerInput<'_>,
        language: [usize; 3],
        caches: (
            &mut Option<recipe_book::BookCache>,
            &mut Option<furnace_book::FurnaceBookCache>,
        ),
    ) -> Arc<DataSource> {
        if let Some(last) = &self.last
            && last.matches(source, items, input, language)
            && self.rows.slots.iter().all(|slot| {
                slot.stack.as_ref().is_none_or(|stack| {
                    slot.name.as_ref() == items.item_names.get(&(stack.network_id, stack.metadata))
                })
            })
        {
            return Arc::clone(&last.data);
        }
        #[cfg(test)]
        {
            self.builds += 1;
        }
        self.icons.clear();
        let data = Arc::new(self.rows.build(
            source,
            items,
            input.layout,
            input.title,
            &mut self.icons,
            caches,
        ));
        self.last = StaticScreen::capture(source, items, input, language, &data);
        data
    }
}

/// Replay additionally depends on the artwork resolved by item and caller renderers.
#[derive(Default)]
pub(super) struct Paint {
    pub(super) retained: ui_engine::engine::RetainedPaint,
    icons: Vec<IconRef>,
    auxiliary: Vec<(i64, IconRef)>,
    renderers: std::collections::BTreeSet<String>,
    dynamic: bool,
}

impl Paint {
    /// Both frames must be independent of live caller renderers.
    pub(super) fn matches(
        &self,
        icons: &[IconRef],
        id_aux: &[(i64, IconRef)],
        dynamic: fn(&str) -> bool,
    ) -> bool {
        !self.dynamic
            && self.icons == icons
            && self.auxiliary == id_aux
            && !self.renderers.iter().any(|name| dynamic(name))
    }

    /// Keeps only the renderer names, releasing the layout to the incremental placer.
    pub(super) fn remember(
        &mut self,
        cache: Option<&ScreenCache>,
        icons: &[IconRef],
        id_aux: &[(i64, IconRef)],
        dynamic: fn(&str) -> bool,
    ) {
        self.icons.clear();
        self.icons.extend_from_slice(icons);
        self.auxiliary.clear();
        self.auxiliary.extend_from_slice(id_aux);
        self.renderers.clear();
        if let Some((_, _, render)) = cache.and_then(|cache| cache.laid.as_ref()) {
            for node in render.nodes.iter() {
                if let json_ui::Draw::Custom { renderer, .. } = &node.draw
                    && !self.renderers.contains(renderer)
                {
                    self.renderers.insert(renderer.clone());
                }
            }
        }
        self.dynamic = self.renderers.iter().any(|name| dynamic(name));
    }
}

#[cfg(test)]
mod tests;
