//! The emote wheel, its equip-slot popup, and the picker that chooses which emote each slot plays.
mod layout;

use std::{collections::HashMap, sync::Arc};

use cosmetics::emotes::Item;
use json_ui::{
    CollectionItem, DataSource, HitKind, InputMode, ResolvedControl, Scalar, SelectionWheelMeta,
    ViewState,
};
use launcher::menu::settings_options::{EMOTE_SLOT_COUNT, SettingsOptions, key_name};
use semantic_input::PhysicalControl;
use ui::{FONT_DESIGN_PIXEL_TEXELS, IconRef, UiPoint};
use ui_engine::cached_screen::CachedScreen;
use ui_engine::engine::{
    FormEngine, ScreenArt,
    screen::{PaintError, PaintFrame},
};
use ui_engine::frame::EngineFrame;

use crate::regions::window_rect;

pub use layout::{install, replaced, uninstall};

pub const EMOTE_SCREEN: &str = "persona_emote.emote_wheel_screen";
pub const EMOTE_EQUIP_POPUP: &str = "persona_popups.popup_dialog__emote_equip_slot_editor";
pub const EMOTE_PICKER_SCREEN: &str = "cinnabar_emotes.picker_screen";

pub const PICKER_COLUMNS: usize = 3;
pub const PICKER_ROWS: usize = 3;
/// How many emotes the picker lists at once.
pub const PICKER_PAGE_SIZE: usize = PICKER_COLUMNS * PICKER_ROWS;
/// Every emote the picker can show dancing: the wheel's slots, then the listed choices.
pub const EMOTE_PREVIEW_COUNT: usize = EMOTE_SLOT_COUNT + PICKER_PAGE_SIZE;

/// Each slot's column and row in the wheel's three-by-three grid, whose centre is empty.
pub const SLOT_CELLS: [[usize; 2]; EMOTE_SLOT_COUNT] = [
    [1, 0],
    [2, 1],
    [1, 2],
    [0, 1],
    [2, 0],
    [2, 2],
    [0, 2],
    [0, 0],
];

const CHOICE_BUTTON: &str = "button.cinnabar_emotes_choice";
const PREVIOUS_PAGE_BUTTON: &str = "button.cinnabar_emotes_previous";
const NEXT_PAGE_BUTTON: &str = "button.cinnabar_emotes_next";

/// The texture name the emote at `index` binds, which resolves to that emote's own preview.
fn preview_texture(index: usize) -> String {
    format!("textures/ui/cinnabar_emote_preview_{index}")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmoteHit {
    Slot(usize),
    /// An emote on the picker's current page.
    Choice(usize),
    ChangeEmotes,
    PreviousPage,
    NextPage,
    Close,
}

/// How the wheel on screen arranges the slots it shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WheelLayout {
    /// Every slot, in the tiles of [`SLOT_CELLS`].
    #[default]
    Tiles,
    /// A server pack's own wheel: this many slices, clockwise from the top.
    Slices(usize),
}

impl WheelLayout {
    fn of(wheel: &ResolvedControl) -> Self {
        if layout::is_tiled(wheel) {
            Self::Tiles
        } else {
            let slices = SelectionWheelMeta::read(wheel).slice_count;
            Self::Slices(slices.clamp(1, EMOTE_SLOT_COUNT))
        }
    }

    /// How many slots the wheel shows, counted from the first.
    pub fn slot_count(self) -> usize {
        match self {
            Self::Tiles => EMOTE_SLOT_COUNT,
            Self::Slices(count) => count,
        }
    }
}

/// The wheel's cached layout, last frame, pointer and input device.
#[derive(Default)]
pub struct EmoteScreen {
    screen: CachedScreen,
    /// The layouts of the wheel and of the equip popup.
    wheels: [WheelLayout; 2],
    /// Whether the last frame drew the equip popup.
    equipping: bool,
    frame: Option<EngineFrame>,
    pointer: Option<UiPoint>,
    input_mode: InputMode,
}

