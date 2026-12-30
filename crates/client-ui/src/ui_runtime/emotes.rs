//! Catalog emotes: the wheel's slots, the picker that fills them, and playback.
use cosmetics::emotes::Item;
use launcher::menu::settings_options::EMOTE_SLOT_COUNT;
use ui::UiAction;
use ui_screens::emote_screen::{
    EMOTE_PREVIEW_COUNT, EmoteHit, EmotePicker, PICKER_COLUMNS, PICKER_PAGE_SIZE, SLOT_CELLS,
    WheelLayout,
};

/// The slots clockwise from the top.
const CLOCKWISE: [usize; EMOTE_SLOT_COUNT] = [0, 4, 1, 5, 2, 6, 3, 7];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EmotePlayback {
    pub emote: Item,
    pub start_millis: u64,
    /// Distinguishes repeated starts even when the render clock has not advanced.
    pub revision: u64,
}

impl EmotePlayback {
    pub fn elapsed(self, now_millis: u64) -> f64 {
        now_millis.saturating_sub(self.start_millis) as f64 / 1_000.0
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    #[default]
    Closed,
    Wheel,
    Picker,
}

#[derive(Clone, Debug)]
pub struct EmoteState {
    slots: [Option<Item>; EMOTE_SLOT_COUNT],
    mode: Mode,
    /// The layouts of the wheel and of the picker's.
    wheels: [WheelLayout; 2],
    /// The highlighted slot, which the picker fills.
    selected: Option<usize>,
    /// The highlighted choice on the picker's page.
    focused: Option<usize>,
    playback: Option<EmotePlayback>,
    playback_revision: u64,
    catalog: Vec<Item>,
    catalog_page: usize,
    preferences: Option<[Option<String>; EMOTE_SLOT_COUNT]>,
}

impl Default for EmoteState {
    fn default() -> Self {
        let mut slots = [None; EMOTE_SLOT_COUNT];
        for (slot, emote) in slots.iter_mut().zip(Item::owned()) {
            *slot = Some(emote);
        }
        Self {
            slots,
            mode: Mode::Closed,
            wheels: Default::default(),
            selected: None,
            focused: None,
            playback: None,
            playback_revision: 0,
            catalog: Vec::new(),
            catalog_page: 0,
            preferences: None,
        }
    }
}

impl EmoteState {
    /// Retires selection and playback while retaining equipped choices and pending preferences.
    pub(super) fn next_session(&mut self) -> Self {
        Self {
            slots: self.slots,
            playback_revision: self.playback_revision,
            catalog: std::mem::take(&mut self.catalog),
            catalog_page: self.catalog_page,
            preferences: self.preferences.take(),
            ..Self::default()
        }
    }

    pub fn open(&mut self) {
        self.mode = Mode::Wheel;
        self.selected = None;
    }

