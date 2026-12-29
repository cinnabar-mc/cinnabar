use protocol::WindowKind;
use ui::{DpiScale, UiPoint};

use super::{GuiGeometry, UiPresentationRuntime};
use ui_screens::container_actions::InventoryCellHit;

/// Which inventory screen is drawn.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum InventoryScreen {
    Personal,
    Workbench,
    Storage(usize),
    /// A container window other than chests and the workbench, with its cell count.
    Window(WindowKind, usize),
    Creative,
    /// A book reader, editor or lectern page.
    Book,
}

impl InventoryScreen {
    pub fn of(ledger: &inventory::inventory_ledger::PlayerInventoryLedger) -> Self {
        let cells = ledger.storage_slot_count();
        match (ledger.window_kind(), cells) {
            (Some(WindowKind::Storage), Some(count))
                if ui_screens::container_kinds::supported_storage_slots(count) =>
            {
                Self::Storage(count)
            }
            (Some(WindowKind::Workbench), _) => Self::Workbench,
            (Some(WindowKind::Storage) | None, _) => Self::Personal,
            (Some(kind), cells) => Self::Window(kind, cells.unwrap_or(0)),
        }
    }

    /// The screen for the runtime's state: creative mode swaps the personal
    /// screen for the creative catalog.
    pub fn of_runtime(
        player_runtime: &player_state::PlayerState,
        runtime: &crate::ui_runtime::UiRuntime,
    ) -> Self {
        if runtime.screen_state().book.is_some() {
            return Self::Book;
        }
        let screen = Self::of(runtime.inventory_ledger(player_runtime));
        let creative = player_runtime
            .facts
            .player_game_mode()
            .is_some_and(|mode| mode == protocol::PlayerGameMode::Creative);
        if screen == Self::Personal
            && creative
            && runtime
                .inventory_ledger(player_runtime)
                .creative_catalog()
                .is_some()
        {
            Self::Creative
        } else {
            screen
        }
    }
}

impl UiPresentationRuntime {
    pub fn inventory_gui_point(
        &self,
        point: UiPoint,
        physical_size: [u32; 2],
        dpi_scale: f32,
    ) -> Option<[f32; 2]> {
        let geometry = self.inventory_geometry(physical_size, dpi_scale)?;
        Some(gui_point(point, geometry, self.safe_area))
    }

    /// Where a GUI point lies in window-logical px: the inverse of [`Self::inventory_gui_point`].
    pub fn inventory_window_point(
        &self,
        gui: [f32; 2],
        physical_size: [u32; 2],
        dpi_scale: f32,
    ) -> Option<UiPoint> {
        let geometry = self.inventory_geometry(physical_size, dpi_scale)?;
        UiPoint::new(
            gui[0] * geometry.scale + self.safe_area.left(),
            gui[1] * geometry.scale + self.safe_area.top(),
        )
        .ok()
    }

    /// The size in GUI px of the area container screens fill.
    pub fn inventory_gui_size(&self, physical_size: [u32; 2], dpi_scale: f32) -> Option<[f32; 2]> {
        self.inventory_geometry(physical_size, dpi_scale)
            .map(|geometry| [geometry.gui_width, geometry.gui_height])
    }

    /// Container layout and input use the engine's virtual-pixel scale.
    fn inventory_geometry(&self, physical_size: [u32; 2], dpi_scale: f32) -> Option<GuiGeometry> {
        let dpi = DpiScale::new(dpi_scale).ok()?;
        GuiGeometry::new(
            physical_size,
            dpi_scale,
            self.safe_area,
            dpi.physical_to_logical(self.effective_gui_scale(physical_size)),
        )
    }

