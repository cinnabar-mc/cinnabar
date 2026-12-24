//! The owner bones that attachable bone bindings name.
use super::*;
use std::collections::BTreeSet;

/// Binding targets of one attachable state. Its hand, perspective and worn slot never change, so
/// they are resolved once.
#[derive(Debug)]
pub(crate) struct BoundBones {
    /// The owner bone of the rendered slot, which a binding follows unless it names another.
    slot: &'static str,
    named: Box<[NamedBone]>,
}

#[derive(Debug)]
struct NamedBone {
    geometry: u32,
    bone: usize,
    target: Box<str>,
}

impl BoundBones {
    /// Every binding follows the rendered slot.
    pub(crate) fn slot_only(input: AttachableAnimationInput<'_>) -> Self {
        Self {
            slot: slot_bone_name(input.item_slot()),
            named: Box::default(),
        }
    }

    /// Reads the bindings of every geometry `rig` can draw.
    pub(super) fn resolve(
        assets: &RuntimeEntityAssets,
        rig: &ActorRigState,
        input: AttachableAnimationInput<'_>,
    ) -> Self {
        let mut bound = Self::slot_only(input);
        let binding = &assets.rig_bindings()[rig.rig_binding];
        let first = binding.first_geometry as usize;
        let candidates = assets
            .rig_geometries()
            .get(first..first + usize::from(binding.geometry_count))
            .unwrap_or_default();
        let geometries: BTreeSet<u32> = candidates
            .iter()
            .map(|candidate| candidate.geometry)
            .chain(rig.layer_skeletons.keys().copied())
            .collect();
        let mut named = Vec::new();
        for geometry in geometries {
            let bones = geometry::merged_bones(assets, geometry as usize).unwrap_or_default();
            for (index, bone) in bones.iter().enumerate() {
                if let Some(target) = bone
                    .binding
                    .as_deref()
                    .and_then(|binding| target(binding, input))
                    .filter(|target| !target.eq_ignore_ascii_case(bound.slot))
                {
                    named.push(NamedBone {
                        geometry,
                        bone: index,
                        target: target.into(),
                    });
                }
            }
        }
        bound.named = named.into();
        bound
    }

    /// The owner bone a binding names when it is not the rendered slot's.
    pub(super) fn named(&self, geometry: u32, bone: usize) -> Option<&str> {
        self.named
            .iter()
            .find(|named| named.geometry == geometry && named.bone == bone)
            .map(|named| named.target.as_ref())
    }

    /// The owner bone a binding hangs its bone from.
    pub(super) fn target(&self, geometry: u32, bone: usize) -> &str {
        self.named(geometry, bone).unwrap_or(self.slot)
    }
}

/// The bone `binding` names for the rendered slot and perspective, the only context this reads.
/// `None` when it reads anything else or yields no name.
fn target<'a>(binding: &'a str, input: AttachableAnimationInput<'_>) -> Option<&'a str> {
    let mut reader = Reader {
        rest: binding,
        slot: input.item_slot(),
        first_person: input.first_person,
    };
    let value = reader.conditional()?;
    match value {
        Value::Text(name) if reader.rest.trim_start().is_empty() => Some(name),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Value<'a> {
    Number(f32),
    Text(&'a str),
}

impl Value<'_> {
    fn truth(value: bool) -> Self {
        Self::Number(f32::from(value))
    }

    fn holds(self) -> Option<bool> {
        match self {
            Self::Number(value) => Some(value != 0.0),
            Self::Text(_) => None,
        }
    }
}

/// Evaluates binding text while reading it. Catalog admission bounds its length, and so its depth.
struct Reader<'a> {
    rest: &'a str,
    slot: &'static str,
    first_person: bool,
}

impl<'a> Reader<'a> {
    fn eat(&mut self, token: &str) -> bool {
        let rest = self.rest.trim_start().strip_prefix(token);
        if let Some(rest) = rest {
            self.rest = rest;
        }
        rest.is_some()
    }

