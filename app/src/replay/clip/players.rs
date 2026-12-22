//! The players after a clip's terrain: shared skins, then shared looks, then each sample's bodies.

use super::{MAX_CAMERA_OFFSET, invalid, read_float, read_word, write_words};
use crate::replay::{
    Sample,
    players::{
        Look, MAX_PLAYERS, MAX_PLAYERS_PER_SAMPLE, MAX_SKIN_BYTES, Motion, PlayerFrame, skin_bytes,
    },
};
use client_world::{RECORDED_FLAG_MASK, RecordedItem};
use render_api::{
    CAPE_DIMENSIONS, CLASSIC_SKIN_SIDE, CapeImage, MAX_SKIN_ANIMATION_LAYERS,
    MAX_SKIN_GEOMETRY_SOURCE_BYTES, MAX_STANDARD_SKIN_SIDE, SkinAnimation, SkinAnimationKind,
    SkinGeometrySource, StandardSkin,
};
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    sync::Arc,
};

const MAX_NAME_BYTES: usize = 256;
const NONE: u32 = u32::MAX;
const ENCHANTED: u32 = 1;
const DYED: u32 = 1 << 1;
const TRIMMED: u32 = 1 << 2;
const ON_GROUND: u32 = 1 << 16;
const ANIMATION_KINDS: [SkinAnimationKind; MAX_SKIN_ANIMATION_LAYERS] = [
    SkinAnimationKind::Face,
    SkinAnimationKind::Body32,
    SkinAnimationKind::Body128,
];

/// Writes every look once. A player whose skin no longer fits wears the default one.
pub(super) fn write(samples: &[Sample], out: &mut impl Write) -> io::Result<()> {
    let mut skins = Vec::<&StandardSkin>::new();
    let mut total_bytes = 0;
    let mut looks = Vec::<(u32, &Look)>::new();
    let mut indices = HashMap::<*const Look, u32>::new();
    for frame in samples.iter().flat_map(|sample| &sample.players) {
        indices.entry(Arc::as_ptr(&frame.look)).or_insert_with(|| {
            let skin = frame.look.skin.as_deref().and_then(|skin| {
                let known = skins.iter().position(|known| *known == skin);
                known.or_else(|| {
                    let bytes = total_bytes + skin_bytes(skin);
                    (is_valid(skin) && bytes <= MAX_SKIN_BYTES).then(|| {
                        total_bytes = bytes;
                        skins.push(skin);
                        skins.len() - 1
                    })
                })
            });
            looks.push((skin.map_or(NONE, |index| index as u32), &frame.look));
            looks.len() as u32 - 1
        });
    }
    write_words(out, [skins.len() as u32])?;
    for skin in skins {
        write_skin(skin, out)?;
    }
    write_words(out, [looks.len() as u32])?;
    for (skin, look) in looks {
        write_words(out, [skin])?;
        for item in &look.equipment {
            write_item(item.as_ref(), out)?;
        }
    }
    for sample in samples {
        write_words(out, [sample.players.len() as u32])?;
        for frame in &sample.players {
            let motion = &frame.motion;
            write_words(out, [frame.player, indices[&Arc::as_ptr(&frame.look)]])?;
            write_words(
                out,
                motion
                    .position
                    .into_iter()
                    .chain([
                        motion.pitch,
                        motion.yaw,
                        motion.head_yaw,
                        motion.scale,
                        motion.swing,
                    ])
                    .map(f32::to_bits),
            )?;
            let ground = if motion.on_ground { ON_GROUND } else { 0 };
            write_words(out, [u32::from(motion.flags) | ground])?;
        }
    }
    Ok(())
}

pub(super) fn read(samples: &mut [Sample], input: &mut impl Read) -> io::Result<()> {
    let mut budget = MAX_SKIN_BYTES;
    let max_looks = samples.len() * MAX_PLAYERS_PER_SAMPLE;
    let mut skins = Vec::new();
    for _ in 0..read_count(input, max_looks)? {
        skins.push(Arc::new(read_skin(input, &mut budget)?));
    }
    let mut looks = Vec::new();
    for _ in 0..read_count(input, max_looks)? {
        let skin = match read_word(input)? {
            NONE => None,
            index => Some(
                skins
                    .get(index as usize)
                    .cloned()
                    .ok_or_else(|| invalid("unknown replay skin"))?,
            ),
        };
        let mut equipment = std::array::from_fn(|_| None);
        for item in &mut equipment {
            *item = read_item(input)?;
        }
        looks.push(Arc::new(Look { skin, equipment }));
    }
    for sample in samples {
        for _ in 0..read_count(input, MAX_PLAYERS_PER_SAMPLE)? {
            let player = read_word(input)?;
            let look = looks
                .get(read_word(input)? as usize)
                .cloned()
                .ok_or_else(|| invalid("unknown replay player look"))?;
            let mut floats = [0.0; 8];
            for value in &mut floats {
                *value = read_float(input)?;
            }
            let [x, y, z, pitch, yaw, head_yaw, scale, swing] = floats;
            let bits = read_word(input)?;
            let motion = Motion {
                position: [x, y, z],
                pitch,
                yaw,
                head_yaw,
                scale,
                swing,
                flags: bits as u16,
                on_ground: bits & ON_GROUND != 0,
            };
            if player as usize >= MAX_PLAYERS
                || sample.players.iter().any(|other| other.player == player)
                || !motion.is_finite()
                || motion
                    .position
                    .iter()
                    .any(|axis| axis.abs() > MAX_CAMERA_OFFSET)
                || motion.scale < 0.0
                || !(0.0..1.0).contains(&motion.swing)
                || bits & !(u32::from(RECORDED_FLAG_MASK) | ON_GROUND) != 0
            {
                return Err(invalid("invalid replay player"));
            }
            sample.players.push(PlayerFrame {
                player,
                look,
                motion,
            });
        }
    }
    Ok(())
}

