//! Inventory layout preferences and per-window interaction state.

use protocol::CreativeCategory;

mod creative_filter;
mod field_editor;
use creative_filter::CreativeFilterCache;
pub use creative_filter::{CreativeEntries, creative_entries};
pub use field_editor::FieldCaret;
use field_editor::FieldEditor;
pub(in crate::ui_runtime) use field_editor::{FieldKind, FieldLimit};

use super::inventory_drag::InventoryPointer;
use ui_screens::container_actions::{InventoryCellHit, SEARCH_TAB};

/// Recipes on one page of [`ScreenState::book_page`].
pub const BOOK_CELLS: usize = 20;
/// Columns and cells on one page of the creative grid [`ScreenState::creative_row`] scrolls.
pub const GRID_COLUMNS: usize = 9;
pub const GRID_CELLS: usize = GRID_COLUMNS * 5;
/// Columns and cells on one page of the loom pattern grid [`ScreenState::loom_row`] scrolls.
pub const LOOM_COLUMNS: usize = 4;
pub const LOOM_CELLS: usize = 16;

#[derive(Clone, Debug, Default)]
pub struct ScreenState {
    pub pointer: InventoryPointer,
    /// A primary press on the container's close control, awaiting its release.
    pub container_close_armed: bool,
    pub hover: Option<InventoryCellHit>,
    /// The tooltip cell the wheel selected in the hovered bundle.
    pub bundle_cell: Option<usize>,
    /// Points at the screen in the mouse's place while a controller drives it.
    pub controller: super::controller_cursor::ControllerCursor,
    /// Chosen beacon effects; `0` means none.
    pub beacon: (i32, i32),
    /// First visible row of the creative grid.
    pub creative_row: usize,
    pub search: String,
    pub search_focused: bool,
    /// The stonecutter recipe the player picked.
    pub recipe_choice: Option<u32>,
    pub loom_pattern: Option<std::sync::Arc<str>>,
    /// First visible row of the loom pattern grid.
    pub loom_row: usize,
    pub anvil_name: String,
    pub anvil_focused: bool,
    /// The target and resolved name the anvil name box was last filled from.
    pub anvil_target: Option<super::anvil::AnvilNameState>,
    /// The cartography table's map-name text box.
    pub cartography_name: String,
    pub cartography_focused: bool,
    /// The map and resolved name the cartography name box was last filled from.
    pub cartography_target: Option<super::cartography::CartographyNameState>,
    /// The operation the cartography name was entered for.
    pub cartography_mode: inventory::CartographyMode,
    /// The beacon's pyramid level, from its block entity.
    pub beacon_level: Option<u8>,
    pub crafter: CrafterView,
    /// The open mount inventory's entity identifier.
    pub mount_identifier: Option<std::sync::Arc<str>>,
    /// Admitted equipment facts; an unknown mount is not assumed to be a horse.
    pub mount_equipment: assets::entity::mount::MountEquipment,
    /// The chest cells the open mount's metadata declares; `None` without its actor.
    pub mount_chest: Option<u16>,
    /// The open Classic inventory controller's complete preference snapshot.
    pub inventory: Option<inventory::InventoryController>,
    /// Preferences owned by the open furnace controller, independent of later server updates.
    pub furnace: Option<protocol::FurnaceOptions>,
    /// The book, sign-off or lectern reader being shown, if any.
    pub book: Option<super::book_screen::BookState>,
    /// Page of the recipe book, in whole grids.
    pub book_page: usize,
    /// Creative catalog groups the player expanded, by group index.
    pub creative_expanded: std::collections::BTreeSet<u32>,
    /// Scroll offsets of the engine-drawn screen's scroll views, by view key.
    pub container_scroll: std::collections::BTreeMap<String, f64>,
    /// The engine scroll view whose scrollbar thumb is being dragged, and its last pointer axis.
    pub container_scroll_drag: Option<(String, f64)>,
    /// Selected radio tabs and pressed toggles of a server pack's storage screen, by key.
    pub storage_radios: std::collections::BTreeMap<u64, u16>,
    /// How far drags turned a pack's doll on this screen, in degrees.
    pub doll_turn: f32,
    /// Where the pointer last was, in GUI px across, while a drag turns that doll.
    doll_drag: Option<f32>,
    /// Caret and selection of the focused text field.
    field_editor: FieldEditor,
    /// Explicit activation of an inventory editor, including retaps after keyboard dismissal.
    keyboard_activation: u64,
    /// The editor whose software keyboard the player closed.
    dismissed_field: Option<FieldKind>,
    /// The press whose keyboard change waits for its release.
    held_press: Option<HeldPress>,
    window: Option<u64>,
    creative_filter: std::sync::Arc<std::sync::Mutex<Option<CreativeFilterCache>>>,
}

