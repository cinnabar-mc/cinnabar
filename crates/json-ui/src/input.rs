//! Input over a laid-out screen: the interactive regions (buttons, toggles,
//! dropdowns, sliders, edit boxes, scroll views, modal panels) with what the
//! templates say they mean, pointer hit-testing that honours clipping and modal
//! panels, focus order, and `global` button mappings. The engine reports *which*
//! control and mapping fired; the screen's owner decides what that does.

use serde_json::Value;

use crate::emit::RectOut;
use crate::layout::{LaidOut, Rect, SiblingKeys, child_key};
use crate::{FormRender, ResolvedControl, ViewState, widgets};

mod cache;
mod focus;
mod mapping;
mod navigate;

pub use focus::{
    CustomRoute, FOCUS_OVERRIDE_STOP, FocusContainer, FocusDirection, FocusMeta, NavigationMode,
};
pub use mapping::{
    InputComponent, InputMode, InputModeCondition, Mapping, MappingScope, MappingType,
};
pub use navigate::{
    FocusMove, controller_direction_claimed, default_focus, default_focus_where, navigate,
    next_in_order, set_focus,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HitKind {
    Button,
    Toggle,
    /// The toggle that opens a `dropdown`'s content.
    Dropdown,
    Slider,
    EditBox,
    /// A radial selection control with component-owned sector geometry.
    SelectionWheel,
    ScrollView,
    ScrollBox,
    ScrollTrack,
    /// A `modal` input panel: swallows the pointer for everything beneath it.
    Modal,
    /// Any other input panel, a cycler or a tooltip trigger; only one mapping
    /// `button.menu_select` takes the pointer.
    Panel,
    /// A `custom` renderer cell (e.g. a container item) the caller interprets.
    Custom,
    /// A `draggable` control; the caller accumulates its drag in
    /// [`crate::ViewState::drags`] along [`HitRegion::drag_axes`].
    Draggable,
}

impl HitKind {
    /// Kinds that take keyboard/gamepad focus.
    pub fn focusable(self) -> bool {
        matches!(
            self,
            HitKind::Button
                | HitKind::Toggle
                | HitKind::Dropdown
                | HitKind::Slider
                | HitKind::EditBox
                | HitKind::SelectionWheel
        )
    }
}

/// A control's press sound: its `sound_name`, else the first
/// `sounds` entry for a button event on the control's button (or any button).
#[derive(Clone, Debug, PartialEq)]
pub struct ControlSound {
    pub name: String,
    pub volume: f32,
    pub pitch: f32,
    /// `min_seconds_between_plays`; zero never holds a repeat back.
    pub min_seconds: f32,
}

impl ControlSound {
    fn of(control: &crate::ResolvedControl, button: Option<&str>) -> Option<Self> {
        let properties = &control.properties;
        let number = |value: Option<&Value>, fallback: f64| {
            value.and_then(Value::as_f64).unwrap_or(fallback) as f32
        };
        if let Some(name) = properties
            .get("sound_name")
            .and_then(Value::as_str)
            .filter(|name| !name.is_empty())
        {
            return Some(Self {
                name: name.to_owned(),
                volume: number(properties.get("sound_volume"), 1.0),
                pitch: number(properties.get("sound_pitch"), 1.0),
                min_seconds: 0.0,
            });
        }
        properties
            .get("sounds")?
            .as_array()?
            .iter()
            .find(|entry| {
                let event = entry.get("event_type").and_then(Value::as_str);
                let wanted = entry.get("button_name").and_then(Value::as_str);
                event == Some("button_event")
                    && wanted.is_none_or(|wanted| wanted.is_empty() || Some(wanted) == button)
            })
            .and_then(|entry| {
                Some(Self {
                    name: entry
                        .get("sound_name")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())?
                        .to_owned(),
                    volume: number(entry.get("sound_volume"), 1.0),
                    pitch: number(entry.get("sound_pitch"), 1.0),
                    min_seconds: number(entry.get("min_seconds_between_plays"), 0.0),
                })
            })
    }
}

