//! Tooltip triggers: hovering or focusing one shows the popup above it, or the one below
//! when the first would cross the top of its `tooltip_area`.

use std::collections::BTreeMap;

use super::{Components, descendant, text_of};
use crate::input::HitRegion;
use crate::layout::LaidOut;
use crate::predicate::Scalar;
use crate::tree::ResolvedControl;
use crate::widgets::{enabled, prop_str};

/// The bag value naming the popup a trigger shows, absent while it shows none.
const POPUP_PROPERTY: &str = "#tooltip_popup";

/// A trigger's popups, with the property naming each.
const POPUPS: [(TooltipPopup, &str); 2] = [
    (TooltipPopup::Top, "tooltip_top_content_control"),
    (TooltipPopup::Bottom, "tooltip_bottom_content_control"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TooltipPopup {
    Top,
    Bottom,
}

impl TooltipPopup {
    fn as_str(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }
}

/// What a tooltip trigger's component reads at creation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TooltipMeta {
    top: Option<String>,
    area: Option<String>,
    /// The trigger's own `enabled`, whatever its ancestors'.
    enabled: bool,
    /// The popup a hover starting on this layout shows; `None` without a top popup or an area.
    pub popup: Option<TooltipPopup>,
}

impl TooltipMeta {
    /// The trigger `control` is, if any; [`place_popups`] fills in its popup.
    pub(crate) fn read(control: &ResolvedControl) -> Option<Self> {
        is_trigger(control).then(|| Self {
            top: text_of(control, "tooltip_top_content_control"),
            area: text_of(control, "tooltip_area"),
            enabled: enabled(control),
            popup: None,
        })
    }
}

fn is_trigger(control: &ResolvedControl) -> bool {
    control.control_type.as_deref() == Some("tooltip_trigger")
}

/// Drop the popup a trigger's retained bag still names; a standing component write restores it.
pub(super) fn clear_popup(control: &ResolvedControl, own: &mut BTreeMap<String, Scalar>) {
    if is_trigger(control) {
        own.remove(POPUP_PROPERTY);
    }
}

/// The triggers directly under `control`, whose popups resolve within it.
fn triggers(control: &ResolvedControl) -> impl Iterator<Item = &ResolvedControl> {
    control.children.iter().filter(|child| is_trigger(child))
}

pub(crate) fn holds_trigger(control: &ResolvedControl) -> bool {
    triggers(control).next().is_some()
}

/// The names of the popups the triggers directly under `control` show.
pub(super) fn popup_names(control: &ResolvedControl) -> impl Iterator<Item = &str> {
    triggers(control)
        .flat_map(|trigger| POPUPS.map(|(_, property)| prop_str(trigger, property)))
        .flatten()
}

/// Whether each popup under `control` shows. One that several triggers share shows while
/// any of them shows it.
pub(crate) fn popup_visibility(control: &ResolvedControl) -> Vec<(&ResolvedControl, bool)> {
    let mut popups: Vec<(&ResolvedControl, bool)> = Vec::new();
    for trigger in triggers(control) {
        let showing = prop_str(trigger, POPUP_PROPERTY);
        for (popup, property) in POPUPS {
            let Some(target) = prop_str(trigger, property)
                .and_then(|name| crate::widgets::descendant(control, name))
            else {
                continue;
            };
            let shown = showing == Some(popup.as_str());
            match popups
                .iter_mut()
                .find(|(known, _)| std::ptr::eq(*known, target))
            {
                Some((_, known)) => *known |= shown,
                None => popups.push((target, shown)),
            }
        }
    }
    popups
}

/// Resolves anchors found before any gap in breadth-first order, including hidden siblings.
pub(crate) fn try_place_popups(root: &LaidOut, regions: &mut [HitRegion]) -> bool {
    for hit in regions {
        let Some(meta) = &mut hit.widget.tooltip else {
            continue;
        };
        let (Some(area), Some(top)) = (&meta.area, &meta.top) else {
            continue;
        };
        let Some(parent) = parent_of(root, &hit.key) else {
            return false;
        };
        let (Some(area), Some(top)) = (known_y(root, area), known_y(parent, top)) else {
            return false;
        };
        meta.popup = Some(choice(top, area));
    }
    true
}

/// A missing subtree could contain an earlier match, so stop before its first missing level.
fn known_y(root: &LaidOut, name: &str) -> Option<f64> {
    let mut queue = std::collections::VecDeque::from([Some(root)]);
    while let Some(next) = queue.pop_front() {
        let node = next?;
        if node.control.name == name {
            return Some(node.rect.y);
        }
        if node.children.len() != node.control.children.len() {
            queue.push_back(None);
        } else {
            queue.extend(node.children.iter().map(Some));
        }
    }
    None
}

/// Decide which popup each trigger among `regions` would show. `root` must place hidden
/// controls and every control outside its viewport.
pub(crate) fn place_popups(root: &LaidOut, regions: &mut [HitRegion]) {
    for region in regions {
        if let Some(meta) = &mut region.widget.tooltip {
            meta.popup = placed_popup(root, &region.key, meta);
        }
    }
}

fn placed_popup(root: &LaidOut, key: &str, meta: &TooltipMeta) -> Option<TooltipPopup> {
    let area = named(root, meta.area.as_deref()?)?;
    let top = named(parent_of(root, key)?, meta.top.as_deref()?)?;
    Some(choice(top.rect.y, area.rect.y))
}

/// Only a popup crossing the top of its area flips below the trigger.
fn choice(top: f64, area: f64) -> TooltipPopup {
    if top < area {
        TooltipPopup::Bottom
    } else {
        TooltipPopup::Top
    }
}

/// `node` or its first descendant named `name`, breadth first.
fn named<'n, 'a>(node: &'n LaidOut<'a>, name: &str) -> Option<&'n LaidOut<'a>> {
    if node.control.name == name {
        return Some(node);
    }
    descendant(node, name)
}

/// The parent of the control at layout key `key`.
fn parent_of<'n, 'a>(node: &'n LaidOut<'a>, key: &str) -> Option<&'n LaidOut<'a>> {
    if node.children.iter().any(|child| child.key == key) {
        return Some(node);
    }
    node.children
        .iter()
        .filter(|child| {
            key.strip_prefix(child.key.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
        })
        .find_map(|child| parent_of(child, key))
}

/// Show a popup for each trigger newly in `hovered` or `focused`, and hide those left. The
/// popup chosen on entry stays until the trigger is left. A trigger that is itself disabled
/// ignores both; a disabled ancestor changes nothing.
pub(super) fn follow_hover(
    regions: &[HitRegion],
    hovered: &[String],
    focused: Option<&str>,
    components: &mut Components,
) -> bool {
    let mut changed = false;
    for region in regions {
        let Some(meta) = region.widget.tooltip.as_ref().filter(|meta| meta.enabled) else {
            continue;
        };
        let over = hovered.contains(&region.key) || focused == Some(region.key.as_str());
        let showing = components
            .bag(&region.key)
            .is_some_and(|bag| bag.contains_key(POPUP_PROPERTY));
        if over && !showing {
            if let Some(popup) = meta.popup {
                components.write(&region.key, POPUP_PROPERTY, popup.as_str().into());
                changed = true;
            }
        } else if !over && showing {
            components.unwrite(&region.key, POPUP_PROPERTY);
            changed = true;
        }
    }
    changed
}