    /// The cells the open screen lets a pointer press, each with a GUI point that presses it,
    /// minus those a player mod's overlay covers. A shown mod view hides the screen, so it
    /// lists none.
    pub fn inventory_screen_cells(&self) -> Vec<(InventoryCellHit, [f32; 2])> {
        let mods = self.mod_ui();
        if mods.mod_view_shown() {
            return Vec::new();
        }
        let Some(frame) = self.engine_container_frame() else {
            return Vec::new();
        };
        self.engine_container_cells()
            .into_iter()
            .filter(|(_, point)| !mods.mod_screens_own(engine_logical_point(frame, *point)))
            .collect()
    }

    /// Where an engine-drawn container screen's GUI point lies in window-logical px, for
    /// surfaces such as player mods' screens that work in window coordinates.
    pub fn engine_container_logical_point(&self, gui: [f32; 2]) -> Option<[f32; 2]> {
        self.engine_container_frame()
            .map(|frame| engine_logical_point(frame, gui))
    }

    /// Whether a GUI point is on a text box of the drawn screen, such as a book's page or title.
    pub fn inventory_text_hit(&self, gui: [f32; 2]) -> bool {
        self.engine_container_frame().is_some_and(|frame| {
            json_ui::hit_test(&frame.hits, gui.map(f64::from))
                .is_some_and(|region| region.kind == json_ui::HitKind::EditBox)
        })
    }

    /// What a press at a GUI point that reaches no slot does with the held stack: it drops
    /// off every part of the open screen that takes presses, and an item grid may destroy it.
    pub fn inventory_held_stack_press(
        &self,
        gui: [f32; 2],
    ) -> Option<ui_screens::containers::presses::HeldStackPress> {
        ui_screens::containers::presses::engine_held_stack_press(
            self.engine_container_frame()?,
            gui,
        )
    }

    /// Whether a Shift-click at a GUI point deletes the slot's stack instead of moving it, as the
    /// screen's slot mappings ask.
    pub fn inventory_auto_place_destroys(&self, gui: [f32; 2]) -> bool {
        self.engine_container_frame().is_some_and(|frame| {
            ui_screens::containers::presses::engine_auto_place_destroys(frame, gui)
        })
    }
}

fn gui_point(point: UiPoint, geometry: GuiGeometry, safe_area: ui::SafeArea) -> [f32; 2] {
    [
        (point.x() - safe_area.left()) / geometry.scale,
        (point.y() - safe_area.top()) / geometry.scale,
    ]
}

