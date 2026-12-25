//! Prevalidated local screen catalogs and bounded changes to retained panel values.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::{
    Mutex, MutexGuard, PoisonError,
    atomic::{AtomicBool, Ordering},
};

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{
    Control, MAX_PANEL_CONTROLS, Panel, Surface, SurfaceValue, WidgetColors,
    route_workers::try_map_routes, text,
};

/// Local catalogs are read once outside callbacks, independently of guest memory.
pub const MAX_PANEL_BUNDLE_BYTES: usize = 8 * 1024 * 1024;
/// Changing values never need to carry the retained document or control schema.
pub const MAX_PANEL_PATCH_BYTES: usize = 32 * 1024;
/// Maximum route documents admitted by one local catalog.
pub const MAX_PANEL_SURFACES: usize = 128;

/// A one-time request to show an immutable item in an admitted collection.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionReveal {
    pub collection: String,
    pub item: u32,
}

/// Shared consumption state keeps one accepted request from replaying across presenters.
#[derive(Debug)]
pub struct CollectionRevealRequest {
    pub target: CollectionReveal,
    consumed: AtomicBool,
}

impl CollectionRevealRequest {
    /// Creates a fresh one-time request after its target has passed admission.
    pub fn new(target: CollectionReveal) -> Self {
        Self {
            target,
            consumed: AtomicBool::new(false),
        }
    }

    /// Whether any presenter still needs to consume this exact accepted request.
    pub fn pending(&self) -> bool {
        !self.consumed.load(Ordering::Relaxed)
    }

    /// Claims this request once, including when the same panel is presented again later.
    pub fn consume(&self) -> bool {
        !self.consumed.swap(true, Ordering::Relaxed)
    }
}

/// An initial control schema with individually validated, reusable local routes.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelBundle {
    pub panel: Panel,
    pub surfaces: BTreeMap<String, Surface>,
    /// Optional controls owned by one route; absent routes use the initial schema.
    #[serde(default)]
    pub control_schemas: BTreeMap<String, Vec<Control>>,
}

impl PanelBundle {
    /// Checks the control identity and type facts each registered action was admitted against.
    pub fn matches_schema(&self, panel: &Panel) -> bool {
        self.matches_controls(&self.panel.controls, panel)
            || self.control_schemas.iter().any(|(id, controls)| {
                self.surfaces
                    .get(id)
                    .is_some_and(|original| original.same_definition(&panel.surface))
                    && self.matches_controls(controls, panel)
            })
    }

    /// Compares immutable action facts while allowing values and captions to change.
    fn matches_controls(&self, controls: &[Control], panel: &Panel) -> bool {
        controls.len() == panel.controls.len()
            && controls
                .iter()
                .zip(&panel.controls)
                .all(|(a, b)| a.same_schema(b))
    }

    /// Builds a route from its admitted static schema and initial values.
    pub fn route_panel(&self, id: &str) -> Option<Panel> {
        let mut panel = self.panel.clone();
        panel.surface = self.surfaces.get(id)?.clone();
        if let Some(controls) = self.control_schemas.get(id) {
            panel.controls.clone_from(controls);
        }
        Some(panel)
    }

    /// Parses and validates every route against its declared control schema. Text that already
    /// passed is only parsed again, so classifying a mod and then loading it validates once.
    pub fn parse(json: &str) -> Result<ValidPanelBundle, String> {
        if json.len() > MAX_PANEL_BUNDLE_BYTES {
            return Err("panel bundle exceeds byte limit".into());
        }
        let bundle: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        let digest = Sha256::digest(json).into();
        if known_valid().contains(&digest) {
            return Ok(ValidPanelBundle(bundle));
        }
        let bundle = bundle.validated()?;
        let mut known = known_valid();
        if !known.contains(&digest) {
            if known.len() == MAX_KNOWN_VALID {
                known.pop_front();
            }
            known.push_back(digest);
        }
        Ok(bundle)
    }

    /// Checks a caller-constructed bundle, reporting its first invalid route in name order.
    pub fn validated(self) -> Result<ValidPanelBundle, String> {
        self.validate()?;
        Ok(ValidPanelBundle(self))
    }

