//! Applies saved world options before a server opens its little-endian level data.

use super::{
    world::{WorldError, failed},
    write_private,
};
use bridge::GameMode;
use launcher::local_worlds::{
    options::{Control, Storage, WorldOption as O, WorldOptions},
    world::{Difficulty, World},
};
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

/// `level.dat` holds a few kilobytes of settings; anything far larger is not read.
pub(super) const MAX_LEVEL_DAT_BYTES: u64 = 1 << 20;

/// A world's `level.dat`, read no further than [`MAX_LEVEL_DAT_BYTES`].
pub(super) enum LevelData {
    Missing,
    Read(Vec<u8>),
    /// Larger than the bound; never parsed or rewritten.
    Oversized,
}

/// Reads `path` without loading more than the bound.
pub(super) fn read(path: &Path) -> io::Result<LevelData> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(LevelData::Missing),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(MAX_LEVEL_DAT_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(if bytes.len() as u64 > MAX_LEVEL_DAT_BYTES {
        LevelData::Oversized
    } else {
        LevelData::Read(bytes)
    })
}

/// Replaces only owned fields in level data the server created; `fresh` level data from its first
/// start also takes the creation-only settings. Never writes level data the server has not
/// created, and leaves an oversized file untouched for it to read itself.
pub(super) fn configure(world: &World, dir: &Path, fresh: bool) -> Result<(), WorldError> {
    let path = dir.join("level.dat");
    let bytes = match read(&path) {
        Ok(LevelData::Read(bytes)) => bytes,
        Ok(LevelData::Missing | LevelData::Oversized) => return Ok(()),
        Err(error) => return Err(failed(format!("read world settings: {error}"))),
    };
    let data =
        configured(world, &bytes, fresh).ok_or_else(|| failed("invalid world level data"))?;
    let temporary = dir.join("level.dat.cinnabar");
    write_private(&temporary, &data)
        .and_then(|()| fs::rename(&temporary, &path))
        .map_err(|error| failed(format!("write world settings: {error}")))
}

/// Produces a complete level-data file while preserving unowned tags and the file version.
fn configured(world: &World, bytes: &[u8], fresh: bool) -> Option<Vec<u8>> {
    let (version, fields) = configured_fields(world, bytes, fresh)?;
    encode(version, fields)
}

/// Level data for a copy of `world` that leaves this launcher. It also records the game mode and
/// difficulty, which BDS otherwise takes from its server properties.
pub(super) fn exported(world: &World, bytes: &[u8], fresh: bool) -> Option<Vec<u8>> {
    let (version, mut fields) = configured_fields(world, bytes, fresh)?;
    let game_type: i32 = match world.game_mode {
        GameMode::Survival => 0,
        GameMode::Creative => 1,
        GameMode::Adventure => 2,
    };
    let difficulty: i32 = match world.difficulty {
        Difficulty::Peaceful => 0,
        Difficulty::Easy => 1,
        Difficulty::Normal => 2,
        Difficulty::Hard => 3,
    };
    put(&mut fields, "GameType", 3, &game_type.to_le_bytes());
    put(&mut fields, "Difficulty", 3, &difficulty.to_le_bytes());
    encode(version, fields)
}

/// The file version and root fields of `bytes` with `world`'s name and options applied.
fn configured_fields(world: &World, bytes: &[u8], fresh: bool) -> Option<([u8; 4], Fields)> {
    let version: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    let size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    let body = bytes.get(8..)?;
    if body.len() != size {
        return None;
    }
    let mut fields = read_fields(body)?;
    put(&mut fields, "LevelName", 8, &string(&world.name));
    let was_always_day = scalar(&fields, "daylightCycle") == Some(1);
    let options = &world.options;
    if world.backend == bridge::Backend::Bds {
        configure_experiments(&mut fields, options)?;
    }
    for &id in O::ALL {
        let definition = id.definition();
        if !id.supported_by(world.backend) || (definition.creation_only && !fresh) {
            continue;
        }
        let key = match definition.storage {
            Storage::Rule(key) | Storage::Level(key) | Storage::Property(_, key) => key,
            Storage::Combined | Storage::Config | Storage::Experiment(_) => continue,
        };
        let value = if id == O::SleepPercentage && !options.enabled(O::SleepSkipNight) {
            super::bds::SLEEP_DISABLED_PERCENTAGE
        } else {
            options.get(id)
        };
        match definition.control {
            Control::Toggle => put(&mut fields, key, 1, &[value as u8]),
            Control::Number { .. } | Control::Choice(_) => {
                put(&mut fields, key, 3, &value.to_le_bytes())
            }
        }
    }
    // Once used, cheats remain recorded even after the switch is turned off.
    if options.enabled(O::ActivateCheats) {
        put(&mut fields, "hasBeenLoadedInCreative", 1, &[1]);
    }
    put(
        &mut fields,
        "MultiplayerGameIntent",
        1,
        &[u8::from(options.enabled(O::Multiplayer))],
    );
    put(
        &mut fields,
        "daylightCycle",
        3,
        &(if options.enabled(O::AlwaysDay) {
            1i32
        } else if options.enabled(O::DaylightCycle) {
            0
        } else {
            2
        })
        .to_le_bytes(),
    );
    if options.enabled(O::AlwaysDay) && !was_always_day {
        const DAY: i64 = 24_000;
        let time = scalar(&fields, "Time").unwrap_or(0);
        let noon = time
            .saturating_sub(time.rem_euclid(DAY))
            .saturating_add(6_000);
        put(&mut fields, "Time", 4, &noon.to_le_bytes());
    }
    Some((version, fields))
}