/// One interactive control, in draw order.
#[derive(Clone, Debug, PartialEq)]
pub struct HitRegion {
    pub key: String,
    pub name: String,
    pub kind: HitKind,
    pub rect: RectOut,
    pub clip: RectOut,
    pub layer: i32,
    pub order: usize,
    /// Where `button.menu_select` routes when pressed (`$pressed_button_name`).
    pub pressed: Option<String>,
    /// Whether the control is positioned at the pointer by `follows_cursor`.
    pub follows_cursor: bool,
    /// `toggle_name` / `slider_name` / `text_box_name` / `dropdown_name`, and a scroll view's
    /// `scroll_view_name`, which server Experiences' modals report.
    pub control_name: Option<String>,
    /// The nearest enclosing factory/grid instance index.
    pub collection_index: Option<usize>,
    /// The collection of the nearest enclosing grid cell (e.g. `container_items`).
    pub collection: Option<String>,
    pub enabled: bool,
    pub checked: Option<bool>,
    pub max_length: Option<usize>,
    /// A radio toggle's `toggle_group_forced_index`, its place in the group.
    pub group_index: Option<usize>,
    /// The place in its group a radio toggle compares against the selection.
    pub radio_index: Option<usize>,
    /// The `custom` renderer name for [`HitKind::Custom`].
    pub renderer: Option<String>,
    /// The axes a [`HitKind::Draggable`] region moves along.
    pub drag_axes: [bool; 2],
    pub sound: Option<ControlSound>,
    pub input: InputComponent,
    pub focus: Option<FocusMeta>,
    /// Enclosing collection instances, outermost first: `(collection, index)`.
    pub collections: Vec<(String, usize)>,
    /// The control's own components (toggle, slider, edit box, sounds, …).
    pub widget: crate::component::Widget,
    /// Key of the nearest enclosing `modal` input panel (itself included).
    pub modal_root: Option<String>,
    /// The Cinnabar paint transform from `rect`'s layout coordinates to where it is drawn;
    /// `clip` is already in drawn coordinates.
    pub transform: Option<crate::transform::Affine>,
    /// Animations that move where it is drawn; [`crate::Animator::drawn_hits`] applies them.
    pub anim: Option<std::sync::Arc<crate::anim::NodeAnim>>,
}

impl HitRegion {
    /// Whether `point` hits the region where it is drawn: inside its transformed rect and
    /// its clip. A transform that collapses an axis leaves nothing to hit.
    pub fn contains(&self, point: [f64; 2]) -> bool {
        let inside = |rect: &RectOut, point: [f64; 2]| {
            point[0] >= rect.x
                && point[0] < rect.x + rect.w
                && point[1] >= rect.y
                && point[1] < rect.y + rect.h
        };
        let local = match &self.transform {
            None => point,
            Some(transform) => match transform.inverse() {
                Some(inverse) => inverse.apply(point),
                None => return false,
            },
        };
        inside(&self.rect, local) && inside(&self.clip, point)
    }

    /// `point` in the layout coordinates of `rect`, undoing the region's paint transform, for
    /// positions along a scaled or rotated slider or drag.
    pub fn local(&self, point: [f64; 2]) -> [f64; 2] {
        self.transform
            .and_then(|transform| transform.inverse())
            .map_or(point, |inverse| inverse.apply(point))
    }

    /// Whether focus may land here: an enabled control with an enabled focus component.
    pub fn takes_focus(&self) -> bool {
        self.enabled && self.focus.as_ref().is_some_and(|focus| focus.enabled)
    }

    /// `0..=1` position of `x` across the region, for slider drags.
    pub fn fraction_at(&self, x: f64) -> f64 {
        if self.rect.w <= 0.0 {
            return 0.0;
        }
        ((x - self.rect.x) / self.rect.w).clamp(0.0, 1.0)
    }
}

/// Every visible interactive region under `root`, ordered bottom to top.
pub fn hit_regions(root: &LaidOut) -> Vec<HitRegion> {
    let mut out = Vec::new();
    let mut order = 0usize;
    collect(root, &HitScope::default(), &mut out, &mut order);
    out.sort_by_key(|region| (region.layer, region.order));
    crate::component::place_popups(root, &mut out);
    out
}