/// What the open crafter's screen shows of its block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CrafterView {
    /// Disabled slots as the block entity reports them, one bit per slot.
    pub disabled: u16,
    /// The block's `triggered_bit`.
    pub powered: Option<bool>,
    /// Toggles not yet echoed: the local mask and when it was set, stamped on
    /// the next observation.
    pub pending: Option<(u16, Option<u64>)>,
}

/// How long vanilla's local crafter toggles override the block entity.
pub const CRAFTER_TOGGLE_HOLD_MILLIS: u64 = 1_000;

impl CrafterView {
    /// The disabled slots the screen shows.
    pub fn shown_disabled(&self) -> u16 {
        self.pending.map_or(self.disabled, |(mask, _)| mask)
    }

    pub fn is_disabled(&self, slot: u8) -> bool {
        slot < 9 && self.shown_disabled() & (1 << slot) != 0
    }

    /// Adopts the block entity's state, keeping recent local toggles.
    pub fn observe(&mut self, disabled: u16, powered: Option<bool>, now_millis: u64) {
        self.disabled = disabled & 0x1ff;
        self.powered = powered;
        self.pending = match self.pending {
            Some((mask, None)) => Some((mask, Some(now_millis))),
            Some((mask, Some(at))) if now_millis <= at + CRAFTER_TOGGLE_HOLD_MILLIS => {
                Some((mask, Some(at)))
            }
            _ => None,
        };
    }
}

/// A primary press on a container screen.
#[derive(Debug, Clone)]
struct HeldPress {
    /// The keyboard activation when it started.
    keyboard: Option<u64>,
    on_field: bool,
    /// Where it started, in window-logical px, and whether it became a drag.
    start: [f32; 2],
    dragged: bool,
    /// The editor focused when it started.
    focused: Option<FieldKind>,
    /// Whether a tap takes that editor's focus on its release.
    unfocuses: bool,
}

impl ScreenState {
    /// Whether the retained input state belongs to this window generation.
    pub(super) fn observes_window(&self, generation: Option<u64>) -> bool {
        self.window == generation
    }

    /// Clears per-window choices when a different window becomes current.
    pub fn observe_window(&mut self, generation: Option<u64>) {
        if self.window != generation {
            self.window = generation;
            self.reset_field_keyboard();
            self.pointer.reset();
            self.bundle_cell = None;
            self.controller.enter_window();
            self.container_close_armed = false;
            self.beacon = (0, 0);
            self.search_focused = false;
            self.recipe_choice = None;
            self.furnace = None;
            self.inventory = None;
            self.loom_pattern = None;
            self.loom_row = 0;
            self.anvil_name.clear();
            self.anvil_focused = false;
            self.anvil_target = None;
            self.cartography_name.clear();
            self.cartography_focused = false;
            self.cartography_target = None;
            self.cartography_mode = inventory::CartographyMode::None;
            self.beacon_level = None;
            self.crafter = CrafterView::default();
            self.mount_identifier = None;
            self.mount_equipment = assets::entity::mount::MountEquipment::Unresolved;
            self.mount_chest = None;
            self.container_scroll.clear();
            self.container_scroll_drag = None;
            self.storage_radios.clear();
            self.doll_turn = 0.0;
            self.doll_drag = None;
            self.creative_expanded.clear();
        }
    }

