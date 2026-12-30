//! Catalog emotes: native four-slot selection and unique equipped pieces.
use cosmetics::emotes::Item;
use launcher::menu::settings_options::EMOTE_SLOT_COUNT;
use ui::UiAction;
use ui_screens::emote_screen::{SLOT_CELLS, WheelLayout};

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
    Choose,
    Equip,
}

#[derive(Clone, Debug)]
pub struct EmoteState {
    slots: [Option<Item>; EMOTE_SLOT_COUNT],
    mode: Mode,
    /// The layouts of the wheel and of the equip popup.
    wheels: [WheelLayout; 2],
    selected: Option<usize>,
    playback: Option<EmotePlayback>,
    playback_revision: u64,
    catalog: Vec<Item>,
    catalog_page: usize,
    chosen: Option<Item>,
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
            playback: None,
            playback_revision: 0,
            catalog: Vec::new(),
            catalog_page: 0,
            chosen: None,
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
            chosen: self.chosen,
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
    pub fn is_equipping(&self) -> bool {
        self.mode == Mode::Equip
    }
    pub fn slots(&self) -> &[Option<Item>; EMOTE_SLOT_COUNT] {
        &self.slots
    }
    pub fn wheel_layout(&self) -> [WheelLayout; 2] {
        self.wheels
    }
    /// The layout of the wheel this stage shows.
    fn wheel(&self) -> WheelLayout {
        self.wheels[usize::from(self.is_equipping())]
    }
    /// Keeps selection, playback, equipping and catalog pages to the slots each wheel shows.
    pub fn set_wheel_layout(&mut self, wheels: [WheelLayout; 2]) {
        self.wheels = wheels;
        self.catalog_page = self.catalog_page.min(self.page_count() - 1);
    }
    pub fn selected_slot(&self) -> Option<usize> {
        self.selected
            .filter(|slot| *slot < self.wheel().slot_count())
    }
    pub fn hover_slot(&mut self, slot: Option<usize>) {
        self.selected = slot;
    }
    /// Opens a paged list of supported clips the account owns.
    pub fn change_emotes(&mut self) {
        if self.is_choosing() {
            self.next_catalog_page();
            return;
        }
        self.catalog = Item::owned();
        self.catalog_page = 0;
        self.chosen = None;
        self.selected = None;
        self.mode = Mode::Choose;
    }
    /// Reports whether the wheel currently lists catalog choices.
    pub fn is_choosing(&self) -> bool {
        self.mode == Mode::Choose
    }
    /// Returns the chosen clip while selecting its destination slot.
    pub fn equipping_emote(&self) -> Option<Item> {
        self.chosen
    }
    /// Returns the current catalog page and total page count for instructions.
    pub fn catalog_page(&self) -> Option<(usize, usize)> {
        self.is_choosing()
            .then(|| (self.catalog_page, self.page_count()))
    }
    fn page_count(&self) -> usize {
        self.catalog
            .len()
            .div_ceil(self.wheels[0].slot_count())
            .max(1)
    }
    /// Cycles catalog pages without changing equipped slots or playback.
    pub fn next_catalog_page(&mut self) {
        if let Some((page, count)) = self.catalog_page() {
            self.catalog_page = (page + 1) % count;
            self.selected = None;
        }
    }
    /// Lists catalog choices during browsing, otherwise the equipped slots.
    pub fn display_slots(&self) -> [Option<Item>; EMOTE_SLOT_COUNT] {
        if self.is_choosing() {
            let page_size = self.wheels[0].slot_count();
            let page = self.catalog.iter().skip(self.catalog_page * page_size);
            let mut page = page.take(page_size).copied();
            std::array::from_fn(|_| page.next())
        } else {
            self.slots
        }
    }
    pub fn playback(&self) -> Option<EmotePlayback> {
        self.playback
    }
    pub fn stop(&mut self) {
        self.playback = None;
    }

    pub fn activate_slot(&mut self, slot: usize, now_millis: u64) -> Option<Item> {
        if !self.is_open() || slot >= self.wheel().slot_count() {
            return None;
        }
        self.selected = Some(slot);
        if self.is_choosing() {
            self.chosen = self.display_slots()[slot].filter(|emote| Item::owned().contains(emote));
            if self.chosen.is_some() {
                self.mode = Mode::Equip;
                self.selected = None;
            }
            return None;
        }
        if self.is_equipping() {
            let emote = self
                .equipping_emote()
                .filter(|emote| Item::owned().contains(emote))?;
            if self.slots[slot] != Some(emote) {
                if let Some(previous) = self.slots.iter().position(|value| *value == Some(emote)) {
                    self.slots.swap(previous, slot);
                } else {
                    self.slots[slot] = Some(emote);
                }
                self.preferences = Some(
                    self.slots
                        .map(|value| value.map(|emote| emote.id().to_owned())),
                );
            }
            self.mode = Mode::Wheel;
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

    pub fn handle_action(&mut self, action: UiAction, now_millis: u64) -> Option<Item> {
        if !self.is_open() {
            return None;
        }
        match action {
            UiAction::Cancel if self.is_equipping() => self.mode = Mode::Choose,
            UiAction::Cancel if self.is_choosing() => self.mode = Mode::Wheel,
            UiAction::Cancel => self.close(),
            UiAction::Accept => {
                return self.activate_slot(self.selected_slot().unwrap_or(0), now_millis);
            }
            UiAction::Navigate(step) if step != [0, 0] => {
                self.selected = Some(next_slot(self.wheel(), self.selected_slot(), step));
            }
            _ => {}
        }
        None
    }

    pub fn apply_preferences(&mut self, saved: Option<&[Option<String>; EMOTE_SLOT_COUNT]>) {
        let available = Item::owned();
        if self
            .playback
            .is_some_and(|playback| !available.contains(&playback.emote))
        {
            self.stop();
        }
        if self.is_choosing() || self.is_equipping() {
            self.catalog = available.clone();
            self.catalog_page = self.catalog_page.min(self.page_count() - 1);
            if self
                .chosen
                .is_some_and(|chosen| !available.contains(&chosen))
            {
                self.chosen = None;
                self.mode = Mode::Choose;
            }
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