/// What a control's hit regions inherit from its ancestors.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct HitScope {
    index: Option<usize>,
    collection: Option<String>,
    modal_root: Option<String>,
    panel: Option<String>,
    /// Enclosing collection items, outermost first.
    chain: Vec<(String, usize)>,
    containers: Vec<FocusContainer>,
}

impl HitScope {
    /// The scope `control` passes its children, and whether it opened a focus
    /// container; its own region reads the same, less that container.
    pub(crate) fn inner(
        &self,
        control: &crate::ResolvedControl,
        key: &str,
        rect: Rect,
    ) -> (std::borrow::Cow<'_, HitScope>, bool) {
        let property = |name: &str| control.properties.get(name);
        let own_index = property("collection_index")
            .and_then(Value::as_u64)
            .map(|index| index as usize);
        let scope = property("collection_scope").and_then(Value::as_str);
        // A `collection_details` binding names its own collection and index.
        let details = property(crate::bind::COLLECTION_NAME_KEY)
            .and_then(Value::as_str)
            .zip(property("#collection_index").and_then(Value::as_f64));
        let modal = widgets::bound_bool(control, "modal").unwrap_or(false);
        let panel = property("collection_name").and_then(Value::as_str);
        let container = FocusContainer::read(control, key, rect.into());
        if own_index.is_none()
            && scope.is_none()
            && details.is_none()
            && !modal
            && panel.is_none()
            && container.is_none()
        {
            return (std::borrow::Cow::Borrowed(self), false);
        }
        let mut inner = self.clone();
        inner.index = own_index.or(inner.index);
        if let Some(scope) = scope {
            inner.collection = Some(scope.to_owned());
        }
        if let Some((at, name)) = own_index.zip(scope.or(self.panel.as_deref())) {
            inner.chain.push((name.to_owned(), at));
        }
        if let Some((name, at)) = details {
            inner.chain.push((name.to_owned(), at as usize));
            inner.index = Some(at as usize);
            inner.collection = Some(name.to_owned());
        }
        if modal {
            inner.modal_root = Some(key.to_owned());
        }
        if let Some(panel) = panel {
            inner.panel = Some(panel.to_owned());
        }
        let opened = container.is_some();
        inner.containers.extend(container);
        (std::borrow::Cow::Owned(inner), opened)
    }
}

fn collect(node: &LaidOut, scope: &HitScope, out: &mut Vec<HitRegion>, order: &mut usize) {
    if !node.visible {
        return;
    }
    let (inner, opened) = scope.inner(node.control, &node.key, node.rect);
    out.extend(region(node, &inner, opened, order));
    for child in &node.children {
        collect(child, &inner, out, order);
    }
}