    pub fn close(&mut self) {
        self.mode = Mode::Closed;
    }
    pub fn is_open(&self) -> bool {
        self.mode != Mode::Closed
    }
    pub fn slots(&self) -> &[Option<Item>; EMOTE_SLOT_COUNT] {
        &self.slots
    }
    pub fn wheel_layout(&self) -> [WheelLayout; 2] {
        self.wheels
    }
    /// The layout of the wheel on screen.
    fn wheel(&self) -> WheelLayout {
        self.wheels[usize::from(self.is_picking())]
    }
    /// Keeps selection, playback and equipping to the slots each wheel shows.
    pub fn set_wheel_layout(&mut self, wheels: [WheelLayout; 2]) {
        self.wheels = wheels;
    }
    pub fn selected_slot(&self) -> Option<usize> {
        self.selected
            .filter(|slot| *slot < self.wheel().slot_count())
    }
    /// Highlights what the pointer moved onto. The picker keeps its slot until another is pressed.
    pub fn hover(&mut self, hit: Option<EmoteHit>) {
        if self.is_picking() {
            self.focused = match hit {
                Some(EmoteHit::Choice(index)) => Some(index),
                _ => None,
            };
        } else {
            self.selected = match hit {
                Some(EmoteHit::Slot(slot)) => Some(slot),
                _ => None,
            };
        }
    }
    /// Opens the picker on the highlighted slot, else the first empty one, or returns to the
    /// wheel.
    pub fn change_emotes(&mut self) {
        if self.is_picking() {
            self.open();
            return;
        }
        self.catalog = Item::owned();
        self.catalog_page = 0;
        self.focused = None;
        self.mode = Mode::Picker;
        let slots = &self.slots[..self.wheel().slot_count()];
        let empty = slots.iter().position(Option::is_none);
        self.selected = self.selected_slot().or(empty).or(Some(0));
    }
    pub fn is_picking(&self) -> bool {
        self.mode == Mode::Picker
    }
    /// The page of owned emotes the open picker lists.
    pub fn picker(&self) -> Option<EmotePicker> {
        self.is_picking().then(|| EmotePicker {
            choices: std::array::from_fn(|index| self.choice(index)),
            page: self.catalog_page,
            page_count: self.page_count(),
            focused: self.focused,
        })
    }
    fn page_count(&self) -> usize {
        self.catalog.len().div_ceil(PICKER_PAGE_SIZE).max(1)
    }
    fn choice(&self, index: usize) -> Option<Item> {
        self.catalog
            .get(self.catalog_page * PICKER_PAGE_SIZE + index)
            .copied()
    }
    /// Turns `pages` pages of the picker, wrapping, without changing slots or playback.
    pub fn turn_page(&mut self, pages: isize) {
        if self.is_picking() {
            self.catalog_page = wrapping_step(self.catalog_page, pages, self.page_count());
            self.focused = None;
        }
    }
    /// Moves the picker to another slot, clockwise for positive `steps`.
    pub fn cycle_slot(&mut self, steps: isize) {
        if let (true, WheelLayout::Slices(count)) = (self.is_picking(), self.wheel()) {
            self.selected = Some(wrapping_step(
                self.selected_slot().unwrap_or(0),
                steps,
                count,
            ));
        } else if self.is_picking() {
            let place = CLOCKWISE
                .iter()
                .position(|slot| Some(*slot) == self.selected)
                .unwrap_or(0);
            self.selected = Some(CLOCKWISE[wrapping_step(place, steps, CLOCKWISE.len())]);
        }
    }
    /// Puts the emote at `index` of the picker's page in the selected slot, trading places with
    /// what is there if another slot had it. Choosing the slot's own emote empties the slot. A slot
    /// the wheel hides gives its emote up but receives none.
    pub fn choose(&mut self, index: usize) {
        let (true, Some(slot)) = (self.is_picking(), self.selected_slot()) else {
            return;
        };
        let Some(emote) = self
            .choice(index)
            .filter(|emote| Item::owned().contains(emote))
        else {
            return;
        };
        self.focused = Some(index);
        match self.slots.iter().position(|value| *value == Some(emote)) {
            Some(current) if current == slot => self.slots[slot] = None,
            Some(previous) if previous < self.wheel().slot_count() => {
                self.slots.swap(previous, slot);
            }
            hidden => {
                if let Some(hidden) = hidden {
                    self.slots[hidden] = None;
                }
                self.slots[slot] = Some(emote);
            }
        }
        self.preferences = Some(
            self.slots
                .map(|value| value.map(|emote| emote.id().to_owned())),
        );
    }
    /// The emotes on screen, in the order of their previews: the slots, then the picker's choices.
    pub fn previewed(&self) -> [Option<Item>; EMOTE_PREVIEW_COUNT] {
        std::array::from_fn(|index| match index.checked_sub(EMOTE_SLOT_COUNT) {
            None => self.slots[index],
            Some(choice) if self.is_picking() => self.choice(choice),
            Some(_) => None,
        })
    }
    pub fn playback(&self) -> Option<EmotePlayback> {
        self.playback
    }
    pub fn stop(&mut self) {
        self.playback = None;
    }

    /// Plays the wheel's emote at `slot`, or points the picker at that slot.
    pub fn activate_slot(&mut self, slot: usize, now_millis: u64) -> Option<Item> {
        if !self.is_open() || slot >= self.wheel().slot_count() {
            return None;
        }
        self.selected = Some(slot);
        if self.is_picking() {
            return None;
        }
        let emote = self.slots[slot].filter(|emote| Item::owned().contains(emote))?;
        self.playback_revision = self.playback_revision.wrapping_add(1);
        self.playback = Some(EmotePlayback {
            revision: self.playback_revision,
            emote,
            start_millis: now_millis,
        });
        self.close();
        Some(emote)
    }

    /// Carries out a press on the wheel or picker.
    pub fn press(&mut self, hit: EmoteHit, now_millis: u64) -> Option<Item> {
        match hit {
            EmoteHit::Slot(slot) => return self.activate_slot(slot, now_millis),
            EmoteHit::Choice(index) => self.choose(index),
            EmoteHit::ChangeEmotes => self.change_emotes(),
            EmoteHit::PreviousPage => self.turn_page(-1),
            EmoteHit::NextPage => self.turn_page(1),
            EmoteHit::Close => return self.handle_action(UiAction::Cancel, now_millis),
        }
        None
    }

    pub fn handle_action(&mut self, action: UiAction, now_millis: u64) -> Option<Item> {
        if !self.is_open() {
            return None;
        }
        match action {
            UiAction::Cancel if self.is_picking() => self.open(),
            UiAction::Cancel => self.close(),
            UiAction::Accept if self.is_picking() => {
                if let Some(index) = self.focused {
                    self.choose(index);
                }
            }
            UiAction::Accept => {
                return self.activate_slot(self.selected_slot().unwrap_or(0), now_millis);
            }
            UiAction::Navigate(step) if step != [0, 0] => {
                if self.is_picking() {
                    self.move_focus(step);
                } else {
                    self.selected = Some(next_slot(self.wheel(), self.selected_slot(), step));
                }
            }
            _ => {}
        }
        None
    }