    /// Moves the pointer to `hit`. Leaving a bundle forgets the item selected in it.
    pub fn set_hover(&mut self, hit: Option<InventoryCellHit>) {
        if self.hover != hit {
            self.hover = hit;
            self.bundle_cell = None;
        }
    }

    /// Whether a press began something that lasts until its release: a drag, an armed close
    /// button or a text field tap. The first half of a double-click is not one.
    pub fn holds_gesture(&self) -> bool {
        self.pointer.is_dragging()
            || self.container_scroll_drag.is_some()
            || self.doll_drag.is_some()
            || self.container_close_armed
            || self.text_field_held()
    }

    /// Ends every gesture in flight without acting on it, for when the device behind it loses
    /// the screen or its button.
    pub fn end_gestures(&mut self) {
        self.pointer.reset();
        self.container_scroll_drag = None;
        self.doll_drag = None;
        self.container_close_armed = false;
        self.cancel_text_field_press();
    }

    /// Turns a pack's doll with the pointer at `across` GUI px, from a press that `starts` on it
    /// until the release. Whether the drag owns this frame's pointer.
    pub fn drag_doll(&mut self, across: f32, starts: bool, released: bool) -> bool {
        use super::presentation::player_preview::DRAG_DEGREES_PER_GUI_PIXEL;
        if starts {
            self.doll_drag = Some(across);
        }
        let Some(last) = self.doll_drag else {
            return false;
        };
        self.doll_turn =
            (self.doll_turn - (across - last) * DRAG_DEGREES_PER_GUI_PIXEL).rem_euclid(360.0);
        self.doll_drag = (!released).then_some(across);
        true
    }

    /// Installs a preference snapshot with every inventory list at its first page.
    pub(super) fn set_inventory_controller(&mut self, controller: inventory::InventoryController) {
        self.inventory = Some(controller);
        self.creative_row = 0;
        self.book_page = 0;
        self.container_scroll.clear();
        self.container_scroll_drag = None;
    }

    /// Selects a UI category and resets the list position and search focus.
    pub fn select_tab(&mut self, tab: u8) {
        if let Some(tab) = ui_screens::container_actions::inventory_tab(tab) {
            self.inventory
                .get_or_insert_with(|| {
                    inventory::InventoryController::new(
                        Default::default(),
                        inventory::InventoryContext::Personal,
                        false,
                    )
                })
                .options
                .left_tab = tab;
        }
        self.search_focused = tab == SEARCH_TAB;
        self.creative_row = 0;
        self.container_scroll.clear();
        self.container_scroll_drag = None;
    }

    /// Whether a text field owns the keyboard.
    pub fn text_focused(&self) -> bool {
        self.focused_field_kind().is_some()
    }

    /// Takes the keyboard from the search or anvil name box, keeping its text. An editable book
    /// always holds it.
    pub fn unfocus_text_field(&mut self) {
        self.search_focused = false;
        self.anvil_focused = false;
        self.cartography_focused = false;
    }

    /// Starts a press at window-logical `at`, on or outside an editor. The keyboard keeps its
    /// state until the release, so the screen cannot move under a drag.
    pub fn press_text_field(&mut self, on_field: bool, at: [f32; 2]) {
        self.start_press(on_field, at, launcher::TOUCH_PRIMARY);
    }

    /// As in vanilla, a mouse press outside an editor unfocuses it at once and still acts on what
    /// it landed on, while a touch unfocuses it on release.
    fn start_press(&mut self, on_field: bool, at: [f32; 2], touch: bool) {
        self.held_press = None;
        self.held_press = Some(HeldPress {
            keyboard: self.keyboard_activation(),
            on_field,
            start: at,
            dragged: false,
            focused: self.focused_field_kind(),
            unfocuses: touch && !on_field,
        });
        if !on_field && !touch {
            self.unfocus_text_field();
        }
    }

