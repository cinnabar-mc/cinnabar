//! The emote wheel, and the picker that chooses which emote each of its slots plays.
mod layout;

use std::{collections::HashMap, sync::Arc};

use cosmetics::emotes::Item;
use json_ui::{
    CollectionItem, DataSource, HitKind, InputMode, Scalar, SelectionWheelMeta, ViewState,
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

pub use layout::install;

pub const EMOTE_SCREEN: &str = "persona_emote.emote_wheel_screen";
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
    fn of(wheel: &SelectionWheelMeta) -> Self {
        if layout::is_tiled(wheel) {
            Self::Tiles
        } else {
            Self::Slices(wheel.slice_count.clamp(1, EMOTE_SLOT_COUNT))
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
    wheel: WheelLayout,
    frame: Option<EngineFrame>,
    pointer: Option<UiPoint>,
    input_mode: InputMode,
}

/// The emote wheel, or the picker over it, as the client's emote state shows it.
pub struct EmoteInput<'a> {
    pub settings: &'a SettingsOptions,
    pub selected_slot: Option<usize>,
    pub slots: &'a [Option<Item>; EMOTE_SLOT_COUNT],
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
    /// Paints the wheel, or the picker while it is open.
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
        let instructions = instructions(
            self.input_mode,
            self.wheel,
            input.picker.is_some(),
            input.settings,
        );
        let data = emote_data(&input, self.input_mode, &instructions, &|key| {
            translate(key).map(|text| text.to_string())
        });
        let context = engine
            .context()
            .clone()
            .with_flag(json_ui::vanilla::Variable::StoreDisabled.key(), false)
            .with_var(
                "cinnabar_emote_grid",
                serde_json::json!([PICKER_COLUMNS, PICKER_ROWS]),
            )
            .with_var("cinnabar_emote_choice_size", layout::choice_size());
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
        } else {
            EMOTE_SCREEN
        };
        let translate = |key: &str| {
            if matches!(
                key,
                "emotes.instructions_keyboard" | "emotes.instructions_touch"
            ) {
                Some(Arc::<str>::from(instructions.as_str()))
            } else {
                translate(key)
            }
        };
        let mut renderers = [];
        let mut translated_frame = frame.with_renderers(&mut renderers);
        translated_frame.translate = &translate;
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
        if let Some(wheel) = self.frame.as_ref().and_then(|frame| {
            frame
                .hits
                .iter()
                .find_map(|hit| hit.widget.selection_wheel.as_ref())
        }) {
            self.wheel = WheelLayout::of(wheel);
        }
        Ok(())
    }

    /// What a press at `point` hits on the last painted wheel or picker.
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
                return match WheelLayout::of(wheel) {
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
                Some("button.menu_exit" | "button.emote_wheel_exit_non_gamepad") => {
                    return Some(EmoteHit::Close);
                }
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

    /// The layout of the wheel last painted.
    pub fn wheel_layout(&self) -> WheelLayout {
        self.wheel
    }

    pub fn frame(&self) -> Option<&EngineFrame> {
        self.frame.as_ref()
    }

    pub fn close(&mut self) {
        self.frame = None;
        self.pointer = None;
    }

    /// Forgets the last wheel's layout, which a new pack may have replaced.
    pub fn pack_changed(&mut self) {
        self.wheel = WheelLayout::default();
    }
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

/// Names the controls the wheel, or the picker, offers on the current input device.
pub fn instructions(
    mode: InputMode,
    wheel: WheelLayout,
    picking: bool,
    settings: &SettingsOptions,
) -> String {
    let button =
        |code| key_name(settings.swap_gamepad_control(PhysicalControl::GamepadButton(code)));
    match (mode, picking) {
        (InputMode::Mouse, false) => format!("1–{}: play. C: change", wheel.slot_count()),
        (InputMode::Gamepad, false) => {
            format!("D-pad/{}: play. {}: change", button(0), button(2))
        }
        (InputMode::Touch, false) => "Tap an emote or Change Emotes".to_owned(),
        (InputMode::Mouse, true) => {
            "Click a slot, then its emote.\nClick the emote again to remove it.".to_owned()
        }
        (InputMode::Gamepad, true) => {
            format!(
                "LB/RB: choose a slot.\n{}: set or remove its emote.",
                button(0)
            )
        }
        (InputMode::Touch, true) => {
            "Tap a slot, then its emote.\nTap the emote again to remove it.".to_owned()
        }
    }
}

fn emote_data(
    state: &EmoteInput<'_>,
    input_mode: InputMode,
    instructions: &str,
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
        ("#dressing_room_button_visible", state.picker.is_none()),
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
    for (name, text) in [
        (
            "#emote_name",
            selected.map_or("", |emote| emote.label()).to_owned(),
        ),
        ("#emote_screen_instructions", instructions.to_owned()),
        (
            "#emote_screen_exit",
            translate("controller.buttonTip.back").unwrap_or_default(),
        ),
        (
            "#emote_page",
            format!("{}/{}", picker.page + 1, picker.page_count),
        ),
    ] {
        data.set_global(name, Scalar::Text(text));
    }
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
            Scalar::Bool(emote.is_some() && state.previews[index].is_some()),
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
mod tests;
