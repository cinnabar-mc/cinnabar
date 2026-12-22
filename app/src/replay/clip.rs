use super::{
    EXTENSION, MAX_SAMPLES, MAX_SECTIONS, Pose, SECTION_RADIUS, Sample, WINDOW,
    players::{Look, MAX_PLAYERS, Motion},
};
use bevy::prelude::{PerspectiveProjection, Quat, Vec3};
use std::{
    collections::BTreeMap,
    f32::consts::PI,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use world::{BLOCKS_PER_SUB_CHUNK, SubChunkKey};

mod players;

const MAGIC: [u8; 8] = *b"CNBRREP4";
const CAMERA_ONLY_MAGIC: [u8; 8] = *b"CNBRREP3";
const FIXED_FOV_MAGIC: [u8; 8] = *b"CNBRREP2";
const SINGLE_STORAGE_MAGIC: [u8; 8] = *b"CNBRREP1";
const MAX_CAMERA_OFFSET: f32 = 64_000_000.0;
const NO_EYES: u32 = u32::MAX;

pub(super) type Cells = [u32; BLOCKS_PER_SUB_CHUNK];

pub(super) struct Clip {
    pub(super) carrier: [u8; 32],
    pub(super) sky_ticks: u32,
    pub(super) weather: [f32; 2],
    pub(super) samples: Vec<Sample>,
    pub(super) sections: BTreeMap<SubChunkKey, Box<[Cells]>>,
}

impl Clip {
    pub(super) fn duration(&self) -> Duration {
        self.samples.last().expect("clip has samples").at
    }

    pub(super) fn pose_at(&self, at: Duration) -> Pose {
        let (before, after) = self.samples_around(at);
        match after {
            Some(after) => before
                .pose
                .interpolate(after.pose, progress(before, after, at)),
            None => before.pose,
        }
    }

    /// The player whose eyes the recorded camera looks through.
    pub(super) fn eyes_at(&self, at: Duration) -> Option<u32> {
        self.samples_around(at).0.eyes
    }

    /// One player's look and body, or `None` while the clip does not show it. Past the end the
    /// body moves on as it last did, so a tick reaching over the end passes through its last pose.
    pub(super) fn player_at(&self, player: u32, at: Duration) -> Option<(&Arc<Look>, Motion)> {
        const STRIDE: Duration = simulation_clock::TICK_DURATION;
        let end = self.duration();
        if at > end
            && let Some((_, from)) = self.player_at(player, end.saturating_sub(STRIDE))
            && let Some((look, to)) = self.player_at(player, end)
            && !from.teleports_to(&to, STRIDE)
        {
            let alpha = 1.0 + (at - end).as_secs_f32() / STRIDE.as_secs_f32();
            return Some((look, from.interpolate(to, STRIDE, alpha)));
        }
        let (before, after) = self.samples_around(at);
        let from = before.player(player)?;
        let motion = match after.and_then(|after| Some((after, after.player(player)?))) {
            Some((after, to)) => from.motion.interpolate(
                to.motion,
                after.at - before.at,
                progress(before, after, at),
            ),
            None => from.motion,
        };
        Some((&from.look, motion))
    }

    /// The last sample no later than `at`, and the one following it.
    fn samples_around(&self, at: Duration) -> (&Sample, Option<&Sample>) {
        let next = self.samples.partition_point(|sample| sample.at <= at);
        (
            &self.samples[next.saturating_sub(1)],
            self.samples.get(next),
        )
    }

    pub(super) fn save(&self, directory: &Path) -> io::Result<PathBuf> {
        std::fs::create_dir_all(directory)?;
        let mut pending = tempfile::Builder::new()
            .prefix(".saving-")
            .tempfile_in(directory)?;
        let mut output = BufWriter::new(pending.as_file_mut());
        self.write(&mut output)?;
        output.flush()?;
        drop(output);

        let file = pending
            .path()
            .file_name()
            .expect("temporary file has a name");
        let path = directory
            .join(format!(
                "replay-{}",
                file.to_string_lossy().trim_start_matches(".saving-")
            ))
            .with_extension(EXTENSION);
        pending.persist_noclobber(&path)?;
        Ok(path)
    }

    pub(super) fn open(path: &Path) -> io::Result<Self> {
        Self::read(BufReader::new(File::open(path)?))
    }

    /// Reads a clip without its terrain and players.
    pub(super) fn peek(path: &Path) -> io::Result<Self> {
        Ok(Self::read_header(&mut BufReader::new(File::open(path)?))?.0)
    }

    fn write(&self, mut out: impl Write) -> io::Result<()> {
        out.write_all(&MAGIC)?;
        out.write_all(&self.carrier)?;
        write_words(
            &mut out,
            [
                self.sky_ticks,
                self.weather[0].to_bits(),
                self.weather[1].to_bits(),
            ],
        )?;
        write_words(
            &mut out,
            [self.samples.len() as u32, self.sections.len() as u32],
        )?;
        for sample in &self.samples {
            write_words(&mut out, [sample.at.as_millis() as u32])?;
            write_words(
                &mut out,
                sample
                    .pose
                    .position
                    .to_array()
                    .into_iter()
                    .chain(sample.pose.rotation.to_array())
                    .chain([sample.pose.fov])
                    .map(f32::to_bits),
            )?;
            write_words(&mut out, [sample.eyes.unwrap_or(NO_EYES)])?;
        }
        for (key, layers) in &self.sections {
            write_words(&mut out, [key.x as u32, key.y as u32, key.z as u32])?;
            write_words(&mut out, [layers.len() as u32])?;
            write_words(&mut out, layers.iter().flatten().copied())?;
        }
        players::write(&self.samples, &mut out)
    }

    /// Reads up to the terrain, with the storage format and section count that follow.
    fn read_header(mut input: impl Read) -> io::Result<(Self, [u8; 8], usize)> {
        let magic = read_bytes(&mut input)?;
        if !matches!(
            magic,
            MAGIC | CAMERA_ONLY_MAGIC | FIXED_FOV_MAGIC | SINGLE_STORAGE_MAGIC
        ) {
            return Err(invalid("unsupported replay format"));
        }
        let carrier = read_bytes(&mut input)?;
        let sky_ticks = read_word(&mut input)?;
        let weather = [read_float(&mut input)?, read_float(&mut input)?];
        if sky_ticks >= world::TICKS_PER_DAY
            || weather.iter().any(|level| !(0.0..=1.0).contains(level))
        {
            return Err(invalid("invalid replay environment"));
        }
        let sample_count = read_word(&mut input)? as usize;
        let section_count = read_word(&mut input)? as usize;
        if !(1..=MAX_SAMPLES).contains(&sample_count) || section_count > MAX_SECTIONS {
            return Err(invalid("replay sample or terrain count exceeds its bounds"));
        }

        let mut samples = Vec::<Sample>::with_capacity(sample_count);
        for _ in 0..sample_count {
            let at = Duration::from_millis(u64::from(read_word(&mut input)?));
            let position = Vec3::new(
                read_float(&mut input)?,
                read_float(&mut input)?,
                read_float(&mut input)?,
            );
            let rotation = Quat::from_xyzw(
                read_float(&mut input)?,
                read_float(&mut input)?,
                read_float(&mut input)?,
                read_float(&mut input)?,
            );
            let fov = if matches!(magic, MAGIC | CAMERA_ONLY_MAGIC) {
                read_float(&mut input)?
            } else {
                PerspectiveProjection::default().fov
            };
            let eyes = if magic == MAGIC {
                Some(read_word(&mut input)?).filter(|eyes| *eyes != NO_EYES)
            } else {
                None
            };
            if at > WINDOW
                || samples.last().map_or(!at.is_zero(), |last| last.at >= at)
                || !position.is_finite()
                || position.abs().max_element() > MAX_CAMERA_OFFSET
                || !rotation.is_normalized()
                || !(fov > 0.0 && fov < PI)
                || eyes.is_some_and(|eyes| eyes as usize >= MAX_PLAYERS)
            {
                return Err(invalid("invalid replay camera sample"));
            }
            samples.push(Sample {
                at,
                pose: Pose {
                    position,
                    rotation,
                    fov,
                },
                eyes,
                players: Vec::new(),
            });
        }

        let clip = Self {
            carrier,
            sky_ticks,
            weather,
            samples,
            sections: BTreeMap::new(),
        };
        Ok((clip, magic, section_count))
    }

    fn read(mut input: impl Read) -> io::Result<Self> {
        let (mut clip, magic, section_count) = Self::read_header(&mut input)?;
        for _ in 0..section_count {
            let [x, y, z] = [
                read_word(&mut input)? as i32,
                read_word(&mut input)? as i32,
                read_word(&mut input)? as i32,
            ];
            if [x, y, z]
                .into_iter()
                .any(|value| !(-SECTION_RADIUS..=SECTION_RADIUS).contains(&value))
            {
                return Err(invalid("invalid replay section coordinate"));
            }
            let count = if magic == SINGLE_STORAGE_MAGIC {
                1
            } else {
                read_word(&mut input)? as usize
            };
            if !(1..=world::MAX_STORAGE_COUNT).contains(&count) {
                return Err(invalid("invalid replay storage count"));
            }
            let mut layers = vec![[0; BLOCKS_PER_SUB_CHUNK]; count].into_boxed_slice();
            for value in layers.iter_mut().flatten() {
                *value = read_word(&mut input)?;
            }
            if clip
                .sections
                .insert(SubChunkKey::new(0, x, y, z), layers)
                .is_some()
            {
                return Err(invalid("duplicate replay terrain section"));
            }
        }
        if magic == MAGIC {
            players::read(&mut clip.samples, &mut input)?;
        }
        if input.read(&mut [0; 1])? != 0 {
            return Err(invalid("trailing replay data"));
        }
        Ok(clip)
    }
}

/// How far `at` lies from one sample to the next.
fn progress(before: &Sample, after: &Sample, at: Duration) -> f32 {
    at.saturating_sub(before.at).as_secs_f32() / (after.at - before.at).as_secs_f32()
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn read_bytes<const N: usize>(input: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_word(input: &mut impl Read) -> io::Result<u32> {
    Ok(u32::from_le_bytes(read_bytes(input)?))
}

fn read_float(input: &mut impl Read) -> io::Result<f32> {
    Ok(f32::from_bits(read_word(input)?))
}

fn write_words(out: &mut impl Write, words: impl IntoIterator<Item = u32>) -> io::Result<()> {
    for word in words {
        out.write_all(&word.to_le_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storage_counts_are_bounded_and_older_clips_remain_readable() {
        let key = SubChunkKey::new(0, 0, 0, 0);
        let clip = Clip {
            carrier: [0; 32],
            sky_ticks: 0,
            weather: [0.0; 2],
            samples: vec![super::super::tests::sample(0, 0.0)],
            sections: [(key, vec![[7; BLOCKS_PER_SUB_CHUNK]].into_boxed_slice())].into(),
        };
        let mut bytes = Vec::new();
        clip.write(&mut bytes).unwrap();
        // The first format without players ends at its terrain and names no eyes.
        let no_players = 3 * 4;
        bytes.truncate(bytes.len() - no_players);
        let section = bytes.len() - std::mem::size_of::<Cells>() - 4 * 4;
        bytes.drain(section - 4..section);
        bytes[..MAGIC.len()].copy_from_slice(&CAMERA_ONLY_MAGIC);
        let opened = Clip::read(bytes.as_slice()).unwrap();
        assert_eq!(opened.sections, clip.sections);
        assert_eq!(opened.eyes_at(Duration::ZERO), None);
        assert!(opened.samples[0].players.is_empty());
        let offset = bytes.len() - std::mem::size_of::<Cells>() - 4;
        for invalid in [0, world::MAX_STORAGE_COUNT as u32 + 1, u32::MAX] {
            bytes[offset..offset + 4].copy_from_slice(&invalid.to_le_bytes());
            assert_eq!(
                Clip::read(bytes.as_slice()).err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
        }
        bytes[offset..offset + 4].copy_from_slice(&1_u32.to_le_bytes());
        let section = offset - 3 * 4;
        bytes.drain(section - 4..section);
        bytes[..MAGIC.len()].copy_from_slice(&FIXED_FOV_MAGIC);
        assert_eq!(
            Clip::read(bytes.as_slice()).unwrap().sections,
            clip.sections
        );
        bytes.drain(offset - 4..offset);
        bytes[..MAGIC.len()].copy_from_slice(&SINGLE_STORAGE_MAGIC);
        assert_eq!(
            Clip::read(bytes.as_slice()).unwrap().sections,
            clip.sections
        );
    }
}