fn read_count(input: &mut impl Read, limit: usize) -> io::Result<usize> {
    let count = read_word(input)? as usize;
    if count > limit {
        return Err(invalid("replay player count exceeds its bounds"));
    }
    Ok(count)
}

fn raster_bytes(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

fn is_skin_size(width: u32, height: u32) -> bool {
    let classic = CLASSIC_SKIN_SIDE as u32;
    let square = width == height
        && width.is_power_of_two()
        && (classic..=MAX_STANDARD_SKIN_SIDE).contains(&width);
    square || (width, height) == (classic, classic / 2)
}

fn is_geometry_size(patch: usize, data: usize, animations: usize) -> bool {
    patch.saturating_add(data) <= MAX_SKIN_GEOMETRY_SOURCE_BYTES
        && animations <= MAX_SKIN_ANIMATION_LAYERS
}

fn is_animation_size(width: u32, height: u32, frames: u32) -> bool {
    width > 0 && (1..=height).contains(&frames)
}

/// Whether the renderer accepts the skin, as protocol admission checks one from a server.
fn is_valid(skin: &StandardSkin) -> bool {
    is_skin_size(skin.width, skin.height)
        && raster_bytes(skin.width, skin.height) == Some(skin.rgba8.len())
        && skin.cape.as_ref().is_none_or(CapeImage::is_valid)
        && skin.geometry.as_ref().is_none_or(|geometry| {
            is_geometry_size(
                geometry.resource_patch.len(),
                geometry.geometry_data.len(),
                geometry.animations.len(),
            ) && geometry.animations.iter().all(|image| {
                is_animation_size(image.width, image.height, image.frames)
                    && raster_bytes(image.width, image.height) == Some(image.rgba8.len())
            })
        })
}

fn write_skin(skin: &StandardSkin, out: &mut impl Write) -> io::Result<()> {
    let cape = skin
        .cape
        .as_ref()
        .map_or([0; 2], |cape| [cape.width, cape.height]);
    write_words(out, [skin.width, skin.height])?;
    write_words(out, cape)?;
    write_words(out, [u32::from(skin.geometry.is_some())])?;
    out.write_all(&skin.rgba8)?;
    if let Some(cape) = &skin.cape {
        out.write_all(&cape.rgba8)?;
    }
    let Some(geometry) = &skin.geometry else {
        return Ok(());
    };
    write_words(
        out,
        [
            geometry.resource_patch.len() as u32,
            geometry.geometry_data.len() as u32,
            geometry.animations.len() as u32,
        ],
    )?;
    out.write_all(geometry.resource_patch.as_bytes())?;
    out.write_all(geometry.geometry_data.as_bytes())?;
    for image in geometry.animations.iter() {
        write_words(
            out,
            [
                image.kind.slot() as u32,
                image.width,
                image.height,
                image.frames,
                u32::from(image.blinking),
            ],
        )?;
        out.write_all(&image.rgba8)?;
    }
    Ok(())
}

/// Reads a skin, checking every size the renderer limits before the data it announces.
fn read_skin(input: &mut impl Read, budget: &mut usize) -> io::Result<StandardSkin> {
    let [width, height, cape_width, cape_height, has_geometry] = read_array(input)?;
    let cape_size = (cape_width, cape_height);
    if !is_skin_size(width, height)
        || !(cape_size == (0, 0) || CAPE_DIMENSIONS.contains(&cape_size))
    {
        return Err(invalid("invalid replay skin"));
    }
    let rgba8 = read_raster(input, width, height, budget)?;
    let cape = match cape_size {
        (0, 0) => None,
        (width, height) => Some(CapeImage {
            width,
            height,
            rgba8: read_raster(input, width, height, budget)?.into(),
        }),
    };
    let geometry = match has_geometry {
        0 => None,
        1 => Some(Arc::new(read_geometry(input, budget)?)),
        _ => return Err(invalid("invalid replay skin")),
    };
    Ok(StandardSkin {
        width,
        height,
        rgba8: rgba8.into(),
        cape,
        geometry,
    })
}

fn read_geometry(input: &mut impl Read, budget: &mut usize) -> io::Result<SkinGeometrySource> {
    let [patch, data, animations] = read_array(input)?;
    if !is_geometry_size(patch as usize, data as usize, animations as usize) {
        return Err(invalid("invalid replay skin"));
    }
    let resource_patch = read_text(input, patch, budget)?;
    let geometry_data = read_text(input, data, budget)?;
    let mut images = Vec::new();
    for _ in 0..animations {
        let [kind, width, height, frames, blinking] = read_array(input)?;
        if !is_animation_size(width, height, frames) {
            return Err(invalid("invalid replay skin"));
        }
        images.push(SkinAnimation {
            kind: *ANIMATION_KINDS
                .get(kind as usize)
                .ok_or_else(|| invalid("invalid replay skin"))?,
            width,
            height,
            rgba8: read_raster(input, width, height, budget)?.into(),
            frames,
            blinking: blinking != 0,
        });
    }
    Ok(SkinGeometrySource {
        resource_patch,
        geometry_data,
        animations: images.into(),
    })
}

fn write_item(item: Option<&RecordedItem>, out: &mut impl Write) -> io::Result<()> {
    let fits = |name: &str| (1..=MAX_NAME_BYTES).contains(&name.len());
    let Some(item) = item.filter(|item| fits(&item.identifier)) else {
        return write_words(out, [0]);
    };
    let trim = item
        .trim
        .as_ref()
        .filter(|trim| fits(&trim.material) && fits(&trim.pattern));
    write_text(&item.identifier, out)?;
    let bits = [
        (item.enchanted, ENCHANTED),
        (item.dye_rgb.is_some(), DYED),
        (trim.is_some(), TRIMMED),
    ]
    .into_iter()
    .filter(|(set, _)| *set)
    .fold(0, |bits, (_, bit)| bits | bit);
    write_words(
        out,
        [
            bits,
            item.metadata,
            item.dye_rgb.unwrap_or_default(),
            item.block_runtime_id as u32,
        ],
    )?;
    if let Some(trim) = trim {
        write_text(&trim.material, out)?;
        write_text(&trim.pattern, out)?;
    }
    Ok(())
}

fn read_item(input: &mut impl Read) -> io::Result<Option<RecordedItem>> {
    let identifier = read_name(input)?;
    if identifier.is_empty() {
        return Ok(None);
    }
    let [bits, metadata, dye_rgb, block_runtime_id] = read_array(input)?;
    if bits & !(ENCHANTED | DYED | TRIMMED) != 0 {
        return Err(invalid("invalid replay item"));
    }
    Ok(Some(RecordedItem {
        identifier,
        metadata,
        enchanted: bits & ENCHANTED != 0,
        dye_rgb: (bits & DYED != 0).then_some(dye_rgb),
        block_runtime_id: block_runtime_id as i32,
        trim: if bits & TRIMMED != 0 {
            Some(render_api::ItemTrim {
                material: read_name(input)?,
                pattern: read_name(input)?,
            })
        } else {
            None
        },
    }))
}

fn write_text(text: &str, out: &mut impl Write) -> io::Result<()> {
    write_words(out, [text.len() as u32])?;
    out.write_all(text.as_bytes())
}

fn read_name(input: &mut impl Read) -> io::Result<Arc<str>> {
    let length = read_word(input)?;
    let mut budget = MAX_NAME_BYTES;
    read_text(input, length, &mut budget)
}

fn read_text(input: &mut impl Read, length: u32, budget: &mut usize) -> io::Result<Arc<str>> {
    String::from_utf8(read_blob(input, length as usize, budget)?)
        .map(Into::into)
        .map_err(|_| invalid("invalid replay text"))
}

fn read_raster(
    input: &mut impl Read,
    width: u32,
    height: u32,
    budget: &mut usize,
) -> io::Result<Vec<u8>> {
    let length = raster_bytes(width, height).ok_or_else(|| invalid("invalid replay skin"))?;
    read_blob(input, length, budget)
}

/// Reads `length` bytes out of `budget`, reserving no memory for bytes the file lacks.
fn read_blob(input: &mut impl Read, length: usize, budget: &mut usize) -> io::Result<Vec<u8>> {
    *budget = budget
        .checked_sub(length)
        .ok_or_else(|| invalid("replay player data exceeds its bounds"))?;
    let mut bytes = Vec::new();
    input.take(length as u64).read_to_end(&mut bytes)?;
    if bytes.len() != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(bytes)
}

fn read_array<const N: usize>(input: &mut impl Read) -> io::Result<[u32; N]> {
    let mut words = [0; N];
    for word in &mut words {
        *word = read_word(input)?;
    }
    Ok(words)
}

#[cfg(test)]
mod tests;