    /// Moves the picker's highlight, turning the page past its left and right edges.
    fn move_focus(&mut self, [x, y]: [i8; 2]) {
        let Some(from) = self.focused else {
            self.focused = self.choice(0).map(|_| 0);
            return;
        };
        let (column, row) = (from % PICKER_COLUMNS, from / PICKER_COLUMNS);
        let to = if y < 0 {
            from.checked_sub(PICKER_COLUMNS)
        } else if y > 0 {
            let below = self.choice((row + 1) * PICKER_COLUMNS);
            below.map(|_| from + PICKER_COLUMNS)
        } else if x > 0 && (column + 1 == PICKER_COLUMNS || self.choice(from + 1).is_none()) {
            self.turn_page(1);
            Some(row * PICKER_COLUMNS)
        } else if x < 0 && column == 0 {
            self.turn_page(-1);
            Some(from + PICKER_COLUMNS - 1)
        } else {
            from.checked_add_signed(isize::from(x))
        };
        let last = (0..PICKER_PAGE_SIZE)
            .rev()
            .find(|index| self.choice(*index).is_some());
        self.focused = match to {
            Some(to) if to < PICKER_PAGE_SIZE => last.map(|last| to.min(last)),
            _ => Some(from),
        };
    }

    pub fn apply_preferences(&mut self, saved: Option<&[Option<String>; EMOTE_SLOT_COUNT]>) {
        let available = Item::owned();
        if self
            .playback
            .is_some_and(|playback| !available.contains(&playback.emote))
        {
            self.stop();
        }
        if self.is_picking() && self.catalog != available {
            self.catalog.clone_from(&available);
            self.catalog_page = self.catalog_page.min(self.page_count() - 1);
            self.focused = None;
        }
        let defaults =
            std::array::from_fn(|slot| available.get(slot).map(|emote| emote.id().to_owned()));
        let saved = saved.unwrap_or(&defaults);
        self.slots = saved.clone().map(|value| {
            value
                .as_deref()
                .and_then(Item::from_id)
                .filter(|emote| available.contains(emote))
        });
        for slot in 0..self.slots.len() {
            if self.slots[slot].is_some() && self.slots[..slot].contains(&self.slots[slot]) {
                self.slots[slot] = None;
            }
        }
    }

    pub fn take_preferences(&mut self) -> Option<[Option<String>; EMOTE_SLOT_COUNT]> {
        self.preferences.take()
    }

    pub fn reset(&mut self) {
        self.close();
        self.stop();
        self.selected = None;
    }
}

/// `from` moved by `steps` within `0..count`, wrapping at both ends.
fn wrapping_step(from: usize, steps: isize, count: usize) -> usize {
    (from as isize + steps).rem_euclid(count as isize) as usize
}

/// The slot one step from `from`: across the grid and its empty centre, or around a server
/// pack's ring towards the pressed side, straight across from the opposite one.
fn next_slot(wheel: WheelLayout, from: Option<usize>, step: [i8; 2]) -> usize {
    const CENTRE: [usize; 2] = [1, 1];
    let step = if step[1] != 0 { [0, step[1]] } else { step };
    if let WheelLayout::Slices(count) = wheel {
        let quarter = match step.map(i8::signum) {
            [_, -1] => 0,
            [_, 1] => 2,
            [1, _] => 1,
            _ => 3,
        };
        let side = (quarter * count + 2) / 4 % count;
        let Some(from) = from else { return side };
        let clockwise = (side + count - from) % count;
        return if clockwise == 0 || clockwise * 2 == count {
            side
        } else {
            wrapping_step(from, if clockwise * 2 < count { 1 } else { -1 }, count)
        };
    }
    let advance = |cell: [usize; 2]| -> [usize; 2] {
        std::array::from_fn(|axis| {
            cell[axis]
                .saturating_add_signed(isize::from(step[axis].signum()))
                .min(2)
        })
    };
    let mut cell = advance(from.map_or(CENTRE, |slot| SLOT_CELLS[slot]));
    if cell == CENTRE {
        cell = advance(cell);
    }
    SLOT_CELLS
        .iter()
        .position(|slot| *slot == cell)
        .unwrap_or_default()
}

impl super::UiRuntime {
    pub fn emotes(&self) -> &EmoteState {
        &self.session.emotes
    }
    pub fn emotes_mut(&mut self) -> &mut EmoteState {
        &mut self.session.emotes
    }
}

#[cfg(test)]
mod tests;