/// Reads the original compound, retaining unknown and retired switches verbatim.
fn experiments(fields: &Fields) -> Option<Fields> {
    match fields.iter().find(|(name, _)| name == b"experiments") {
        Some((_, tag)) => read_fields(tag),
        None => Some(Fields::new()),
    }
}

/// Active switches are stored only when enabled. A stale launcher record cannot turn a
/// saved experiment off or erase the fact that this world once used experiments.
fn configure_experiments(fields: &mut Fields, options: &WorldOptions) -> Option<()> {
    let mut toggles = experiments(fields)?;
    // Usage markers and retired switches are metadata, not active experiments.
    let mut active = toggles.iter().any(|(name, tag)| {
        !matches!(
            name.as_slice(),
            b"experiments_ever_used" | b"saved_with_toggled_experiments" | b"data_driven_biomes"
        ) && tag[0] == 1
            && tag.last() != Some(&0)
    });
    for &id in O::ALL {
        if let Storage::Experiment(key) = id.definition().storage
            && (options.enabled(id) || scalar(&toggles, key).is_some_and(|v| v != 0))
        {
            put(&mut toggles, key, 1, &[1]);
            active = true;
        }
    }
    let ever = active || scalar(&toggles, "experiments_ever_used").is_some_and(|v| v != 0);
    put(&mut toggles, "experiments_ever_used", 1, &[u8::from(ever)]);
    put(
        &mut toggles,
        "saved_with_toggled_experiments",
        1,
        &[u8::from(active)],
    );
    let mut payload = Vec::new();
    for (_, tag) in toggles {
        payload.extend(tag);
    }
    payload.push(0);
    put(fields, "experiments", 10, &payload);
    Some(())
}

/// Writes root fields back as a complete level-data file.
fn encode(version: [u8; 4], fields: Fields) -> Option<Vec<u8>> {
    let mut body = vec![10, 0, 0];
    for (_, tag) in fields {
        body.extend(tag);
    }
    body.push(0);
    let mut output = version.to_vec();
    output.extend(u32::try_from(body.len()).ok()?.to_le_bytes());
    output.extend(body);
    Some(output)
}

type Fields = Vec<(Vec<u8>, Vec<u8>)>;

/// Replaces an owned tag without keeping duplicate values of the same name.
fn put(fields: &mut Fields, key: &str, kind: u8, payload: &[u8]) {
    fields.retain(|(name, _)| name != key.as_bytes());
    let mut tag = vec![kind];
    tag.extend(string(key));
    tag.extend(payload);
    fields.push((key.as_bytes().to_vec(), tag));
}

/// Encodes a length-prefixed NBT string.
fn string(value: &str) -> Vec<u8> {
    let mut bytes = (value.len() as u16).to_le_bytes().to_vec();
    bytes.extend(value.as_bytes());
    bytes
}

/// Reads raw root fields, retaining every byte of unknown payloads.
fn read_fields(bytes: &[u8]) -> Option<Fields> {
    let mut reader = Reader(bytes);
    if reader.take(1)? != [10] {
        return None;
    }
    reader.name()?;
    let mut fields = Vec::new();
    loop {
        let start = reader.0;
        let kind = reader.take(1)?[0];
        if kind == 0 {
            return reader.0.is_empty().then_some(fields);
        }
        let name = reader.name()?.to_vec();
        reader.skip(kind)?;
        fields.push((name, start[..start.len() - reader.0.len()].to_vec()));
    }
}