/// The emote wheel or equip popup, as the client's emote state shows it.
pub struct EmoteInput<'a> {
    pub settings: &'a SettingsOptions,
    pub equipping: bool,
    pub catalog_page: Option<(usize, usize)>,
    pub equipping_emote: Option<Item>,
    pub selected_slot: Option<usize>,
    pub slots: &'a [Option<Item>],
    /// The picker, while it is open over the wheel.
    pub picker: Option<EmotePicker>,
    /// The live preview of each slot's emote, then of each of the picker's choices.
    pub previews: [Option<IconRef>; EMOTE_PREVIEW_COUNT],
}

/// The page of owned emotes the picker lists.
#[derive(Clone, Copy, Debug, Default)]
pub struct EmotePicker {
    pub choices: [Option<Item>; PICKER_PAGE_SIZE],
    pub page: usize,
    pub page_count: usize,
    /// The choice under the pointer, or the one the keyboard or controller reached.
    pub focused: Option<usize>,
}

impl EmoteScreen {
    /// Paints the wheel, the equip popup while equipping, or the picker while it is open.
    pub fn paint(
        &mut self,
        engine: &FormEngine,
        input: EmoteInput<'_>,
        frame: &mut PaintFrame<'_>,
    ) -> Result<(), PaintError> {
        let images: HashMap<_, _> = input
            .previews
            .into_iter()
            .enumerate()
            .filter_map(|(index, icon)| Some((preview_texture(index), icon?)))
            .collect();
        let hovered = self.pointer.and_then(|point| {
            let frame = self.frame.as_ref()?;
            frame
                .hits
                .iter()
                .rev()
                .find(|region| {
                    window_rect(region, frame.scale, frame.origin)
                        .is_some_and(|bounds| bounds.contains(point))
                })
                .map(|region| region.key.clone())
        });
        let focused = self.frame.as_ref().and_then(|frame| {
            frame
                .hits
                .iter()
                .find(|hit| hit.kind == HitKind::SelectionWheel)
                .map(|hit| hit.key.clone())
        });
        let view = ViewState {
            hovered,
            focused,
            ..Default::default()
        };
        let translate = frame.translate;
        let mut data = emote_data(&input, self.input_mode, &|key| {
            translate(key).map(|text| text.to_string())
        });
        let context = context(engine.context());
        let catalog = Arc::clone(engine.catalog());
        let px = frame.metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
        let language = frame.language;
        let art = ScreenArt {
            view: Some(&view),
            images: Some(&images),
            ..Default::default()
        };
        let reference = if input.picker.is_some() {
            EMOTE_PICKER_SCREEN
        } else if input.equipping {
            EMOTE_EQUIP_POPUP
        } else {
            EMOTE_SCREEN
        };
        let instructions = if input.picker.is_some() {
            picker_instructions(self.input_mode, input.settings)
        } else {
            instructions(
                self.input_mode,
                self.wheels[0].slot_count(),
                input.catalog_page,
                input.equipping,
                input.settings,
            )
        };
        data.set_global(
            "#emote_screen_instructions",
            Scalar::Text(instructions.clone()),
        );
        let translate = |key: &str| {
            if matches!(
                key,
                "emotes.instructions_keyboard" | "emotes.instructions_touch"
            ) {
                Some(Arc::<str>::from(instructions.as_str()))
            } else if key == "emotes.change_emotes" && input.catalog_page.is_some() {
                Some(Arc::<str>::from("Next page"))
            } else {
                translate(key)
            }
        };
        let mut renderers = [];
        let mut translated_frame = frame.with_renderers(&mut renderers);
        translated_frame.translate = &translate;
        self.equipping = input.equipping;
        let screen = &mut self.screen;
        self.frame = engine.draw(art, &mut translated_frame, |env, root| {
            screen.render_with(
                reference,
                &catalog,
                &context,
                data,
                (root, px, language),
                env,
                &view,
            )
        })?;
        Ok(())
    }