    fn conditional(&mut self) -> Option<Value<'a>> {
        let condition = self.either()?;
        if !self.eat("?") {
            return Some(condition);
        }
        let yes = self.conditional()?;
        if !self.eat(":") {
            return None;
        }
        let no = self.conditional()?;
        Some(if condition.holds()? { yes } else { no })
    }

    fn either(&mut self) -> Option<Value<'a>> {
        let mut value = self.both()?;
        while self.eat("||") {
            let right = self.both()?.holds()?;
            value = Value::truth(value.holds()? || right);
        }
        Some(value)
    }

    fn both(&mut self) -> Option<Value<'a>> {
        let mut value = self.equality()?;
        while self.eat("&&") {
            let right = self.equality()?.holds()?;
            value = Value::truth(value.holds()? && right);
        }
        Some(value)
    }

    fn equality(&mut self) -> Option<Value<'a>> {
        let mut value = self.unary()?;
        loop {
            let equal = self.eat("==");
            if !equal && !self.eat("!=") {
                return Some(value);
            }
            value = Value::truth((value == self.unary()?) == equal);
        }
    }

    fn unary(&mut self) -> Option<Value<'a>> {
        if self.eat("!") {
            return Some(Value::truth(!self.unary()?.holds()?));
        }
        if self.eat("(") {
            let value = self.conditional()?;
            return self.eat(")").then_some(value);
        }
        if self.eat("'") {
            let (text, rest) = self.rest.split_once('\'')?;
            self.rest = rest;
            return Some(Value::Text(text));
        }
        let word = self.rest.trim_start();
        let end = word
            .find(|next: char| !next.is_ascii_alphanumeric() && next != '_' && next != '.')
            .unwrap_or(word.len());
        let (word, rest) = word.split_at(end);
        self.rest = rest;
        match word.to_ascii_lowercase().as_str() {
            "c.item_slot" | "context.item_slot" => Some(Value::Text(self.slot)),
            "c.is_first_person" | "context.is_first_person" => {
                Some(Value::truth(self.first_person))
            }
            "q.item_slot_to_bone_name" | "query.item_slot_to_bone_name" => {
                if !self.eat("(") {
                    return None;
                }
                let Value::Text(slot) = self.conditional()? else {
                    return None;
                };
                self.eat(")").then_some(Value::Text(slot_bone_name(slot)))
            }
            number => number.parse().ok().map(Value::Number),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_binding_names_its_bone_from_the_slot_and_perspective() {
        const SLOT: &str = "q.item_slot_to_bone_name(c.item_slot)";
        const WORN: &str = "(c.item_slot == 'main_hand' || c.item_slot == 'off_hand') ? \
                            q.item_slot_to_bone_name(c.item_slot) : 'head'";
        const EYES: &str = "Context.is_first_person && !0 ? 'leftArm' : 'body'";
        let main = AttachableAnimationInput::default();
        let off = AttachableAnimationInput {
            off_hand: true,
            ..main
        };
        let eyes = AttachableAnimationInput {
            first_person: true,
            ..main
        };
        let chest = AttachableAnimationInput {
            worn: true,
            worn_slot: 1,
            ..main
        };
        for (binding, input, expected) in [
            (SLOT, main, Some("rightitem")),
            (SLOT, off, Some("leftitem")),
            (SLOT, chest, Some("torso")),
            (WORN, main, Some("rightitem")),
            (WORN, off, Some("leftitem")),
            (WORN, chest, Some("head")),
            (EYES, main, Some("body")),
            (EYES, eyes, Some("leftArm")),
            ("'leftItem'", main, Some("leftItem")),
            (
                "q.item_slot_to_bone_name('off_hand')",
                main,
                Some("leftitem"),
            ),
            ("c.item_slot != 'off_hand'", main, None),
            ("v.side ? 'leftItem' : 'rightItem'", main, None),
            ("'leftItem", main, None),
            ("'leftItem' 'head'", main, None),
            ("(((", main, None),
        ] {
            assert_eq!(target(binding, input), expected, "{binding}");
        }
    }
}