/// A checked cursor that walks nested payloads without a recursion limit.
struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    /// Takes a checked prefix and advances the cursor.
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(len)?;
        self.0 = tail;
        Some(head)
    }
    /// Reads an NBT name or string without changing its encoding.
    fn name(&mut self) -> Option<&'a [u8]> {
        let len = u16::from_le_bytes(self.take(2)?.try_into().ok()?);
        self.take(usize::from(len))
    }
    /// Reads a nonnegative collection length.
    fn len(&mut self) -> Option<usize> {
        usize::try_from(i32::from_le_bytes(self.take(4)?.try_into().ok()?)).ok()
    }
    /// Skips one payload, using a stack for nested lists and compounds.
    fn skip(&mut self, kind: u8) -> Option<()> {
        let mut pending = vec![(kind, 1usize)];
        while let Some((kind, count)) = pending.pop() {
            if count == 0 {
                continue;
            }
            if count > 1 {
                pending.push((kind, count - 1));
            }
            let size = match kind {
                1 => 1,
                2 => 2,
                3 | 5 => 4,
                4 | 6 => 8,
                7 => self.len()?,
                8 => {
                    self.name()?;
                    continue;
                }
                9 => {
                    let item = self.take(1)?[0];
                    let count = self.len()?;
                    if count > 0 && !(1..=12).contains(&item) {
                        return None;
                    }
                    pending.push((item, count));
                    continue;
                }
                10 => {
                    let next = self.take(1)?[0];
                    if next != 0 {
                        self.name()?;
                        pending.push((10, 1));
                        pending.push((next, 1));
                    }
                    continue;
                }
                11 => self.len()?.checked_mul(4)?,
                12 => self.len()?.checked_mul(8)?,
                _ => return None,
            };
            self.take(size)?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests;

/// Recovers options from worlds saved before the option catalog was introduced.
pub(super) fn read_options(path: &Path) -> launcher::local_worlds::options::WorldOptions {
    try_read_options(path).unwrap_or_default()
}

/// Reads options only from a complete, well-formed level-data file within the bound.
pub(super) fn try_read_options(
    path: &Path,
) -> Option<launcher::local_worlds::options::WorldOptions> {
    let LevelData::Read(bytes) = read(path).ok()? else {
        return None;
    };
    options_from(&bytes)
}

/// Parses options from complete level data.
pub(super) fn options_from(bytes: &[u8]) -> Option<launcher::local_worlds::options::WorldOptions> {
    let mut options = launcher::local_worlds::options::WorldOptions::default();
    let size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    if bytes.len() - 8 != size {
        return None;
    }
    let fields = read_fields(bytes.get(8..)?)?;
    let toggles = experiments(&fields)?;
    // BDS saves `MultiplayerGameIntent` as 0 even for multiplayer worlds; only the effective
    // `MultiplayerGame` flag describes a saved world.
    for &id in O::ALL {
        let key = match id.definition().storage {
            Storage::Rule(key) | Storage::Level(key) | Storage::Property(_, key) => key,
            Storage::Experiment(key) => {
                if scalar(&toggles, key).is_some_and(|v| v != 0) {
                    options.set(id, 1);
                }
                continue;
            }
            Storage::Combined | Storage::Config => continue,
        };
        if let Some((_, tag)) = fields.iter().find(|(name, _)| name == key.as_bytes()) {
            let data = &tag[3 + key.len()..];
            let value = match tag[0] {
                1 => data.first().map(|value| i32::from(*value)),
                3 => data.try_into().ok().map(i32::from_le_bytes),
                _ => None,
            };
            if let Some(value) = value {
                if id == O::SleepPercentage && value > 100 {
                    options.set(O::SleepSkipNight, 0);
                } else {
                    options.set(id, value);
                }
            }
        }
    }
    // Reading existing rules must preserve the saved cheats switch, not simulate UI activation.
    if !options.enabled(O::DaylightCycle)
        && fields.iter().any(|(name, tag)| {
            name == b"daylightCycle"
                && tag
                    .last_chunk::<4>()
                    .is_some_and(|bytes| i32::from_le_bytes(*bytes) == 1)
        })
    {
        options.set(O::AlwaysDay, 1);
    }
    let enabled = fields
        .iter()
        .find(|(name, _)| name == b"cheatsEnabled")
        .and_then(|(_, tag)| tag.last())
        .copied()
        .unwrap_or(0)
        != 0;
    options.restore_cheats(enabled);
    Some(options)
}

/// Reads a scalar field without changing its encoded payload.
fn scalar(fields: &Fields, key: &str) -> Option<i64> {
    let (_, tag) = fields.iter().find(|(name, _)| name == key.as_bytes())?;
    let data = tag.get(3 + key.len()..)?;
    match tag[0] {
        1 => Some(i64::from(*data.first()?)),
        3 => Some(i64::from(i32::from_le_bytes(data.try_into().ok()?))),
        4 => Some(i64::from_le_bytes(data.try_into().ok()?)),
        _ => None,
    }
}
