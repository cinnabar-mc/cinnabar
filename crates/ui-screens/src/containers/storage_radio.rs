//! Storage screens retain each radio group's selection, and each plain toggle's state, across
//! rebinds when the server pack supplies them without a controller to answer them.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use json_ui::{DataSource, HitKind, HitRegion};

use crate::container_actions::Widget;

/// A radio group's or plain toggle's key in the screen state, from its `toggle_name`.
fn group_key(name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}

/// The name of a toggle region, and whether it is one of a radio group.
fn toggle_name(region: &HitRegion) -> Option<(&str, bool)> {
    let toggle = region.widget.toggle.as_ref()?;
    (region.kind == HitKind::Toggle)
        .then_some(region.control_name.as_deref())
        .flatten()
        .filter(|name| !name.is_empty())
        .map(|name| (name, toggle.radio))
}

/// The selection a press on `region` makes: its group and the place in the group binding compares,
/// or a plain toggle and whether the press checks it.
pub(super) fn hit(region: &HitRegion) -> Option<Widget> {
    let (name, radio) = toggle_name(region)?;
    Some(Widget::StorageRadio {
        group: group_key(name),
        index: if radio {
            u16::try_from(region.radio_index?).ok()?
        } else {
            u16::from(region.checked == Some(false))
        },
    })
}

/// Applies the held selections to the toggles `hits` drew. One nobody pressed keeps its authored
/// default.
pub(super) fn select(data: &mut DataSource, hits: &[HitRegion], selected: &BTreeMap<u64, u16>) {
    if selected.is_empty() {
        return;
    }
    for (name, radio) in hits.iter().filter_map(toggle_name) {
        match selected.get(&group_key(name)) {
            Some(index) if radio => data.select_radio(name, usize::from(*index)),
            Some(index) => data.set_toggle(name, *index != 0),
            None => {}
        }
    }
}
