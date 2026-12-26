//! Work shared by the layers one controller draws, done once per pass.
use std::{cell::Cell, collections::HashMap, ops::Range};

use super::*;

/// Rule lists shorter than this match bone names directly.
const INDEXED_RULES: usize = 16;

/// A controller with many materials becomes one layer per material, and every layer asks the same
/// part-visibility rules. An answer holds until an expression writes a variable.
#[derive(Debug, Default)]
pub(super) struct Pass {
    revision: u64,
    answers: HashMap<u32, Answer>,
    /// The latest answer; runs of rules often repeat one condition.
    last: Option<(u32, Answer)>,
    parts: Parts,
}

/// The bones each rule pattern names in one geometry.
#[derive(Debug, Default)]
struct Parts {
    geometry: Option<u32>,
    /// By the catalogue's pattern id.
    patterns: Vec<Option<Range<usize>>>,
    bones: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
struct Answer {
    open: bool,
    camera_read: bool,
}

impl Parts {
    /// Bones of `geometry` the pattern matches, found once.
    fn named(&mut self, geometry: u32, id: u32, pattern: &str, bone_names: &[Box<str>]) -> &[u32] {
        if self.geometry != Some(geometry) {
            self.geometry = Some(geometry);
            self.patterns.clear();
            self.bones.clear();
        }
        let id = id as usize;
        if self.patterns.len() <= id {
            self.patterns.resize(id + 1, None);
        }
        let range = self.patterns[id].get_or_insert_with(|| {
            let first = self.bones.len();
            self.bones.extend(
                (0..)
                    .zip(bone_names)
                    .filter(|(_, name)| pattern_matches(pattern, name))
                    .map(|(bone, _)| bone),
            );
            first..self.bones.len()
        });
        &self.bones[range.clone()]
    }
}

impl Pass {
    /// Applies part-visibility rules in order and returns which bones they hide.
    pub(super) fn hidden_bones(
        &mut self,
        evaluator: &Evaluator<'_>,
        layer: &assets::EntityRenderLayer,
        (geometry, bone_names): (u32, &[Box<str>]),
        variables: &mut MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Result<Vec<bool>, EvalError> {
        let first = layer.first_visibility as usize;
        let range = first..first + usize::from(layer.visibility_count);
        let assets = evaluator.assets;
        let rules = assets
            .render_data()
            .visibility
            .get(range.clone())
            .ok_or(EvalError::Invalid)?;
        let ids = &assets.render_pattern_ids()[range];
        let mut hidden = vec![false; bone_names.len()];
        for (rule, &id) in rules.iter().zip(ids) {
            let visible = self.open(evaluator, rule.condition, variables, budget)?;
            let apply = |bone: &mut bool| {
                *bone = !visible || (rule.hide_only && *bone);
            };
            if rules.len() < INDEXED_RULES {
                hidden
                    .iter_mut()
                    .zip(bone_names)
                    .filter(|(_, name)| pattern_matches(&rule.pattern, name))
                    .for_each(|(bone, _)| apply(bone));
            } else {
                for &bone in self.parts.named(geometry, id, &rule.pattern, bone_names) {
                    apply(&mut hidden[bone as usize]);
                }
            }
        }
        Ok(hidden)
    }

    /// Whether the condition holds. One that writes variables or draws random numbers always runs.
    pub(super) fn open(
        &mut self,
        evaluator: &Evaluator<'_>,
        condition: u32,
        variables: &mut MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Result<bool, EvalError> {
        let before = variables.revision();
        if self.revision != before {
            self.revision = before;
            self.answers.clear();
            self.last = None;
        }
        let known = self
            .last
            .filter(|(last, _)| *last == condition)
            .map(|(_, answer)| answer)
            .or_else(|| self.answers.get(&condition).copied());
        let answer = match known {
            Some(answer) => answer,
            None => {
                let camera_read = Cell::new(false);
                let open = Evaluator {
                    camera_read: Some(&camera_read),
                    ..*evaluator
                }
                .run(condition as usize, variables, 0.0, budget)?
                .truthy();
                let answer = Answer {
                    open,
                    camera_read: camera_read.get(),
                };
                if variables.revision() == before {
                    self.answers.insert(condition, answer);
                }
                answer
            }
        };
        if variables.revision() == before {
            self.last = Some((condition, answer));
        }
        if answer.camera_read
            && let Some(read) = evaluator.camera_read
        {
            read.set(true);
        }
        Ok(answer.open)
    }
}
