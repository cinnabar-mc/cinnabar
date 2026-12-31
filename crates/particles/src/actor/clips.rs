//! Sounds and particles animations schedule, resolved against each client entity.
use super::{ActorEffect, ActorEffectBindings, EffectReference, locator, name, name_str};
use assets::{EntityGeometryScalar, entity::timeline_key_time};
use serde_json::Value;

#[derive(Clone, Debug)]
pub(super) struct ScheduledEffect {
    time: f32,
    kind: Scheduled,
}

#[derive(Clone, Debug)]
enum Scheduled {
    Particle(EffectReference),
    Sound {
        alias: Box<str>,
        locator: Option<Box<str>>,
    },
}

/// One effect an animation passed; the host supplies placement.
pub enum ClipEffect<'a> {
    Particle(ActorEffect<'a>),
    Sound {
        /// Sound event name.
        name: &'a str,
        locator: Option<&'a str>,
    },
}

impl ActorEffectBindings {
    /// Replaces each animation definition's scheduled effects in pack priority order.
    pub fn insert_animations(&mut self, root: &Value) {
        for (identifier, animation) in root["animations"].as_object().into_iter().flatten() {
            let Some(identifier) = name_str(identifier) else {
                continue;
            };
            let mut effects = Vec::new();
            for (time, effect) in scheduled(&animation["particle_effects"]) {
                match EffectReference::parse(effect) {
                    Some(reference) => effects.push(ScheduledEffect {
                        time,
                        kind: Scheduled::Particle(reference),
                    }),
                    None => self.unsupported += 1,
                }
            }
            for (time, effect) in scheduled(&animation["sound_effects"]) {
                let Some((alias, locator)) =
                    name(&effect["effect"]).zip(locator(&effect["locator"]))
                else {
                    self.unsupported += 1;
                    continue;
                };
                effects.push(ScheduledEffect {
                    time,
                    kind: Scheduled::Sound {
                        alias: alias.into(),
                        locator,
                    },
                });
            }
            if effects.is_empty() {
                self.animations.remove(identifier);
                continue;
            }
            if self.animations.len() >= assets::MAX_ENTITY_ASSET_SYMBOLS
                && !self.animations.contains_key(identifier)
            {
                self.unsupported += 1;
                continue;
            }
            effects.sort_by(|left, right| left.time.total_cmp(&right.time));
            self.animations.insert(identifier.into(), effects);
        }
    }

    /// The effects `animation` schedules in `(after, until]`, named by `entity`.
    pub fn clip_effects<'a>(
        &'a self,
        entity: &str,
        animation: &str,
        after: f32,
        until: f32,
    ) -> impl Iterator<Item = ClipEffect<'a>> + 'a {
        let schedule = self
            .animations
            .get(animation)
            .filter(|_| after < until)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let first = schedule.partition_point(|effect| effect.time <= after);
        let aliases = self.entities.get(entity);
        schedule[first..]
            .iter()
            .take_while(move |effect| effect.time <= until)
            .filter_map(move |effect| match &effect.kind {
                Scheduled::Particle(reference) => {
                    reference.resolve(aliases?).map(ClipEffect::Particle)
                }
                Scheduled::Sound { alias, locator } => Some(ClipEffect::Sound {
                    name: aliases?.sounds.get(alias)?,
                    locator: locator.as_deref(),
                }),
            })
    }
}

/// Reads an animation's timed effects under the times its compiled schedule keeps; a time holds
/// one effect or a list.
fn scheduled(value: &Value) -> impl Iterator<Item = (f32, &Value)> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, effects)| {
            let time = timeline_key_time(key).and_then(EntityGeometryScalar::new)?;
            Some((time.get(), effects))
        })
        .flat_map(|(time, effects)| {
            let effects = match effects {
                Value::Array(effects) => effects.as_slice(),
                effect => std::slice::from_ref(effect),
            };
            effects.iter().map(move |effect| (time, effect))
        })
        .take(assets::MAX_ENTITY_DEPENDENCIES)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bindings() -> ActorEffectBindings {
        let mut bindings = ActorEffectBindings::default();
        bindings.insert_entity(
            &serde_json::json!({"minecraft:client_entity":{"description":{
            "identifier":"test:gun",
            "particle_effects":{"flash":"test:flash"},
            "sound_effects":{"shot":"gun.shot"}}}}),
        );
        bindings.insert_animations(&serde_json::json!({"animations":{"animation.fire":{
            "particle_effects":{
                "0.0":{"effect":"flash","locator":"muzzle"},
                "0.5":[{"effect":"flash","bind_to_actor":false},{"effect":"missing"}]},
            "sound_effects":{"0.25":{"effect":"shot"}}}}}));
        bindings
    }

    fn played(bindings: &ActorEffectBindings, after: f32, until: f32) -> Vec<String> {
        bindings
            .clip_effects("test:gun", "animation.fire", after, until)
            .map(|effect| match effect {
                ClipEffect::Particle(effect) => format!(
                    "{} {} {}",
                    effect.identifier,
                    effect.locator.unwrap_or("-"),
                    effect.bound
                ),
                ClipEffect::Sound { name, .. } => name.to_owned(),
            })
            .collect()
    }

    #[test]
    fn adjacent_spans_keep_equal_time_effects_together_in_authored_order() {
        let mut bindings = bindings();
        bindings.insert_animations(&serde_json::json!({"animations":{"animation.fire":{
            "particle_effects":{"0.5":[{"effect":"flash","locator":"a"},{"effect":"flash","locator":"b"}]},
            "sound_effects":{"0.5":{"effect":"shot"}}}}}));
        assert_eq!(
            played(&bindings, 0.0, 0.5),
            ["test:flash a true", "test:flash b true", "gun.shot"]
        );
        for (after, until) in [(0.5, 1.0), (1.0, 0.0), (f32::NAN, 1.0), (0.0, f32::NAN)] {
            assert!(played(&bindings, after, until).is_empty());
        }
    }

    #[test]
    fn a_span_resolves_the_effects_inside_it_through_the_entity() {
        let bindings = bindings();
        assert_eq!(played(&bindings, -1.0, 0.05), ["test:flash muzzle true"]);
        assert_eq!(played(&bindings, 0.05, 0.25), ["gun.shot"]);
        assert_eq!(played(&bindings, 0.25, 1.0), ["test:flash - false"]);
        assert!(played(&bindings, 0.5, 1.0).is_empty());
        assert_eq!(bindings.unsupported, 0);
    }

    /// The compiled schedule skips such a key, so its effect must not ride on another one's span.
    #[test]
    fn a_time_the_compiler_ignores_plays_nothing() {
        let mut bindings = bindings();
        let shot = serde_json::json!({"effect":"shot"});
        bindings.insert_animations(&serde_json::json!({"animations":{"animation.fire":{
            "sound_effects":{"0.1":shot,"1e-1":shot,"+0.1":shot," 0.1":shot,".1":shot}}}}));
        assert_eq!(played(&bindings, -1.0, 1.0), ["gun.shot"]);
    }

    #[test]
    fn a_higher_pack_replaces_an_animation_and_its_effects() {
        let mut bindings = bindings();
        bindings.insert_animations(&serde_json::json!({"animations":{"animation.fire":{}}}));
        assert!(played(&bindings, -1.0, 1.0).is_empty());
    }
}
