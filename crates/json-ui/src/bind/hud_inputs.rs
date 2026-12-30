//! HUD sources travel with property writes. A view can read and replace the same property,
//! or keep a previous value while another binding is inactive.
use super::{Node, Retained, Scope, spec::Source};
use crate::{HudText, hud, predicate::Scalar, tree::ResolvedControl};
use std::{collections::BTreeMap, sync::Arc};

/// A view can start with a literal and acquire HUD sources without changing its value.
/// Keep the winning view index even when neither source list has entries.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Inputs {
    /// Only the last writer may refresh these sources without replacing the value.
    pub(super) writer: Option<usize>,
    pub(super) boss_rows: Vec<usize>,
    texts: Vec<(HudText, Arc<str>)>,
}

impl Inputs {
    /// Keep the controller text before a view formats it, including across a latched write.
    pub(super) fn global(name: &str, value: &Scalar) -> Self {
        let mut inputs = Self::default();
        if let Some(kind) = HudText::from_binding(name)
            && let Scalar::Text(text) | Scalar::LiteralText(text) = value
        {
            inputs.texts.push((kind, text.as_str().into()));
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
                for &row in &inputs.boss_rows {
                    if !result.boss_rows.contains(&row) {
                        result.boss_rows.push(row);
                    }
                }
                for entry in &inputs.texts {
                    if !result.texts.contains(entry) {
                        result.texts.push(entry.clone());
                    }
                }
            } else if !node.own.contains_key(name)
                && let Some(value) = fallback
                    .and_then(|data| data.global(super::apply::controller_index(&node.own), name))
            {
                result.texts.extend(Self::global(name, value).texts);
            }
        }
        result
    }

    pub(super) fn is_empty(&self) -> bool {
        self.writer.is_none() && self.texts.is_empty() && self.boss_rows.is_empty()
    }

    pub(super) fn texts(&self, kind: HudText) -> impl Iterator<Item = &Arc<str>> {
        self.texts
            .iter()
            .filter(move |(channel, text)| *channel == kind && !text.is_empty())
            .map(|(_, text)| text)
    }
}

impl Retained {
    /// An ordinary write replaces a prior HUD source even when both values look identical.
    pub(super) fn write_inputs(&mut self, target: &str, inputs: Inputs) {
        if inputs.is_empty() {
            self.hud_inputs.remove(target);
        } else {
            self.hud_inputs.insert(target.to_owned(), inputs);
        }
    }

    pub(super) fn seed_inputs(&mut self, control: &ResolvedControl, scope: &Scope) {
        self.hud_inputs.clear();
        let mut sources = scope.child_inputs.clone();
        overlay(&mut sources, control, "property_bag", hud::BAG_TEXT_SOURCES);
        if let (Some(sources), Some(origin)) = (sources, &scope.factory_text) {
            for (name, &bits) in sources.iter() {
                let mut inputs = Inputs::default();
                inputs.texts.extend(
                    origin
                        .texts
                        .iter()
                        .filter(|(kind, _)| bits & kind.source_bit() != 0)
                        .cloned(),
                );
                self.write_inputs(name, inputs);
            }
        }
    }
}

impl Scope {
    /// Tag the original, unformatted text at creation. A view may move it outside
    /// this subtree or retain it after a different message replaces the factory.
    pub(super) fn capture_factory_text(
        &mut self,
        item: &super::FactoryItem,
        factory: &crate::tree::Factory,
    ) {
        let Some(clock) = item.clock.as_deref() else {
            return;
        };
        if factory.control_name.is_some() {
            return;
        }
        let mut inputs = Inputs::default();
        for (name, value) in &item.vars {
            if !factory.variables.contains_key(name)
                && let Some(kind) = HudText::factory_channel(clock, name)
                && let Some(text) = value.as_str()
            {
                inputs.texts.push((kind, Arc::from(text)));
            }
        }
        if !inputs.texts.is_empty() {
            self.factory_text = Some(Arc::new(inputs));
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_with_a_literal_keeps_ownership_until_another_binding_writes() {
        let mut memory = Retained::default();
        for index in [1, 2] {
            memory.write_inputs(
                "#text",
                Inputs {
                    writer: Some(index),
                    ..Default::default()
                },
            );
            assert_eq!(memory.hud_inputs["#text"].writer, Some(index));
        }
        memory.write_inputs("#text", Inputs::default());
        assert!(!memory.hud_inputs.contains_key("#text"));
    }
}