/// An engine frame's virtual (GUI) point in window-logical px.
fn engine_logical_point(frame: &ui_engine::frame::EngineFrame, gui: [f32; 2]) -> [f32; 2] {
    [
        frame.origin[0] + gui[0] * frame.scale,
        frame.origin[1] + gui[1] * frame.scale,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use ui::SafeArea;

    #[test]
    fn gui_points_leave_out_the_dpi_scale_and_safe_area() {
        let safe = SafeArea::new(20.0, 10.0, 0.0, 0.0).unwrap();
        let geometry = GuiGeometry::new([1920, 1080], 2.0, safe, 1.0).unwrap();
        let point = UiPoint::new(420.0, 210.0).unwrap();
        assert_eq!(gui_point(point, geometry, safe), [400.0, 200.0]);
    }

    #[test]
    fn visible_inventory_slots_remain_hittable_in_a_narrow_viewport() {
        use crate::test_support::{inventory_session, undrawn_container};
        use ui::{DpiScale, GuiScaleModifier, GuiScalePercent};

        let mut player = player_state::PlayerState::new(1);
        let mut runtime = inventory_session(&mut player);
        runtime.toggle_inventory(&mut player, None);
        let mut presentation = undrawn_container();
        presentation.set_gui_scale_modifier(GuiScaleModifier::Percent(
            GuiScalePercent::new(200).unwrap(),
        ));

        let physical = [360, 400];
        for dpi in [1.0, 2.0] {
            presentation.set_safe_area(SafeArea::new(2.0, 3.0, 0.0, 0.0).unwrap());
            presentation
                .build(&player, &runtime, 0, physical, DpiScale::new(dpi).unwrap())
                .unwrap();
            assert_eq!(
                presentation.hud_gui_viewport(physical, dpi),
                Some([180.0 - dpi, 200.0 - 1.5 * dpi]),
            );
            let (hit, gui) = presentation.inventory_screen_cells()[0];
            let [x, y] = presentation.engine_container_logical_point(gui).unwrap();
            let point = UiPoint::new(x, y).unwrap();
            assert_eq!(
                presentation.inventory_window_point(gui, physical, dpi),
                Some(point)
            );
            let pointer_gui = presentation
                .inventory_gui_point(point, physical, dpi)
                .unwrap();
            assert_eq!(presentation.engine_container_hit(pointer_gui), Some(hit));
            assert_eq!(
                presentation.inventory_gui_size(physical, dpi),
                Some([180.0 - dpi, 200.0 - 1.5 * dpi]),
            );
        }
    }

    #[test]
    fn minimum_percentage_keeps_json_ui_and_inventory_points_proportional() {
        use crate::test_support::{inventory_session, undrawn_container};
        use ui::{GuiScaleModifier, GuiScalePercent};

        let mut player = player_state::PlayerState::new(1);
        let mut runtime = inventory_session(&mut player);
        runtime.toggle_inventory(&mut player, None);
        let mut presentation = undrawn_container();
        presentation.set_gui_scale_modifier(GuiScaleModifier::Percent(
            GuiScalePercent::new(GuiScalePercent::MIN).unwrap(),
        ));
        let safe = SafeArea::new(2.0, 3.0, 0.0, 0.0).unwrap();
        presentation.set_safe_area(safe);

        for (physical, dpi) in [([720, 480], 4.0), ([720, 480], 8.0), ([1440, 960], 8.0)] {
            let gui_pixel = presentation.effective_gui_scale(physical) / dpi;
            presentation
                .build(&player, &runtime, 0, physical, DpiScale::new(dpi).unwrap())
                .unwrap();
            let frame = presentation.engine_container_frame().unwrap();
            assert!((frame.scale - gui_pixel).abs() < 1e-7, "DPI {dpi}");
            let (hit, gui) = presentation.inventory_screen_cells()[0];
            let point = UiPoint::new(
                safe.left() + gui[0] * gui_pixel,
                safe.top() + gui[1] * gui_pixel,
            )
            .unwrap();
            let window = presentation.engine_container_logical_point(gui).unwrap();
            assert!((window[0] - point.x()).abs() < 1e-5);
            assert!((window[1] - point.y()).abs() < 1e-5);
            let converted = presentation
                .inventory_gui_point(point, physical, dpi)
                .unwrap();
            assert_eq!(presentation.engine_container_hit(converted), Some(hit));
            assert_eq!(
                presentation.inventory_window_point(gui, physical, dpi),
                Some(point)
            );
        }
    }

    #[test]
    fn admitted_server_menu_rows_choose_storage_instead_of_personal_inventory() {
        use protocol::{
            ContainerIdentity, ContainerOpenEvent, InventoryContentEvent, InventoryEvent,
            NetworkItemStack,
        };
        let Some(protocol::OpenCells::Generic(lengths)) = WindowKind::Storage.open_cells() else {
            panic!("storage cell contract");
        };
        for &count in lengths {
            let mut ledger = inventory::inventory_ledger::PlayerInventoryLedger::default();
            ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
                container: ContainerIdentity::window(7),
                window_type: protocol::WINDOW_TYPE_CONTAINER,
                position: [0, 64, 0],
                runtime_entity_id: -1,
            }));
            ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
                container: ContainerIdentity {
                    slot_type: Some(protocol::CONTAINER_NAME_LEVEL_ENTITY),
                    ..ContainerIdentity::window(7)
                },
                slots: vec![NetworkItemStack::empty(); count].into(),
                storage_item: NetworkItemStack::empty(),
            }));
            assert_eq!(
                InventoryScreen::of(&ledger),
                InventoryScreen::Storage(count)
            );
        }
    }
}
