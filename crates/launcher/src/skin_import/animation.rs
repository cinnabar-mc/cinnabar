//! Skin clip bindings and the image strips used by animated geometry layers.

use super::{Entry, SkinImportError as Error, safe_path};
use crate::dressing_room::{ARMS_OUT_FRONT_CLIP, RAISED_ARM_CLIP};
use render_api::{SkinAnimation, SkinAnimationKind as Kind, SkinGeometrySource};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{io::Cursor, io::Write, sync::Arc};

const KINDS: [Kind; render_api::MAX_SKIN_ANIMATION_LAYERS] =
    [Kind::Face, Kind::Body32, Kind::Body128];

#[derive(Deserialize)]
struct Strip {
    image: String,
    #[serde(rename = "type", default)]
    kind: Option<Value>,
    frames: f64,
    #[serde(default)]
    expression_type: Option<Value>,
    image_width: Option<u32>,
    image_height: Option<u32>,
    geometry: Option<String>,
}

type Inputs = (Option<Arc<SkinGeometrySource>>, Option<Vec<u8>>);

/// Keeps clip names in the resource patch and texture bytes in the separate image list.
pub(super) fn prepare(
    entry: &Entry,
    base: Option<Arc<SkinGeometrySource>>,
    data: Option<&[u8]>,
    manifest: &[u8],
    png: &[u8],
    mut read: impl FnMut(&str) -> Result<Vec<u8>, Error>,
) -> Result<Inputs, Error> {
    let name = entry
        .geometry
        .get("default")
        .unwrap_or(&entry.geometry)
        .as_str()
        .ok_or(Error::Geometry)?;
    let mut aliases = Map::new();
    let mut strips = Vec::new();
    match &entry.animations {
        Value::Null => {}
        Value::Object(map) => {
            for (key, value) in map {
                if let Some(clip) = value.as_str() {
                    if [key.as_str(), clip]
                        .iter()
                        .any(|s| s.trim().is_empty() || s.chars().any(char::is_control))
                    {
                        return Err(Error::Animation);
                    }
                    aliases.insert(key.clone(), value.clone());
                } else {
                    let kind = slot(key).ok_or(Error::Animation)?;
                    strips.push((Some(kind), value));
                }
            }
        }
        Value::Array(images) => strips.extend(images.iter().map(|image| (None, image))),
        _ => return Err(Error::Animation),
    }
    for (key, value) in &entry.fields {
        if let Some(kind) = slot(key)
            && !value.is_string()
        {
            strips.push((Some(kind), value));
        }
    }
    if let Some(source) = &base {
        legacy(&source.geometry_data, name, &mut aliases)?;
    }
    if aliases.is_empty() && strips.is_empty() {
        return Ok((base, None));
    }
    if strips.len() > KINDS.len() {
        return Err(Error::Animation);
    }
    let mut patch = json!({"geometry":{"default": name}});
    if !aliases.is_empty() {
        patch["animations"] = Value::Object(aliases);
    }
    let mut files = vec![(entry.texture.clone(), png.to_vec())];
    let mut animations = Vec::new();
    let mut geometry_data = base.as_ref().map(|source| source.geometry_data.clone());
    for (hint, value) in strips {
        for field in [
            "type",
            "expression_type",
            "image_width",
            "image_height",
            "geometry",
        ] {
            if value.get(field).is_some_and(Value::is_null) {
                return Err(Error::Animation);
            }
        }
        let strip: Strip = serde_json::from_value(value.clone()).map_err(|_| Error::Animation)?;
        let kind = strip.kind(hint)?;
        let key = kind.geometry_key();
        if patch["geometry"].get(key).is_some() {
            return Err(Error::Animation);
        }
        let layer = strip
            .geometry
            .as_deref()
            .or_else(|| entry.geometry.get(key).and_then(Value::as_str))
            .or_else(|| entry.fields.get(key).and_then(Value::as_str));
        let conventional = format!("geometry.{key}");
        let layer = match (layer, data) {
            (Some(identifier), _) if identifier == name => name,
            (Some(identifier), Some(bytes)) if parse_layer(bytes, identifier)? => identifier,
            (Some(_), _) => return Err(Error::MissingGeometry),
            (None, Some(bytes)) if parse_layer(bytes, &conventional)? => &conventional,
            _ => name,
        };
        if layer != name {
            let bytes = data.ok_or(Error::MissingFile)?;
            if geometry_data.is_none() {
                geometry_data = Some(
                    std::str::from_utf8(bytes)
                        .map_err(|_| Error::Geometry)?
                        .into(),
                );
            }
        }
        patch["geometry"][key] = Value::from(layer);
        if !safe_path(&strip.image) || !strip.image.to_ascii_lowercase().ends_with(".png") {
            return Err(Error::Archive);
        }
        let bytes = if let Some((_, bytes)) = files
            .iter()
            .find(|(path, _)| path.eq_ignore_ascii_case(&strip.image))
        {
            bytes
        } else {
            files.push((strip.image.clone(), read(&strip.image)?));
            &files.last().expect("just inserted").1
        };
        animations.push(strip.decode(kind, bytes)?);
    }
    let source = SkinGeometrySource {
        resource_patch: patch.to_string().into(),
        geometry_data: geometry_data.unwrap_or_else(|| render_api::ABSENT_GEOMETRY_DATA.into()),
        animations: animations.into(),
    };
    if source.resource_patch.len() + source.geometry_data.len()
        > render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES
    {
        return Err(Error::TooLarge);
    }
    let catalog = json!({"skins":[entry]}).to_string();
    if catalog.len() > render_api::MAX_SKIN_GEOMETRY_SOURCE_BYTES {
        return Err(Error::TooLarge);
    }
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut add = |name: &str, bytes: &[u8]| -> Result<(), Error> {
        let options = zip::write::SimpleFileOptions::DEFAULT
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file(name, options).map_err(|_| Error::Archive)?;
        zip.write_all(bytes).map_err(|_| Error::Archive)
    };
    add("manifest.json", manifest)?;
    add("skins.json", catalog.as_bytes())?;
    if source.geometry_data.as_ref() != render_api::ABSENT_GEOMETRY_DATA {
        add("geometry.json", source.geometry_data.as_bytes())?;
    }
    for (name, bytes) in files {
        add(&name, &bytes)?;
    }
    let pack = zip.finish().map_err(|_| Error::Archive)?.into_inner();
    Ok((Some(Arc::new(source)), Some(pack)))
}

