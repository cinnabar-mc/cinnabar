//! Activation roots a rig plays, distinct from the alias lookup dictionary.
use std::collections::BTreeMap;

use assets::AssetError;
use serde_json::Value;

#[cfg(test)]
#[path = "roots_tests.rs"]
mod tests;

// Vanilla's 1.8 to 1.10 entity definition upgrade moves legacy controllers into a distinct animation alias before appending activation roots.
// In particular, a legacy controller named `move` must not activate an ordinary `move` clip.
fn legacy_controller_alias(alias: &str) -> Box<str> {
    format!("controller__{alias}").into_boxed_str()
}

/// Converts controller aliases only for definitions using the legacy entity schema.
pub(super) fn legacy_controller_aliases(
    value: &Value,
) -> Result<BTreeMap<Box<str>, Box<str>>, AssetError> {
    if schema_version(value).is_none_or(|version| !((1, 8)..(1, 10)).contains(&version)) {
        return Ok(BTreeMap::new());
    }
    let entries =
        description(value).and_then(|description| description.get("animation_controllers"));
    Ok(super::environment::parse_aliases(entries)?
        .into_iter()
        .map(|(alias, target)| (legacy_controller_alias(&alias), target))
        .collect())
}

/// Resolves animation aliases after the entity schema's legacy controller conversion.
pub(super) fn animation_aliases(value: &Value) -> Result<BTreeMap<Box<str>, Box<str>>, AssetError> {
    let description = description(value)
        .ok_or_else(|| crate::entity::invalid("client entity description is absent"))?;
    let mut aliases = super::environment::parse_aliases(description.get("animations"))?;
    // The native conversion assigns the generated controller target into this dictionary,
    // replacing an existing generated-name alias rather than scheduling both targets.
    aliases.extend(legacy_controller_aliases(value)?);
    Ok(aliases)
}

/// Rewrites a legacy client entity in the schema whose animations and activation roots are
/// named fields. Returns whether the document is in that schema, and so can merge with another.
pub fn upgrade_legacy_entity(value: &mut Value) -> bool {
    match schema_version(value) {
        Some(version) if version >= (1, 10) => return true,
        Some(version) if version >= (1, 8) => {}
        _ => return false,
    }
    let (Ok(aliases), Some(roots)) = (animation_aliases(value), activation_roots(value)) else {
        return false;
    };
    let description = &mut value["minecraft:client_entity"]["description"];
    let Some(fields) = description.as_object_mut() else {
        return false;
    };
    fields.remove("animation_controllers");
    if !aliases.is_empty() {
        fields.insert(
            "animations".into(),
            aliases
                .into_iter()
                .map(|(alias, target)| (alias.into(), Value::from(target.as_ref())))
                .collect::<serde_json::Map<_, _>>()
                .into(),
        );
    }
    if let Some(scripts) = fields.get_mut("scripts").and_then(Value::as_object_mut) {
        scripts.remove("animate");
    }
    if !roots.is_empty() {
        let animate = roots.into_iter().map(|root| Value::from(root.alias));
        description["scripts"]["animate"] = animate.collect::<Vec<_>>().into();
    }
    value["format_version"] = "1.10.0".into();
    true
}

pub(crate) fn description(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    value
        .get("minecraft:client_entity")
        .or_else(|| value.get("minecraft:attachable"))?
        .get("description")?
        .as_object()
}

/// One `scripts.animate` entry: an alias, optionally gated by a blend-weight expression.
pub(crate) struct ActivationRoot {
    pub alias: String,
    pub condition: Option<String>,
}

/// Reports whether the entity schema activates any animation or controller aliases.
pub fn has_entity_animation_roots(value: &Value) -> bool {
    activation_roots(value).is_some_and(|roots| !roots.is_empty())
}

/// Returns the aliases a rig plays each tick, or `None` for an unrecognized schema.
pub(crate) fn activation_roots(value: &Value) -> Option<Vec<ActivationRoot>> {
    let description = description(value)?;
    let (major, minor) = schema_version(value)?;
    let mut roots = Vec::<ActivationRoot>::new();
    let mut push = |alias: &str, condition: Option<&str>| {
        if !roots.iter().any(|root| root.alias == alias) {
            roots.push(ActivationRoot {
                alias: alias.to_owned(),
                condition: condition.map(str::to_owned),
            });
        }
    };
    if ((1, 8)..(1, 10)).contains(&(major, minor))
        && let Some(entries) = description.get("animation_controllers")
    {
        for entry in entries.as_array()? {
            for alias in entry.as_object()?.keys() {
                push(&legacy_controller_alias(alias), None);
            }
        }
    }
    if (major, minor) >= (1, 10)
        && let Some(entries) = description.get("scripts").and_then(|v| v.get("animate"))
    {
        for entry in entries.as_array()? {
            match entry {
                Value::String(alias) => push(alias, None),
                Value::Object(weighted) if weighted.len() == 1 => {
                    let (alias, condition) = weighted.iter().next()?;
                    push(alias, Some(condition.as_str()?));
                }
                _ => return None,
            }
        }
    } else if (major, minor) < (1, 8) {
        return None;
    }
    Some(roots)
}

/// Reads the entity schema version used to select legacy controller conversion.
fn schema_version(value: &Value) -> Option<(u32, u32)> {
    let version = value.get("format_version")?.as_str()?;
    let mut parts = version.split('.').map(str::parse::<u32>);
    Some((parts.next()?.ok()?, parts.next()?.ok()?))
}