    /// What a press at `point` hits on the last painted wheel.
    pub fn hit_test(&self, point: UiPoint) -> Option<EmoteHit> {
        let frame = self.frame.as_ref()?;
        for region in frame.hits.iter().rev().filter(|region| region.enabled) {
            if !window_rect(region, frame.scale, frame.origin)
                .is_some_and(|bounds| bounds.contains(point))
            {
                continue;
            }
            if let Some(wheel) = &region.widget.selection_wheel {
                let point = [
                    f64::from((point.x() - frame.origin[0]) / frame.scale),
                    f64::from((point.y() - frame.origin[1]) / frame.scale),
                ];
                let rect = [region.rect.x, region.rect.y, region.rect.w, region.rect.h];
                return match self.wheels[usize::from(self.equipping)] {
                    WheelLayout::Tiles => slot_at(rect, point),
                    WheelLayout::Slices(_) => wheel.slice_at_rect(rect, point),
                }
                .map(EmoteHit::Slot);
            }
            match region.pressed.as_deref() {
                Some(CHOICE_BUTTON) => return region.collection_index.map(EmoteHit::Choice),
                Some(PREVIOUS_PAGE_BUTTON) => return Some(EmoteHit::PreviousPage),
                Some(NEXT_PAGE_BUTTON) => return Some(EmoteHit::NextPage),
                Some("button.dressing_room") => return Some(EmoteHit::ChangeEmotes),
                Some(
                    "button.menu_exit"
                    | "button.emote_wheel_exit_non_gamepad"
                    | "button.close_dialog"
                    | "button.close_emote_popup",
                ) => return Some(EmoteHit::Close),
                _ => {}
            }
        }
        None
    }

    /// Whether the pointer changed.
    pub fn set_pointer(&mut self, pointer: Option<UiPoint>) -> bool {
        std::mem::replace(&mut self.pointer, pointer) != pointer
    }

    /// Last active device; stationary cursor coordinates preserve modality.
    pub fn set_input_mode(&mut self, mode: InputMode) {
        self.input_mode = mode;
    }

    /// The layouts of the current packs' wheel and of their equip popup, in that order.
    pub fn wheel_layout(&self) -> [WheelLayout; 2] {
        self.wheels
    }

    pub fn frame(&self) -> Option<&EngineFrame> {
        self.frame.as_ref()
    }

    pub fn close(&mut self) {
        self.frame = None;
        self.pointer = None;
    }

    /// Reads which wheels the packs now supply, before any input can reach their slots.
    pub fn pack_changed(&mut self, engine: &FormEngine) {
        let context = context(engine.context());
        let layout = |reference| {
            let screen = json_ui::resolve(engine.catalog(), reference, &context).control;
            screen.as_ref().and_then(find_wheel).map(WheelLayout::of)
        };
        let wheel = layout(EMOTE_SCREEN).unwrap_or_default();
        self.wheels = [wheel, layout(EMOTE_EQUIP_POPUP).unwrap_or(wheel)];
    }
}

/// The variables every emote screen resolves with. Changing emotes works without the Marketplace.
fn context(base: &json_ui::Context) -> json_ui::Context {
    let store_disabled = json_ui::vanilla::Variable::StoreDisabled.key();
    let grid = serde_json::json!([PICKER_COLUMNS, PICKER_ROWS]);
    base.clone()
        .with_flag(store_disabled, false)
        .with_var("cinnabar_emote_grid", grid)
}

/// The wheel the resolved emote `screen` shows.
fn find_wheel(screen: &ResolvedControl) -> Option<&ResolvedControl> {
    screen.find(&|one| one.control_type.as_deref() == Some("selection_wheel"))
}

/// The slot whose square tile covers `point` in the wheel at `[x, y, width, height]`.
fn slot_at([x, y, width, height]: [f64; 4], point: [f64; 2]) -> Option<usize> {
    let cell = |offset: f64, side: f64| {
        let cell = (offset / side * 3.0).floor();
        (0.0..3.0).contains(&cell).then_some(cell as usize)
    };
    let cell = [cell(point[0] - x, width)?, cell(point[1] - y, height)?];
    SLOT_CELLS.iter().position(|slot| *slot == cell)
}