/// `node`'s own hit region under `inner`, its children's scope.
pub(crate) fn region(
    node: &LaidOut,
    inner: &HitScope,
    opened: bool,
    order: &mut usize,
) -> Option<HitRegion> {
    let control = node.control;
    let kind = kind_of(control)?;
    let input = InputComponent::read(control);
    let text = |key: &str| {
        control
            .properties
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let control_name = match kind {
        HitKind::Toggle => text("toggle_name"),
        HitKind::Dropdown => text("dropdown_name").or_else(|| text("toggle_name")),
        HitKind::Slider => text("slider_name"),
        HitKind::EditBox => text("text_box_name"),
        HitKind::ScrollView => text("scroll_view_name"),
        _ => None,
    };
    let pressed = input
        .pressed_target("button.menu_select")
        .map(str::to_owned);
    let sound = ControlSound::of(control, pressed.as_deref());
    let mut widget = crate::component::Widget::read(node);
    let named_collection = match kind {
        HitKind::Toggle | HitKind::Dropdown => widget
            .toggle
            .as_ref()
            .and_then(|toggle| toggle.grid_collection.as_deref()),
        HitKind::Slider => widget
            .slider
            .as_ref()
            .and_then(|slider| slider.collection.as_deref()),
        HitKind::EditBox => widget
            .edit
            .as_ref()
            .and_then(|edit| edit.grid_collection.as_deref()),
        _ => None,
    }
    .filter(|name| !name.is_empty());
    // A nested renderer has its own index; the widget still edits the named enclosing list.
    // Without a matching item, the widget may declare its own explicit index.
    let collection_index = named_collection.map_or(inner.index, |name| {
        inner
            .chain
            .iter()
            .rev()
            .find(|(collection, _)| collection == name)
            .map(|(_, index)| *index)
            .or_else(|| {
                control
                    .properties
                    .get("collection_index")
                    .and_then(Value::as_u64)
                    .map(|index| index as usize)
            })
            .or_else(|| inner.collection.is_none().then_some(inner.index).flatten())
    });
    let collection = named_collection
        .map(str::to_owned)
        .or_else(|| inner.collection.clone());
    let containers = &inner.containers[..inner.containers.len() - usize::from(opened)];
    let focus = FocusMeta::read(control, containers);
    widget.hover_without_focus = node.enabled
        && input.hover_enabled
        && !focus.as_ref().is_some_and(|focus| focus.enabled)
        && widgets::changes_on_hover(control);
    let region = HitRegion {
        key: node.key.clone(),
        name: control.name.clone(),
        kind,
        rect: node.rect.into(),
        clip: node.paint.clip.unwrap_or(node.clip).into(),
        layer: node.layer,
        order: *order,
        pressed,
        follows_cursor: widgets::bound_bool(control, "follows_cursor").unwrap_or(false),
        control_name,
        collection_index,
        collection,
        enabled: node.enabled,
        checked: matches!(kind, HitKind::Toggle | HitKind::Dropdown)
            .then(|| widgets::toggle_checked(control)),
        max_length: control
            .properties
            .get("max_length")
            .and_then(Value::as_u64)
            .map(|length| length as usize),
        group_index: control
            .properties
            .get("toggle_group_forced_index")
            .and_then(Value::as_f64)
            .filter(|index| *index >= 0.0)
            .map(|index| index as usize),
        radio_index: control
            .properties
            .get(crate::bind::radio::RADIO_INDEX_KEY)
            .and_then(Value::as_u64)
            .map(|index| index as usize),
        renderer: (kind == HitKind::Custom)
            .then(|| text("renderer"))
            .flatten(),
        drag_axes: crate::layout::draggable_axes(control),
        sound,
        focus,
        widget,
        collections: inner.chain.clone(),
        input,
        modal_root: inner.modal_root.clone(),
        transform: node.paint.transform,
        anim: node.anim.clone(),
    };
    *order += 1;
    Some(region)
}

fn kind_of(control: &ResolvedControl) -> Option<HitKind> {
    if control.control_type.as_deref() != Some("scrollbar_box")
        && crate::layout::draggable_axes(control) != [false; 2]
    {
        return Some(HitKind::Draggable);
    }
    Some(match control.control_type.as_deref()? {
        "button" => HitKind::Button,
        "toggle" => HitKind::Toggle,
        "dropdown" => HitKind::Dropdown,
        "slider" => HitKind::Slider,
        "edit_box" => HitKind::EditBox,
        "selection_wheel" => HitKind::SelectionWheel,
        "scroll_view" => HitKind::ScrollView,
        "scrollbar_box" => HitKind::ScrollBox,
        "scroll_track" => HitKind::ScrollTrack,
        "input_panel" if widgets::bound_bool(control, "modal") == Some(true) => HitKind::Modal,
        "input_panel" | "image_cycler" | "label_cycler" | "tooltip_trigger" => HitKind::Panel,
        "custom" if control.properties.contains_key("collection_index") => HitKind::Custom,
        _ => return None,
    })
}

impl FormRender {
    /// Whether switching visual states leaves all interactive descendants in place.
    pub fn same_hit_state(&self, last: &ViewState, next: &ViewState) -> bool {
        self.hits.iter().all(|hit| {
            let before = widgets::state_index(last, &hit.key);
            let after = widgets::state_index(next, &hit.key);
            if before == after {
                return true;
            }
            let Some(control) = hit_control(&self.bound, &hit.key) else {
                return false;
            };
            let interactive = |child: &ResolvedControl| kind_of(child).is_some();
            widgets::state_targets(control, !hit.enabled)
                .iter()
                .all(|target| {
                    (target.mask >> before) & 1 == (target.mask >> after) & 1
                        || target.control.find(&interactive).is_none()
                })
        })
    }
}

/// Follow the changed hit's path without searching sibling subtrees.
fn hit_control<'a>(mut node: &'a ResolvedControl, key: &str) -> Option<&'a ResolvedControl> {
    let mut path = child_key("", node, 0);
    while path != key {
        let rest = key.strip_prefix(&path)?.strip_prefix('/')?;
        let mut siblings = SiblingKeys::default();
        (node, path) = node.children.iter().find_map(|child| {
            if !rest.starts_with(&child.name) {
                return None;
            }
            let next = child_key(&path, child, siblings.of(child));
            let tail = key.strip_prefix(&next)?;
            (tail.is_empty() || tail.starts_with('/')).then_some((child, next))
        })?;
    }
    Some(node)
}

