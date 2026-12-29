//! HUD sources travel with property writes. A view can read and replace the same property,
//! or keep a previous value while another binding is inactive.
use super::{Node, Retained, Scope, spec::Source};
use crate::{HudText, hud, predicate::Scalar, tree::ResolvedControl};
use std::{collections::BTreeMap, sync::Arc};

/// Only properties that actually contain server text need an entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Inputs {
    factory: u8,
    pub(super) boss_rows: Vec<usize>,
    globals: Vec<(HudText, Arc<str>)>,
}

impl Inputs {
    /// Keep the controller text before a view formats it, including across a latched write.
    pub(super) fn global(name: &str, value: &Scalar) -> Self {
        let mut inputs = Self::default();
        if let Some(kind) = HudText::from_binding(name)
            && let Scalar::Text(text) | Scalar::LiteralText(text) = value
        {
            inputs.globals.push((kind, text.as_str().into()));
        }
        inputs
    }

    /// A boss title may be read by a non-drawing panel on behalf of a label elsewhere.
    pub(super) fn collection(collection: &str, row: usize) -> Self {
        let mut inputs = Self::default();
        if collection == "boss_bars" {
            inputs.boss_rows.push(row);
        }
        inputs
    }

    /// Gather the sources from the same bag or controller the expression read.
    pub(super) fn view(node: &Node, source: &Source, fallback: Option<&super::DataSource>) -> Self {
        let mut result = Self::default();
        for name in source.properties() {
            if let Some(inputs) = node.memory.hud_inputs.get(name) {
                result.factory |= inputs.factory;
                for &row in &inputs.boss_rows {
                    if !result.boss_rows.contains(&row) {
                        result.boss_rows.push(row);
                    }
                }
                for entry in &inputs.globals {
                    if !result.globals.contains(entry) {
                        result.globals.push(entry.clone());
                    }
                }
            } else if !node.own.contains_key(name)
                && let Some(value) = fallback
                    .and_then(|data| data.global(super::apply::controller_index(&node.own), name))
            {
                result.globals.extend(Self::global(name, value).globals);
            }
        }
        result
    }

    pub(super) fn supplies(&self, key: &str, kind: HudText, current: &str) -> bool {
        self.factory & kind.source_bit() != 0 && kind.holds(key)
            || self
                .globals
                .iter()
                .any(|(channel, text)| *channel == kind && text.as_ref() == current)
    }
}

impl Retained {
    /// An ordinary write replaces a prior HUD source even when both values look identical.
    pub(super) fn write_inputs(&mut self, target: &str, inputs: Inputs) {
        if inputs.factory == 0 && inputs.globals.is_empty() && inputs.boss_rows.is_empty() {
            self.hud_inputs.remove(target);
        } else {
            self.hud_inputs.insert(target.to_owned(), inputs);
        }
    }

    pub(super) fn seed_inputs(&mut self, control: &ResolvedControl, scope: &Scope) {
        self.hud_inputs.clear();
        let mut sources = scope.child_inputs.clone();
        overlay(&mut sources, control, "property_bag", hud::BAG_TEXT_SOURCES);
        if let Some(sources) = sources {
            for (name, &factory) in sources.iter() {
                self.hud_inputs.insert(
                    name.clone(),
                    Inputs {
                        factory,
                        ..Default::default()
                    },
                );
            }
        }
    }
}

impl Scope {
    pub(super) fn inherit_inputs(&mut self, control: &ResolvedControl) {
        overlay(
            &mut self.child_inputs,
            control,
            "property_bag_for_children",
            hud::CHILD_TEXT_SOURCES,
        );
    }
}

/// The nearest bag wins, including a literal shadowing an inherited channel.
fn overlay(
    sources: &mut Option<Arc<BTreeMap<String, u8>>>,
    control: &ResolvedControl,
    bag: &str,
    metadata: &str,
) {
    let bits = control.properties.get(metadata);
    if sources.is_none() && bits.is_none() {
        return;
    }
    if let Some(members) = control
        .properties
        .get(bag)
        .and_then(serde_json::Value::as_object)
    {
        let entries = Arc::make_mut(sources.get_or_insert_with(Arc::default));
        for name in members.keys() {
            if let Some(channel) = bits
                .and_then(|m| m.get(name))
                .and_then(serde_json::Value::as_u64)
                .and_then(|n| u8::try_from(n).ok())
            {
                entries.insert(name.clone(), channel);
            } else {
                entries.remove(name);
            }
        }
    }
}