    fn validate(&self) -> Result<(), String> {
        self.panel.validate()?;
        if self.surfaces.len() > MAX_PANEL_SURFACES {
            return Err("panel bundle has too many surfaces".into());
        }
        if self
            .control_schemas
            .keys()
            .any(|id| !self.surfaces.contains_key(id))
        {
            return Err("panel control schema names an unknown surface".into());
        }
        let document_bytes = self
            .surfaces
            .values()
            .map(|surface| serde_json::to_vec(surface).map(|v| v.len()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
            .into_iter()
            .sum::<usize>()
            + serde_json::to_vec(&self.panel.surface)
                .map_err(|e| e.to_string())?
                .len()
            + serde_json::to_vec(&self.control_schemas)
                .map_err(|error| error.to_string())?
                .len();
        if document_bytes > MAX_PANEL_BUNDLE_BYTES {
            return Err("panel bundle exceeds byte limit".into());
        }
        let routes: Vec<&String> = self.surfaces.keys().collect();
        try_map_routes(&routes, |id| {
            if id.is_empty()
                || id.len() > 96
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
            {
                return Err("panel surface route is invalid".into());
            }
            let panel = self.route_panel(id).expect("route comes from this bundle");
            panel.validate()
        })?;
        Ok(())
    }
}

/// Digests kept of bundle texts that passed validation.
const MAX_KNOWN_VALID: usize = 256;

/// The latest valid bundle texts, oldest first. Validity depends only on the text, and digests
/// keep no bundle in memory for a mod that is classified but never loaded.
fn known_valid() -> MutexGuard<'static, VecDeque<[u8; 32]>> {
    static KNOWN: Mutex<VecDeque<[u8; 32]>> = Mutex::new(VecDeque::new());
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A bundle whose every route passed validation. Only [`PanelBundle::validated`] and
/// [`PanelBundle::parse`] create one and nothing changes it afterward, so holding one proves its
/// routes need no second check.
#[derive(Clone, Debug)]
pub struct ValidPanelBundle(PanelBundle);

impl std::ops::Deref for ValidPanelBundle {
    type Target = PanelBundle;

    fn deref(&self) -> &PanelBundle {
        &self.0
    }
}

impl Control {
    /// Compares action identity, kind and editing bounds, excluding mutable text and values.
    pub fn same_schema(&self, other: &Self) -> bool {
        self.id() == other.id()
            && match self {
                Self::Toggle { .. } => matches!(other, Self::Toggle { .. }),
                Self::Button { .. } => matches!(other, Self::Button { .. }),
                Self::Keybind { .. } => matches!(other, Self::Keybind { .. }),
                Self::Slider { min, max, step, .. } => {
                    matches!(other, Self::Slider {min:b_min,max:b_max,step:b_step,..} if (min,max,step)==(b_min,b_max,b_step))
                }
                Self::Text {
                    min_chars,
                    max_chars,
                    live,
                    navigation_keys,
                    ..
                } => {
                    matches!(other,Self::Text {min_chars:b_min,max_chars:b_max,live:b_live,navigation_keys:b_keys,..} if (min_chars,max_chars,live,navigation_keys)==(b_min,b_max,b_live,b_keys))
                }
            }
    }
}

/// A sparse control change and optional replacement of a route's scalar bindings.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PanelPatch {
    #[serde(default)]
    controls: Vec<ControlPatch>,
    /// Indexed scalar edits use the selected route's immutable control order.
    #[serde(default)]
    control_values: Vec<(usize, Value)>,
    #[serde(default)]
    surface: Option<String>,
    #[serde(default)]
    bindings: Option<BTreeMap<String, SurfaceValue>>,
    /// Sparse scalar edits preserve bindings belonging to other retained routes.
    #[serde(default)]
    binding_changes: Option<BTreeMap<String, SurfaceValue>>,
    /// Filters or sorts admitted tile data without resending its immutable metadata.
    #[serde(default)]
    collection_order: BTreeMap<String, Vec<usize>>,
    /// Reveals an immutable item after applying this patch's filtered order.
    #[serde(default)]
    pub collection_reveal: Option<CollectionReveal>,
    #[serde(default)]
    capture_key: Option<bool>,
    /// Changes the retained animation preference without replacing the panel schema.
    #[serde(default)]
    motion: Option<bool>,
    /// Changes whether the gameplay HUD, mods' HUD surfaces included, stays drawn under the
    /// open panel, until changed again or until new content replaces the panel.
    #[serde(default)]
    show_gameplay_hud: Option<bool>,
    /// Replaces the popup widget colours; `{}` restores the built-in palette.
    #[serde(default)]
    widget_colors: Option<WidgetColors>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ControlPatch {
    id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    value: Option<Value>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    capturing: Option<bool>,
}

impl PanelPatch {
    /// Selects admitted controls without resetting panel metadata, then applies sparse changes.
    pub fn apply_bundle(self, current: &Panel, bundle: &PanelBundle) -> Result<Panel, String> {
        let Some(id) = &self.surface else {
            return self.apply(current, &bundle.surfaces);
        };
        if !bundle.surfaces.contains_key(id) {
            return Err("panel update names an unknown surface".into());
        }
        let mut selected = current.clone();
        let controls = bundle
            .control_schemas
            .get(id)
            .unwrap_or(&bundle.panel.controls);
        if !bundle.matches_controls(controls, current) {
            selected.controls.clone_from(controls);
        }
        self.apply(&selected, &bundle.surfaces)
    }

    /// Reads a bounded patch without resolving any retained screen definition.
    pub fn parse(json: &str) -> Result<Self, String> {
        if json.len() > MAX_PANEL_PATCH_BYTES {
            return Err("panel update exceeds byte limit".into());
        }
        let patch: Self = serde_json::from_str(json).map_err(|error| error.to_string())?;
        if patch.controls.len() + patch.control_values.len() > MAX_PANEL_CONTROLS {
            return Err("panel update has too many controls".into());
        }
        Ok(patch)
    }

    /// Validates all changes before returning a replacement; errors leave the original intact.
    pub fn apply(
        self,
        current: &Panel,
        routes: &BTreeMap<String, Surface>,
    ) -> Result<Panel, String> {
        let mut panel = current.clone();
        let mut seen = HashSet::new();
        for patch in self.controls {
            if !seen.insert(patch.id.clone()) {
                return Err("panel update repeats a control".into());
            }
            let control = panel
                .controls
                .iter_mut()
                .find(|control| control.id() == patch.id)
                .ok_or("panel update names an unknown control")?;
            patch.apply(control)?;
        }
        for (index, value) in self.control_values {
            let control = panel
                .controls
                .get_mut(index)
                .ok_or("panel update names an unknown control index")?;
            if !seen.insert(control.id().to_owned()) {
                return Err("panel update repeats a control".into());
            }
            let patch = ControlPatch {
                id: control.id().to_owned(),
                label: None,
                value: Some(value),
                key: None,
                capturing: None,
            };
            patch.apply(control)?;
        }
        if let Some(id) = self.surface {
            let mut route = routes
                .get(&id)
                .ok_or("panel update names an unknown surface")?
                .clone();
            let current = &panel.surface;
            if current.same_definition(&route) {
                route.collections.clone_from(&current.collections);
            }
            route.bindings.clone_from(&current.bindings);
            panel.surface = route;
        }
        if let Some(bindings) = self.bindings {
            panel.surface.bindings = bindings;
            panel.surface.validate_bindings()?;
        }
        if let Some(changes) = self.binding_changes {
            panel.surface.bindings.extend(changes);
            panel.surface.validate_bindings()?;
        }
        if let Some(capture) = self.capture_key {
            panel.capture_key = capture;
        }
        if let Some(motion) = self.motion {
            panel.motion = motion;
        }
        if let Some(shown) = self.show_gameplay_hud {
            panel.show_gameplay_hud = shown;
        }
        if let Some(colors) = self.widget_colors {
            colors.validate()?;
            panel.widget_colors = Some(colors);
        }
        for (name, order) in self.collection_order {
            let collection = panel
                .surface
                .collections
                .get_mut(&name)
                .ok_or("panel update names an unknown collection")?;
            collection.order = order;
            collection.validate_order()?;
        }
        if let Some(reveal) = self.collection_reveal {
            let collection = panel
                .surface
                .collections
                .get_mut(&reveal.collection)
                .ok_or("panel reveal names an unknown collection")?;
            if reveal.item as usize >= collection.definition.items.len() {
                return Err("panel reveal names an unknown item".into());
            }
            collection.reveal = Some(std::sync::Arc::new(CollectionRevealRequest::new(reveal)));
        }
        Ok(panel)
    }
}

impl ControlPatch {
    /// Applies only fields belonging to this existing control's declared kind.
    fn apply(self, control: &mut Control) -> Result<(), String> {
        let Self {
            label,
            value,
            key,
            capturing,
            ..
        } = self;
        let invalid = || "panel update fields do not match the declared control kind".to_owned();
        match control {
            Control::Text {
                value: current,
                min_chars,
                max_chars,
                ..
            } => {
                if key.is_some() || capturing.is_some() {
                    return Err(invalid());
                }
                if let Some(value) = value {
                    let value = value.as_str().ok_or_else(invalid)?;
                    super::validate_text_value(value, *min_chars, *max_chars)?;
                    *current = value.to_owned();
                }
            }
            Control::Toggle { value: current, .. } => {
                if key.is_some() || capturing.is_some() {
                    return Err(invalid());
                }
                if let Some(value) = value {
                    *current = value.as_bool().ok_or_else(invalid)?;
                }
            }
            Control::Slider {
                value: current,
                min,
                max,
                ..
            } => {
                if key.is_some() || capturing.is_some() {
                    return Err(invalid());
                }
                if let Some(value) = value {
                    let number = value.as_f64().ok_or_else(invalid)? as f32;
                    if !number.is_finite() || number < *min || number > *max {
                        return Err(
                            "panel update slider value is outside its declared bounds".into()
                        );
                    }
                    *current = number;
                }
            }
            Control::Keybind {
                key: current,
                capturing: active,
                ..
            } => {
                if value.is_some() {
                    return Err(invalid());
                }
                if let Some(key) = key {
                    if key.len() > super::MAX_PANEL_ID_BYTES || key.chars().any(char::is_control) {
                        return Err("panel update keybind exceeds its text bound".into());
                    }
                    *current = key;
                }
                if let Some(capturing) = capturing {
                    *active = capturing;
                }
            }
            Control::Button { .. } => {
                if value.is_some() || key.is_some() || capturing.is_some() {
                    return Err(invalid());
                }
            }
        }
        if let Some(label) = label {
            text(&label, "control label")?;
            let current = match control {
                Control::Toggle { label, .. }
                | Control::Slider { label, .. }
                | Control::Keybind { label, .. }
                | Control::Text { label, .. }
                | Control::Button { label, .. } => label,
            };
            *current = label;
        }
        Ok(())
    }
}