/// The topmost region under `point` that takes a press, enabled or not: any
/// control except an input panel without a `button.menu_select` mapping.
pub fn press_region(regions: &[HitRegion], point: [f64; 2]) -> Option<&HitRegion> {
    regions
        .iter()
        .rev()
        .filter(|region| region.kind != HitKind::Panel || region.pressed.is_some())
        .find(|region| region.contains(point))
}

/// The topmost enabled region under `point`, or `None` when nothing (or a modal
/// panel with nothing of its own there) is hit.
pub fn hit_test(regions: &[HitRegion], point: [f64; 2]) -> Option<&HitRegion> {
    let top = press_region(regions, point)?;
    (top.enabled && top.kind != HitKind::Modal).then_some(top)
}

/// The scroll view the wheel at `point` reaches, innermost first: one whose
/// viewport or track holds the point, or one that always handles scrolling.
pub fn scroll_target<'a>(
    regions: &'a [HitRegion],
    report: &crate::state::LayoutReport,
    point: [f64; 2],
) -> Option<&'a HitRegion> {
    for region in regions.iter().rev() {
        match region.kind {
            HitKind::ScrollView
                if report
                    .scrolls
                    .get(&region.key)
                    .is_some_and(|metrics| metrics.takes_wheel(region.local(point))) =>
            {
                return Some(region);
            }
            // An inline modal leaves the views around it scrolling.
            HitKind::Modal if region.contains(point) && !region.input.inline_modal => return None,
            _ => {}
        }
    }
    None
}

/// Regions focus can land on, in document order: enabled focus components,
/// inside the topmost modal panel when one is open.
pub fn focus_order(regions: &[HitRegion]) -> Vec<&HitRegion> {
    let modal = regions
        .iter()
        .rev()
        .find(|region| region.kind == HitKind::Modal)
        .map(|region| region.key.as_str());
    let mut focusable: Vec<&HitRegion> = regions
        .iter()
        .filter(|region| region.takes_focus())
        .filter(|region| modal.is_none_or(|root| region.modal_root.as_deref() == Some(root)))
        .collect();
    focusable.sort_by_key(|region| region.order);
    focusable
}

/// Where a `global` mapping from `from` routes, searching the visible tree
/// top-down so the innermost (last) declaration wins.
pub fn global_mapping(root: &LaidOut, from: &str) -> Option<String> {
    let mut found = None;
    find_global(root, from, &mut found);
    found
}

/// Visit visible controls in declaration order for global routing.
fn find_global(node: &LaidOut, from: &str, found: &mut Option<String>) {
    if !node.visible {
        return;
    }
    if node.control.properties.contains_key("button_mappings")
        && let Some(target) = InputComponent::global_target(node.control, from)
    {
        *found = Some(target);
    }
    for child in &node.children {
        find_global(child, from, found);
    }
}

/// A region's rect as a layout [`Rect`].
pub fn region_rect(region: &HitRegion) -> Rect {
    Rect::new(region.rect.x, region.rect.y, region.rect.w, region.rect.h)
}