/// Names the controls available in the current wheel stage and input device.
pub fn instructions(
    mode: InputMode,
    slot_count: usize,
    page: Option<(usize, usize)>,
    equipping: bool,
    settings: &SettingsOptions,
) -> String {
    if let Some((page, count)) = page {
        let next = match mode {
            InputMode::Mouse => "Tab: more",
            InputMode::Gamepad => "RB: more",
            InputMode::Touch => "Next page",
        };
        format!("Choose ({}/{}). {next}", page + 1, count)
    } else if equipping {
        "Choose a wheel slot".to_owned()
    } else {
        match mode {
            InputMode::Mouse => return format!("1–{slot_count}: play. C: catalog"),
            InputMode::Gamepad => {
                let [play, catalog] = [0, 2].map(|code| gamepad_button(settings, code));
                return format!("D-pad/{play}: play. {catalog}: catalog");
            }
            InputMode::Touch => "Tap an emote or Change Emotes",
        }
        .to_owned()
    }
}

/// Names the picker's controls on the current input device.
fn picker_instructions(mode: InputMode, settings: &SettingsOptions) -> String {
    match mode {
        InputMode::Mouse => {
            "Click a slot, then its emote.\nClick the emote again to remove it.".to_owned()
        }
        InputMode::Gamepad => {
            let choose = gamepad_button(settings, 0);
            format!("LB/RB: choose a slot.\n{choose}: set or remove its emote.")
        }
        InputMode::Touch => {
            "Tap a slot, then its emote.\nTap the emote again to remove it.".to_owned()
        }
    }
}

fn gamepad_button(settings: &SettingsOptions, code: u8) -> String {
    key_name(settings.swap_gamepad_control(PhysicalControl::GamepadButton(code)))
}

fn emote_data(
    state: &EmoteInput<'_>,
    input_mode: InputMode,
    translate: &impl Fn(&str) -> Option<String>,
) -> DataSource {
    let mut data = DataSource::new();
    data.set_strict(true);
    let picker = state.picker.unwrap_or_default();
    for (name, value) in [
        ("#is_using_mouse", input_mode == InputMode::Mouse),
        ("#is_using_keyboard", input_mode == InputMode::Mouse),
        ("#is_touch_mode", input_mode == InputMode::Touch),
        ("#is_using_gamepad", input_mode == InputMode::Gamepad),
        (
            "#is_using_gamepad_override",
            input_mode == InputMode::Gamepad,
        ),
        ("#dressing_room_button_visible", !state.equipping),
        (
            "#slot_keys_visible",
            state.picker.is_some() || input_mode == InputMode::Mouse,
        ),
        ("#emote_pages_visible", picker.page_count > 1),
        ("#no_emotes", picker.choices.iter().all(Option::is_none)),
    ] {
        data.set_global(name, Scalar::Bool(value));
    }
    let selected = state
        .selected_slot
        .and_then(|slot| state.slots.get(slot).copied().flatten());
    data.set_global(
        "#emote_name",
        Scalar::Text(selected.map_or(String::new(), |emote| emote.label().to_owned())),
    );
    let chosen = state.equipping_emote.map_or("", |emote| emote.label());
    data.set_global("#emote_popup_title", Scalar::Text(chosen.to_owned()));
    for (name, key) in [
        (
            "#emote_screen_instructions",
            if input_mode == InputMode::Gamepad {
                "emote_wheel.gamepad_helper.select"
            } else {
                "emotes.instructions_keyboard"
            },
        ),
        ("#emote_screen_exit", "controller.buttonTip.back"),
    ] {
        data.set_global(name, Scalar::Text(translate(key).unwrap_or_default()));
    }
    if let Some((page, count)) = state.catalog_page {
        data.set_global(
            "#emote_screen_instructions",
            Scalar::Text(format!(
                "Choose an emote ({}/{}). Tab / RB: next page",
                page + 1,
                count
            )),
        );
    }
    let page = format!("{}/{}", picker.page + 1, picker.page_count);
    data.set_global("#emote_page", Scalar::Text(page));
    data.set_control_values(
        "emote_wheel",
        [(
            "#hover_slice".to_owned(),
            Scalar::Num(state.selected_slot.map_or(-1.0, |slot| slot as f64)),
        )]
        .into_iter()
        .collect(),
    );
    for (index, emote) in state.slots.iter().enumerate() {
        data.set_indexed_global(index, "#emote_is_valid", Scalar::Bool(emote.is_some()));
        data.set_indexed_global(
            index,
            "#image_is_valid",
            Scalar::Bool(emote.is_some() && state.previews.get(index).is_some_and(Option::is_some)),
        );
        data.set_indexed_global(index, "#emote_image", Scalar::Text(preview_texture(index)));
        data.set_indexed_global(
            index,
            "#emote_image_file_system",
            Scalar::Text("InAppPackage".to_owned()),
        );
        data.set_indexed_global(
            index,
            "#emote_index_name",
            Scalar::Text(emote.map_or(String::new(), |emote| emote.label().to_owned())),
        );
    }
    if state.picker.is_some() {
        data.set_collection("cinnabar_emotes", choice_items(state, &picker));
    }
    data
}

