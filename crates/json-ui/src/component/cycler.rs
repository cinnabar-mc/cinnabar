//! Cyclers and page indicators. An `image_cycler` or `label_cycler` shows one of its
//! entries and turns on its next and previous buttons; a `grid_page_indicator` holds a
//! cell per page of the cycler it names and marks the current one.

use serde_json::Value;

use super::{Components, ScreenEvent, text_of};
use crate::input::{HitRegion, MappingScope, MappingType};
use crate::layout::GRID_TEMPLATE_KEY;
use crate::tree::ResolvedControl;
use crate::widgets::{bound_number, prop_str};

/// The bag value holding a cycler's page, and an indicator's copy of its cycler's.
pub(crate) const PAGE_PROPERTY: &str = "#cycler_page";

/// What a cycler's component reads at creation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CyclerMeta {
    pub pages: usize,
    /// The page the control was laid out on.
    pub page: usize,
    pub next_button: Option<String>,
    pub previous_button: Option<String>,
}

impl CyclerMeta {
    /// The cycler `control` is, if any.
    pub(crate) fn read(control: &ResolvedControl) -> Option<Self> {
        let pages = page_count(control)?;
        Some(Self {
            pages,
            page: page(control).unwrap_or(0).min(pages.saturating_sub(1)),
            next_button: text_of(control, "next_sub_page_button_name"),
            previous_button: text_of(control, "prev_sub_page_button_name"),
        })
    }

    /// The page button `id` turns to from `page`, wrapping at both ends; `None` for other buttons.
    /// A `page` past the end, left by a longer list, counts as the last.
    pub fn turned(&self, id: &str, page: usize) -> Option<usize> {
        let last = self.pages.saturating_sub(1);
        let page = page.min(last);
        if self.next_button.as_deref() == Some(id) {
            Some(if page == last { 0 } else { page + 1 })
        } else if self.previous_button.as_deref() == Some(id) {
            Some(page.checked_sub(1).unwrap_or(last))
        } else {
            None
        }
    }
}

/// A cycler's `images` or `text_labels`; `None` for other controls.
fn entries(control: &ResolvedControl) -> Option<&[Value]> {
    let list = match control.control_type.as_deref()? {
        "image_cycler" => "images",
        "label_cycler" => "text_labels",
        _ => return None,
    };
    let entries: &[Value] = match control.properties.get(list) {
        Some(Value::Array(entries)) => entries,
        _ => &[],
    };
    Some(entries)
}

/// How many pages the cycler `control` has; `None` for other controls.
pub(crate) fn page_count(control: &ResolvedControl) -> Option<usize> {
    entries(control).map(<[Value]>::len)
}

/// The entry a cycler shows, `None` when it has none.
pub(crate) fn current_entry(control: &ResolvedControl) -> Option<&Value> {
    let entries = entries(control)?;
    let last = entries.len().checked_sub(1)?;
    entries.get(page(control).unwrap_or(0).min(last))
}

/// The bound page of a cycler or a linked indicator.
fn page(control: &ResolvedControl) -> Option<usize> {
    bound_number(control, PAGE_PROPERTY).map(|page| page.max(0.0) as usize)
}

/// Whether `region` leaves button and hover events for the controls beneath it, as an
/// enabled cycler does so that every cycler sharing its buttons turns together.
pub(super) fn passes_input(region: &HitRegion) -> bool {
    region.widget.cycler.is_some() && region.enabled
}

/// Turn the cycler at `region` when `id` is one of its buttons.
pub(super) fn turn(region: &HitRegion, id: &str, components: &mut Components) {
    let Some(meta) = &region.widget.cycler else {
        return;
    };
    // Presses in one frame share a layout, so the bag is newer than `meta.page`.
    let page = components
        .bag(&region.key)
        .and_then(|bag| bag.get(PAGE_PROPERTY))
        .and_then(Value::as_u64)
        .map_or(meta.page, |page| page as usize);
    if let Some(turned) = meta.turned(id, page).filter(|turned| *turned != page) {
        components.write(&region.key, PAGE_PROPERTY, Value::from(turned as u64));
    }
}

/// Feed global-scope mapped presses back to cyclers' own global mappings, as the screen
/// feeds such events back in as input. This is how an on-screen arrow turns a page.
pub(super) fn hear_global<'r>(
    regions: impl Iterator<Item = &'r HitRegion>,
    events: &[ScreenEvent],
    components: &mut Components,
) {
    let mut presses = events
        .iter()
        .filter_map(|event| match event {
            ScreenEvent::Button(press)
                if press.interacted && press.scope == MappingScope::Global =>
            {
                Some(press)
            }
            _ => None,
        })
        .peekable();
    if presses.peek().is_none() {
        return;
    }
    let cyclers: Vec<_> = regions.filter(|region| passes_input(region)).collect();
    for press in presses {
        for region in cyclers.iter().filter(|region| region.key != press.key) {
            let heard =
                region.input.mappings.iter().find(|mapping| {
                    mapping.kind == MappingType::Global && mapping.from == press.id
                });
            if let Some(mapping) = heard {
                turn(region, &mapping.to, components);
            }
        }
    }
}

/// The cycler a page indicator names, resolved from the screen root.
pub(crate) fn page_target(control: &ResolvedControl) -> Option<&str> {
    (control.control_type.as_deref() == Some("grid_page_indicator"))
        .then(|| prop_str(control, "cycler_manager_size_control_target"))
        .flatten()
}

/// The names of the descendants each indicator cell shows on and off its page.
pub(super) fn marker_names(control: &ResolvedControl) -> [Option<&str>; 2] {
    if control.control_type.as_deref() != Some("grid_page_indicator") {
        return [None; 2];
    }
    ["grid_item_when_current", "grid_item_when_not_current"].map(|key| prop_str(control, key))
}

/// Which descendants of each cell of a linked indicator show; an indicator without a
/// cycler leaves its cells as authored.
pub(crate) fn page_visibility(control: &ResolvedControl) -> Vec<(&ResolvedControl, bool)> {
    let mut shown = Vec::new();
    let Some(page) = page(control) else {
        return shown;
    };
    let names = marker_names(control);
    let cells = control
        .children
        .iter()
        .filter(|child| !child.properties.contains_key(GRID_TEMPLATE_KEY));
    for (index, cell) in cells.enumerate() {
        mark(cell, names, index == page, &mut 0, &mut shown);
    }
    shown
}

/// Mark the first two named controls of a cell, depth first, without entering a marked one.
fn mark<'a>(
    control: &'a ResolvedControl,
    names: [Option<&str>; 2],
    current: bool,
    found: &mut usize,
    shown: &mut Vec<(&'a ResolvedControl, bool)>,
) {
    if *found >= names.len() {
        return;
    }
    let name = Some(control.name.as_str());
    if let Some(slot) = names.iter().position(|wanted| *wanted == name) {
        shown.push((control, current == (slot == 0)));
        *found += 1;
        return;
    }
    for child in &control.children {
        mark(child, names, current, found, shown);
    }
}