    /// Follows the held press to window-logical `at`.
    pub fn move_text_field_press(&mut self, at: [f32; 2]) {
        if let Some(press) = &mut self.held_press {
            let distance = (at[0] - press.start[0]).hypot(at[1] - press.start[1]);
            press.dragged |= distance > ui::TOUCH_DRAG_DISTANCE;
        }
    }

    /// Completes the press, with `on_field` whether it lifted on an editor: a tap on an editor
    /// requests the software keyboard, one outside dismisses it, and a drag does neither.
    pub fn release_text_field(&mut self, on_field: bool) {
        let Some(press) = self
            .held_press
            .take_if(|press| !press.dragged && press.on_field == on_field)
        else {
            self.cancel_text_field_press();
            return;
        };
        if on_field {
            self.keyboard_activation = self.keyboard_activation.wrapping_add(1);
            self.dismissed_field = None;
        } else {
            // An editor the press itself focused, as a furnace's Search tab does, stays focused.
            if press.unfocuses && press.focused == self.focused_field_kind() {
                self.unfocus_text_field();
            }
            self.dismissed_field = press.focused;
        }
    }

    /// Drops a press that was no tap. An editor it focused leaves a closed keyboard closed.
    pub fn cancel_text_field_press(&mut self) {
        if self
            .held_press
            .take()
            .is_some_and(|press| press.keyboard.is_none())
        {
            self.dismissed_field = self.focused_field_kind();
        }
    }

    /// Whether a press still holds the keyboard state.
    pub(super) fn text_field_held(&self) -> bool {
        self.held_press.is_some()
    }

    /// A focused editor requests the keyboard until the user dismisses it. Turning a book's
    /// page keeps the dismissal.
    pub fn keyboard_activation(&self) -> Option<u64> {
        if let Some(press) = &self.held_press {
            return press.keyboard;
        }
        let field = self.focused_field_kind()?;
        let dismissed = match (self.dismissed_field, field) {
            (Some(FieldKind::BookPage(_)), FieldKind::BookPage(_)) => true,
            (dismissed, field) => dismissed == Some(field),
        };
        (!dismissed).then_some(self.keyboard_activation)
    }

    /// A new screen does not inherit the previous screen's keyboard dismissal.
    pub(super) fn reset_field_keyboard(&mut self) {
        self.held_press = None;
        self.dismissed_field = None;
    }

    /// Scrolls the loom pattern grid by whole rows.
    pub fn scroll_loom(&mut self, rows: isize, total: usize) {
        let max_row = total
            .div_ceil(LOOM_COLUMNS)
            .saturating_sub(LOOM_CELLS / LOOM_COLUMNS);
        self.loom_row = self.loom_row.saturating_add_signed(rows).min(max_row);
    }

    /// Scrolls the creative grid by whole rows, keeping the last page reachable.
    pub fn scroll_creative(&mut self, rows: isize, total: usize) {
        let max_row = total
            .div_ceil(GRID_COLUMNS)
            .saturating_sub(GRID_CELLS / GRID_COLUMNS);
        self.creative_row = self.creative_row.saturating_add_signed(rows).min(max_row);
    }
}

