//! A radio toggle's place in its group and the state the screen's selection gives it.

use serde_json::Value;

use super::native::{self, Native};
use super::{Bag, Binder, DataSource, Node, Scope};
use crate::predicate::Scalar;
use crate::tree::ResolvedControl;

/// The baked place of a radio toggle in its group.
pub(crate) const RADIO_INDEX_KEY: &str = "#radio_index";

/// At creation a missing collection resolves to its first row, as in collection bindings.
pub(super) fn initially_checked(control: &ResolvedControl, scope: &Scope, own: &Bag) -> bool {
    radio_index(control, scope, own, None).unwrap_or(0)
        == crate::component::ToggleMeta::default_selected(control)
}

/// A radio-group toggle is checked when the screen selected its index, whichever bindings
/// answered its state. Its index is baked for input, so a press selects what this compares.
pub(super) fn apply(
    data: &DataSource,
    control: &ResolvedControl,
    scope: &Scope,
    own: &mut Bag,
    native: &mut Native,
) {
    let forced = native.props.get("toggle_group_forced_index");
    let Some(index) = radio_index(control, scope, own, forced) else {
        own.remove(RADIO_INDEX_KEY);
        return;
    };
    own.insert(RADIO_INDEX_KEY.to_owned(), Scalar::Int(index));
    let Some(selected) = control
        .properties
        .get("toggle_name")
        .and_then(Value::as_str)
        .and_then(|name| data.globals.get(&format!("#radio:{name}")))
        .and_then(Scalar::as_number)
    else {
        return;
    };
    let checked = selected == index as f64;
    own.insert("#toggle_state".to_owned(), Scalar::Bool(checked));
    native::apply("#toggle_state", &Value::Bool(checked), control, own, native);
}

impl Binder<'_> {
    /// Applies the selection again after a `view` binding wrote to `node`, as views run after the
    /// bindings [`apply`] follows and can supply the index or the state it replaces. A node keeps
    /// the scope it was built under, so this attaches its collection item again as building did.
    pub(super) fn radio_after_view(&self, node: &mut Node) {
        let control = node.src.get();
        if control.properties.get("radio_toggle_group") != Some(&Value::Bool(true)) {
            return;
        }
        let mut scope = node.scope.clone();
        self.attach_item(&node.src, &mut scope);
        apply(self.data, control, &scope, &mut node.own, &mut node.native);
    }
}

/// A non-negative forced index takes precedence over the named collection's row index.
/// A `#name` index reads the toggle's own binding.
fn radio_index(
    control: &ResolvedControl,
    scope: &Scope,
    own: &Bag,
    bound_index: Option<&Value>,
) -> Option<i64> {
    let forced = bound_index.or_else(|| control.properties.get("toggle_group_forced_index"));
    forced
        .and_then(Value::as_f64)
        .or_else(|| match own.get(forced?.as_str()?)? {
            Scalar::Text(text) | Scalar::LiteralText(text) => text.parse().ok(),
            other => other.as_number(),
        })
        .filter(|index| *index >= 0.0)
        .map(|index| index as i64)
        .or_else(|| {
            let name = control
                .properties
                .get("toggle_grid_collection_name")?
                .as_str()?;
            scope.cursor.indices.get(name).copied()
        })
        .filter(|index| *index >= 0)
}