/// Each listed emote with its name, its preview and the number of the slot that plays it.
fn choice_items(state: &EmoteInput<'_>, picker: &EmotePicker) -> Vec<CollectionItem> {
    picker
        .choices
        .iter()
        .enumerate()
        .map(|(index, emote)| {
            let slot = emote.and_then(|emote| {
                let equipped = |slot: &Option<Item>| *slot == Some(emote);
                state.slots.iter().position(equipped)
            });
            CollectionItem::default()
                .with("#emote_listed", Scalar::Bool(emote.is_some()))
                .with(
                    "#emote_image",
                    Scalar::Text(preview_texture(EMOTE_SLOT_COUNT + index)),
                )
                .with(
                    "#emote_choice_name",
                    Scalar::Text(emote.map_or("", |emote| emote.label()).to_owned()),
                )
                .with(
                    "#emote_choice_slot",
                    Scalar::Text(slot.map_or(String::new(), |slot| (slot + 1).to_string())),
                )
                .with(
                    "#emote_is_current",
                    Scalar::Bool(slot.is_some() && slot == state.selected_slot),
                )
                .with(
                    "#emote_is_focused",
                    Scalar::Bool(picker.focused == Some(index)),
                )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::settings_options::SettingId;

    #[test]
    fn controller_instructions_follow_both_button_swaps() {
        for (swap_ab, swap_xy, accept, catalog) in [
            (false, false, "A", "Y"),
            (true, false, "B", "Y"),
            (false, true, "A", "X"),
            (true, true, "B", "X"),
        ] {
            let mut settings = SettingsOptions::default();
            settings.set(SettingId::SwapGamepadAbButtons.index(), i32::from(swap_ab));
            settings.set(SettingId::SwapGamepadXyButtons.index(), i32::from(swap_xy));
            assert_eq!(
                instructions(InputMode::Gamepad, EMOTE_SLOT_COUNT, None, false, &settings),
                format!("D-pad/{accept}: play. {catalog}: catalog"),
                "swap_ab={swap_ab}, swap_xy={swap_xy}"
            );
            assert_eq!(
                picker_instructions(InputMode::Gamepad, &settings),
                format!("LB/RB: choose a slot.\n{accept}: set or remove its emote."),
            );
        }
    }

    #[test]
    fn button_swaps_preserve_other_device_and_wheel_stage_instructions() {
        for swap_ab in [0, 1] {
            for swap_xy in [0, 1] {
                let mut settings = SettingsOptions::default();
                settings.set(SettingId::SwapGamepadAbButtons.index(), swap_ab);
                settings.set(SettingId::SwapGamepadXyButtons.index(), swap_xy);
                for (mode, page, equipping, expected) in [
                    (InputMode::Mouse, None, false, "1–8: play. C: catalog"),
                    (
                        InputMode::Touch,
                        None,
                        false,
                        "Tap an emote or Change Emotes",
                    ),
                    (
                        InputMode::Gamepad,
                        Some((1, 3)),
                        false,
                        "Choose (2/3). RB: more",
                    ),
                    (
                        InputMode::Mouse,
                        Some((0, 2)),
                        false,
                        "Choose (1/2). Tab: more",
                    ),
                    (
                        InputMode::Touch,
                        Some((0, 1)),
                        false,
                        "Choose (1/1). Next page",
                    ),
                    (InputMode::Gamepad, None, true, "Choose a wheel slot"),
                ] {
                    assert_eq!(
                        instructions(mode, EMOTE_SLOT_COUNT, page, equipping, &settings),
                        expected
                    );
                }
            }
        }
    }

    #[test]
    fn a_full_page_fills_the_pickers_rows_at_every_size() {
        let mut catalog = json_ui::Catalog::default();
        let common = r#"{
            "namespace": "common",
            "button": {
                "type": "button",
                "size": [10, 10],
                "button_mappings": [{
                    "from_button_id": "button.menu_select",
                    "to_button_id": "$pressed_button_name",
                    "mapping_type": "pressed"
                }]
            },
            "empty_panel": { "type": "panel" }
        }"#;
        catalog.overlay_text("ui/common.json", common);
        install(&mut catalog);
        let context = context(&crate::menu_screens::retail_context());
        let choices = json_ui::resolve(&catalog, "cinnabar_emotes.choices", &context).control;
        let listed = CollectionItem::default().with("#emote_listed", Scalar::Bool(true));
        let mut data = DataSource::new();
        data.set_collection("cinnabar_emotes", vec![listed; PICKER_PAGE_SIZE]);
        let library = json_ui::CatalogLibrary {
            catalog: &catalog,
            context: &context,
        };
        let bound = json_ui::bind(&choices.unwrap(), &data, &library);
        let env = json_ui::LayoutEnv {
            text: &crate::test_support::FixedText,
            textures: &crate::test_support::NoTextures,
        };
        for side in (60..=240).map(f64::from) {
            let laid = json_ui::layout(&bound, [side; 2], &env);
            let hits = json_ui::hit_regions(&laid);
            let cells: Vec<_> = hits
                .iter()
                .filter(|hit| hit.pressed.as_deref() == Some(CHOICE_BUTTON))
                .map(|hit| {
                    let rect = hit.rect;
                    let middle = [rect.x + rect.w / 2.0, rect.y + rect.h / 2.0];
                    let cell = middle.map(|at| (at / side * 3.0).floor() as usize);
                    (hit.collection_index.unwrap(), cell)
                })
                .collect();
            let expected: Vec<_> = (0..PICKER_PAGE_SIZE)
                .map(|index| (index, [index % PICKER_COLUMNS, index / PICKER_COLUMNS]))
                .collect();
            assert_eq!(cells, expected, "{side} units wide");
        }
    }

    #[test]
    fn every_tile_around_the_empty_centre_is_one_slot() {
        let wheel = [100.0, 50.0, 300.0, 300.0];
        for (slot, cell) in SLOT_CELLS.into_iter().enumerate() {
            // Points near a tile's corners belong to it as much as its middle does.
            for inset in [1.0, 50.0, 99.0] {
                let [x, y] = cell.map(|cell| cell as f64 * 100.0 + inset);
                assert_eq!(slot_at(wheel, [100.0 + x, 50.0 + y]), Some(slot));
            }
        }
        for outside in [[250.0, 200.0], [99.0, 200.0], [250.0, 351.0]] {
            assert_eq!(slot_at(wheel, outside), None);
        }
    }
}