fn tab_category(tab: u8) -> Option<CreativeCategory> {
    match tab {
        0 => Some(CreativeCategory::Construction),
        1 => Some(CreativeCategory::Nature),
        2 => Some(CreativeCategory::Equipment),
        3 => Some(CreativeCategory::Items),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use protocol::{CreativeContentEvent, CreativeGroup, CreativeItem, NetworkItemStack};

    use super::field_editor::{MAX_ANVIL_NAME_CHARS, MAX_CARTOGRAPHY_NAME_CHARS, MAX_SEARCH_CHARS};
    use super::*;

    #[test]
    fn ending_gestures_drops_every_kind_of_held_press() {
        use crate::ui_runtime::inventory_drag::PointerFrame;

        let presses: [fn(&mut ScreenState); 5] = [
            |state| {
                state.pointer.step(PointerFrame {
                    primary_pressed: true,
                    primary_released: false,
                    secondary_pressed: false,
                    secondary_released: false,
                    shift: false,
                    quick_move: false,
                    holding: true,
                    hit: Some(InventoryCellHit::Player(0)),
                    hit_stack: None,
                    now_millis: 0,
                });
            },
            |state| state.container_scroll_drag = Some(("list".into(), 0.0)),
            |state| state.container_close_armed = true,
            |state| assert!(state.drag_doll(0.0, true, false)),
            |state| state.press_text_field(true, [0.0; 2]),
        ];
        for press in presses {
            let mut state = ScreenState::default();
            assert!(!state.holds_gesture());
            press(&mut state);
            assert!(state.holds_gesture());
            state.end_gestures();
            assert!(!state.holds_gesture());
        }
    }

    // Local toggles show until the block entity has had a second to echo them.
    #[test]
    fn crafter_toggles_hold_before_the_block_entity_wins() {
        let mut crafter = CrafterView {
            pending: Some((0b10, None)),
            ..CrafterView::default()
        };
        crafter.observe(0, Some(false), 100);
        assert_eq!(crafter.shown_disabled(), 0b10);
        crafter.observe(0, Some(false), 100 + CRAFTER_TOGGLE_HOLD_MILLIS);
        assert_eq!(crafter.shown_disabled(), 0b10);
        crafter.observe(0b1, Some(true), 101 + CRAFTER_TOGGLE_HOLD_MILLIS);
        assert_eq!(crafter.shown_disabled(), 0b1);
        assert_eq!(crafter.powered, Some(true));
    }

    fn catalog() -> CreativeContentEvent {
        let item = |id: u32, group: u32| CreativeItem {
            creative_network_id: id,
            stack: NetworkItemStack::default(),
            group,
        };
        CreativeContentEvent {
            groups: Arc::from([
                CreativeGroup {
                    category: CreativeCategory::Construction,
                    name: Arc::from("a"),
                    icon: None,
                },
                CreativeGroup {
                    category: CreativeCategory::Nature,
                    name: Arc::from("b"),
                    icon: None,
                },
                CreativeGroup {
                    category: CreativeCategory::CommandOnly,
                    name: Arc::from("c"),
                    icon: None,
                },
            ]),
            items: Arc::from([item(1, 0), item(2, 1), item(3, 2), item(4, 0)]),
            skipped: 0,
        }
    }

    #[test]
    fn tabs_filter_by_category_and_hide_command_only() {
        let catalog = catalog();
        let ids = |tab| {
            creative_entries(&catalog, tab, "", |_| None)
                .iter()
                .map(|item| item.creative_network_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(0), vec![1, 4]);
        assert_eq!(ids(1), vec![2]);
        assert_eq!(ids(SEARCH_TAB), vec![1, 2, 4]);
    }

    #[test]
    fn search_matches_names_case_insensitively() {
        let catalog = catalog();
        let found = creative_entries(&catalog, SEARCH_TAB, "STONE", |item| {
            (item.creative_network_id == 2).then(|| "Stone Brick".to_owned())
        });
        assert_eq!(found.len(), 1);
    }

    #[test]
    fn scrolling_stops_at_the_last_page() {
        let mut state = ScreenState::default();
        state.scroll_creative(50, 100);
        assert_eq!(state.creative_row, 100_usize.div_ceil(9) - 5);
        state.scroll_creative(-50, 100);
        assert_eq!(state.creative_row, 0);
    }

    #[test]
    fn cartography_name_accepts_thirty_characters_and_resets_with_the_window() {
        let mut state = ScreenState {
            cartography_focused: true,
            ..ScreenState::default()
        };
        state.type_text(&"a".repeat(MAX_CARTOGRAPHY_NAME_CHARS + 1));
        assert_eq!(
            state.cartography_name.chars().count(),
            MAX_CARTOGRAPHY_NAME_CHARS
        );
        assert_eq!(
            state.field_caret().map(|caret| caret.byte),
            Some(MAX_CARTOGRAPHY_NAME_CHARS)
        );
        state.observe_window(Some(2));
        assert!(state.cartography_name.is_empty());
        assert!(!state.cartography_focused);
        assert!(state.cartography_target.is_none());
    }

    // Typing goes to the caret, replaces a selection and stops at the field's length; a field
    // rewritten outside editing puts the caret back at its end.
    #[test]
    fn focused_fields_edit_at_the_caret_within_their_length() {
        use semantic_input::KeyboardKey;

        let mut state = ScreenState {
            search_focused: true,
            ..ScreenState::default()
        };
        state.type_text("ingot");
        state.edit_text_key(KeyboardKey::Home, false, false, None);
        state.creative_row = 3;
        state.type_text("iron ");
        assert_eq!(state.search, "iron ingot");
        assert_eq!(state.creative_row, 0, "a changed search returns to the top");
        assert_eq!(state.field_caret().map(|caret| caret.byte), Some(5));
        state.creative_row = 3;
        state.edit_text_key(KeyboardKey::End, false, false, None);
        assert_eq!(state.creative_row, 3, "a caret move keeps the results");

        state.type_text(&"x".repeat(MAX_SEARCH_CHARS));
        assert_eq!(state.search.chars().count(), MAX_SEARCH_CHARS);
        assert!(state.select_all_text());
        assert_eq!(state.selected_text(), Some(state.search.as_str()));
        state.type_text("ü");
        assert_eq!(state.search, "ü");

        state.search = "gold".into();
        assert_eq!(state.selected_text(), None);
        assert_eq!(state.field_caret().map(|caret| caret.byte), Some(4));
        state.type_text("en");
        assert_eq!(state.search, "golden");
        state.edit_text_key(KeyboardKey::ArrowLeft, true, true, None);
        assert_eq!(state.cut_text().as_deref(), Some("golden"));
        assert_eq!(state.search, "");

        state.search_focused = false;
        state.anvil_focused = true;
        state.type_text(&"a".repeat(MAX_ANVIL_NAME_CHARS + 1));
        assert_eq!(state.anvil_name.chars().count(), MAX_ANVIL_NAME_CHARS);
        state.anvil_focused = false;
        assert!(!state.edit_text_key(KeyboardKey::Home, false, false, None));
        assert_eq!(state.field_caret(), None);
    }

    #[test]
    fn a_held_press_keeps_the_keyboard_until_release() {
        let mut state = ScreenState {
            anvil_focused: true,
            ..ScreenState::default()
        };
        let open = state.keyboard_activation();
        assert!(open.is_some());
        state.press_text_field(false, [0.0; 2]);
        assert_eq!(state.keyboard_activation(), open);
        state.release_text_field(false);
        assert_eq!(state.keyboard_activation(), None);

        state.anvil_focused = true;
        state.press_text_field(true, [0.0; 2]);
        state.release_text_field(true);
        assert!(
            state
                .keyboard_activation()
                .is_some_and(|next| Some(next) != open)
        );
    }

    /// A mouse press outside a text box unfocuses it whatever follows; a touch does so only as a
    /// tap, so dragging items leaves the software keyboard open.
    #[test]
    fn pressing_outside_a_text_box_unfocuses_it_and_keeps_its_text() {
        for (anvil, touch) in [(false, false), (false, true), (true, false), (true, true)] {
            let mut state = ScreenState {
                search_focused: !anvil,
                anvil_focused: anvil,
                ..ScreenState::default()
            };
            state.type_text("iron");
            state.start_press(false, [0.0; 2], touch);
            assert_eq!(state.text_focused(), touch);
            state.cancel_text_field_press();
            assert_eq!(state.text_focused(), touch);
            assert_eq!(state.keyboard_activation().is_some(), touch);

            state.start_press(false, [0.0; 2], touch);
            state.release_text_field(false);
            assert!(!state.text_focused());
            assert_eq!(state.keyboard_activation(), None);
            assert_eq!(state.search, if anvil { "" } else { "iron" });
            assert_eq!(state.anvil_name, if anvil { "iron" } else { "" });
        }
    }

    // A furnace's Search tab lies outside the search box but focuses it.
    #[test]
    fn a_press_outside_keeps_the_focus_it_gives() {
        for touch in [false, true] {
            let mut state = ScreenState::default();
            state.start_press(false, [0.0; 2], touch);
            state.search_focused = true;
            state.release_text_field(false);
            assert!(state.text_focused());
            assert!(state.keyboard_activation().is_some());
        }
    }

    #[test]
    fn a_drag_or_cancelled_press_leaves_the_keyboard_as_it_was() {
        let mut state = ScreenState {
            search_focused: true,
            ..ScreenState::default()
        };
        let open = state.keyboard_activation();
        assert!(open.is_some());
        state.start_press(false, [0.0; 2], true);
        // Returning to the start does not turn a drag back into a tap.
        state.move_text_field_press([0.0, ui::TOUCH_DRAG_DISTANCE + 1.0]);
        state.move_text_field_press([0.0; 2]);
        state.release_text_field(false);
        assert_eq!(state.keyboard_activation(), open);
        state.start_press(false, [0.0; 2], true);
        state.cancel_text_field_press();
        assert_eq!(state.keyboard_activation(), open);
        state.start_press(false, [0.0; 2], true);
        state.release_text_field(false);
        state.start_press(true, [0.0; 2], true);
        state.search_focused = true;
        state.cancel_text_field_press();
        assert_eq!(state.keyboard_activation(), None);
    }

    #[test]
    fn a_drag_that_focuses_an_editor_or_crosses_its_edge_is_no_tap() {
        let mut state = ScreenState::default();
        state.press_text_field(true, [0.0; 2]);
        state.search_focused = true;
        state.cancel_text_field_press();
        assert_eq!(state.keyboard_activation(), None);
        state.press_text_field(true, [0.0; 2]);
        state.release_text_field(false);
        assert_eq!(state.keyboard_activation(), None);
        state.press_text_field(true, [0.0; 2]);
        state.release_text_field(true);
        let open = state.keyboard_activation();
        assert!(open.is_some());
        state.start_press(false, [0.0; 2], true);
        state.release_text_field(true);
        assert_eq!(state.keyboard_activation(), open);
    }

    #[test]
    fn turning_a_book_page_keeps_the_keyboard_dismissed_until_the_title_prompt() {
        let mut state = ScreenState {
            book: Some(crate::ui_runtime::book_screen::BookState::new(
                crate::ui_runtime::book_screen::BookSource::Held(0),
                vec!["one".into(), "two".into()],
                true,
                String::new(),
                String::new(),
            )),
            ..ScreenState::default()
        };
        state.press_text_field(false, [0.0; 2]);
        state.release_text_field(false);
        assert!(state.book.as_mut().unwrap().turn(1));
        assert_eq!(state.keyboard_activation(), None);
        state.book.as_mut().unwrap().signing = true;
        assert!(state.keyboard_activation().is_some());
    }

    #[test]
    fn another_field_with_the_same_text_starts_with_its_caret_at_the_end() {
        let mut state = ScreenState {
            search_focused: true,
            ..ScreenState::default()
        };
        state.type_text("iron");
        assert!(state.select_all_text());

        state.observe_window(Some(2));
        state.anvil_name = "iron".into();
        state.anvil_focused = true;
        assert_eq!(state.selected_text(), None);
        assert_eq!(state.field_caret().map(|caret| caret.byte), Some(4));
        state.type_text("y");
        assert_eq!(state.anvil_name, "irony");

        assert!(state.select_all_text());
        state.anvil_focused = false;
        state.search_focused = true;
        state.search = "irony".into();
        assert_eq!(state.selected_text(), None);
        state.backspace_text();
        assert_eq!(state.search, "iron");
    }
}