/// Only an absent conventional layer can fall back to the skin's own model.
fn parse_layer(data: &[u8], name: &str) -> Result<bool, Error> {
    match super::parse_skin_geometry(data, Some(name)) {
        Ok(_) => Ok(true),
        Err(Error::MissingGeometry) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Named patch slots can supply the type of an inline strip.
fn slot(name: &str) -> Option<Kind> {
    KINDS.into_iter().find(|kind| kind.geometry_key() == name)
}

impl Strip {
    /// A typed descriptor must agree with its enclosing slot.
    fn kind(&self, hint: Option<Kind>) -> Result<Kind, Error> {
        let kind = match &self.kind {
            None => hint,
            Some(Value::String(s)) => match s.as_str() {
                "head" | "face" => Some(Kind::Face),
                "body_32x32" | "body32" => Some(Kind::Body32),
                "body_128x128" | "body128" => Some(Kind::Body128),
                other => slot(other),
            },
            Some(n) => KINDS
                .into_iter()
                .find(|kind| n.as_u64() == Some(kind.slot() as u64 + 1)),
        };
        kind.filter(|kind| hint.is_none_or(|hint| hint == *kind))
            .ok_or(Error::Animation)
    }

    /// Check frame layout before allocating pixels. Atlas alpha is independent of the base skin.
    fn decode(&self, kind: Kind, bytes: &[u8]) -> Result<SkinAnimation, Error> {
        let blinking = match &self.expression_type {
            None => false,
            Some(v) if v == 0 || v == "linear" => false,
            Some(v) if v == 1 || v == "blinking" => true,
            _ => return Err(Error::Animation),
        };
        let frames = self.frames as u32;
        let width: u32 = if kind == Kind::Body128 { 128 } else { 32 };
        let height = width.checked_mul(frames).ok_or(Error::Animation)?;
        if f64::from(frames) != self.frames
            || !frames.is_power_of_two()
            || self.image_width.is_some_and(|v| v != width)
            || self.image_height.is_some_and(|v| v != height)
        {
            return Err(Error::Animation);
        }
        let policy = assets::texture::policy::TexturePolicy::for_device(
            assets::texture::policy::MAX_TEXTURE_SIDE,
        );
        policy
            .source_bytes(width, height, true)
            .ok_or(Error::TooLarge)?;
        let mut reader =
            image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Png);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(width);
        limits.max_image_height = Some(height);
        limits.max_alloc = Some(policy.decode_bytes());
        reader.limits(limits);
        let pixels = reader.decode().map_err(|_| Error::Animation)?.into_rgba8();
        if pixels.dimensions() != (width, height) {
            return Err(Error::Animation);
        }
        Ok(SkinAnimation {
            kind,
            width,
            height,
            rgba8: pixels.into_raw().into(),
            frames,
            blinking,
        })
    }
}

/// Legacy model flags overlay explicit aliases in declaration order.
fn legacy(data: &str, name: &str, aliases: &mut Map<String, Value>) -> Result<(), Error> {
    let root: Value = serde_json::from_str(data).map_err(|_| Error::Geometry)?;
    if root.get("minecraft:geometry").is_some() {
        return Ok(());
    }
    let Some(model) = root.as_object().and_then(|models| {
        models.iter().find_map(|(key, model)| {
            key.split(':')
                .next()?
                .eq_ignore_ascii_case(name)
                .then_some(model)
        })
    }) else {
        return Ok(());
    };
    let mut bind = |flag: &str, clips: &[(&str, &str)]| {
        if model.get(flag).and_then(Value::as_bool) == Some(true) {
            for &(alias, clip) in clips {
                aliases.insert(alias.into(), Value::from(clip));
            }
        }
    };
    bind(
        "animationArmsDown",
        &[("move.arms", "animation.player.move.arms.stationary")],
    );
    bind(
        "animationArmsOutFront",
        &[
            ("move.arms", ARMS_OUT_FRONT_CLIP),
            ("riding.arms", "animation.player.riding.arms.zombie"),
            ("holding", "animation.player.holding.zombie"),
        ],
    );
    bind(
        "animationInvertedCrouch",
        &[("sneaking", "animation.player.move.sneaking.inverted")],
    );
    bind(
        "animationStatueOfLibertyArms",
        &[("move.arms", RAISED_ARM_CLIP)],
    );
    bind(
        "animationSingleArmAnimation",
        &[("move.arms", "animation.player.move.arms.single")],
    );
    bind(
        "animationNoHeadBob",
        &[("bob", "animation.player.bob.stationary")],
    );
    bind(
        "animationSingleLegAnimation",
        &[
            ("move.legs", "animation.player.move.legs.single"),
            ("swimming.legs", "animation.player.swim.legs.single"),
        ],
    );
    bind(
        "animationStationaryLegs",
        &[
            ("move.legs", "animation.player.move.legs.stationary"),
            ("swimming.legs", "animation.player.swim.legs.stationary"),
        ],
    );
    bind(
        "animationUpsideDown",
        &[
            (
                "humanoid_base_pose",
                "animation.player.base_pose.upside_down",
            ),
            ("look_at_target", "animation.player.look_at_target.inverted"),
            (
                "look_at_target_ui",
                "animation.player.look_at_target.inverted",
            ),
            ("move.legs", "animation.player.move.legs.inverted"),
        ],
    );
    Ok(())
}
