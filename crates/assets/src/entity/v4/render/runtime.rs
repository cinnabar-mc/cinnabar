//! Views of a rig's render layers the runtime computes once.
use std::{collections::HashMap, sync::Arc};

use super::{EntityRenderData, EntityRenderLayer, EntityRenderMaterialSelection};

/// Every expression one layer can run. Its gates decide which of the others execute.
pub struct EntityRenderExpressions {
    pub expressions: Vec<u32>,
    pub gates: Vec<u32>,
    /// Those read as numbers; the others are conditions.
    pub values: Vec<u32>,
}

impl EntityRenderData {
    /// Expressions of one layer, with those that select what the others apply to.
    pub fn layer_expressions(&self, layer: &EntityRenderLayer) -> EntityRenderExpressions {
        let mut expressions = Vec::new();
        let mut gates = Vec::new();
        let mut values = Vec::new();

        expressions.extend(layer.condition);
        gates.extend(layer.condition);
        let material_expressions: Vec<_> = self
            .material_nodes(layer)
            .filter_map(|node| node.expression())
            .collect();
        expressions.extend(material_expressions.iter().copied());
        gates.extend(material_expressions);
        values.extend(self.material_nodes(layer).filter_map(|node| match node {
            EntityRenderMaterialSelection::Array { index, .. } => Some(*index),
            _ => None,
        }));
        expressions.extend(layer.light_color_multiplier);
        values.extend(layer.light_color_multiplier);
        for channels in [
            layer.color,
            layer.overlay_color,
            layer.hurt_color,
            layer.on_fire_color,
            layer.uv_anim,
        ]
        .into_iter()
        .flatten()
        {
            expressions.extend(channels);
            values.extend(channels);
        }
        let first = layer.first_geometry as usize;
        if let Some(choices) = self
            .geometries
            .get(first..first + usize::from(layer.geometry_count))
        {
            expressions.extend(choices.iter().filter_map(|choice| choice.condition));
            gates.extend(choices.iter().filter_map(|choice| choice.condition));
        }
        let first = layer.first_visibility as usize;
        if let Some(rules) = self
            .visibility
            .get(first..first + usize::from(layer.visibility_count))
        {
            expressions.extend(rules.iter().map(|rule| rule.condition));
        }
        let first = layer.first_slot as usize;
        if let Some(slots) = self.slots.get(first..first + usize::from(layer.slot_count)) {
            for slot in slots {
                let first = slot.first_candidate as usize;
                if let Some(choices) = self
                    .candidates
                    .get(first..first + usize::from(slot.candidate_count))
                {
                    expressions.extend(choices.iter().filter_map(|choice| choice.condition));
                    gates.extend(choices.iter().filter_map(|choice| choice.condition));
                }
            }
        }
        EntityRenderExpressions {
            expressions,
            gates,
            values,
        }
    }

    /// One id per visibility rule, equal for equal bone patterns.
    pub(in crate::entity) fn pattern_ids(&self) -> Arc<[u32]> {
        let mut ids = HashMap::new();
        self.visibility
            .iter()
            .map(|rule| {
                let next = ids.len() as u32;
                *ids.entry(rule.pattern.as_ref()).or_insert(next)
            })
            .collect()
    }
}
