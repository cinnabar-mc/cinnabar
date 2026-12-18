use super::{MAX_SAMPLES, MAX_SECTIONS, Pose, SECTION_RADIUS, Sample, WINDOW};
use bevy::prelude::{Quat, Vec3};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use world::{BLOCKS_PER_SUB_CHUNK, SubChunkKey};

const MAGIC: [u8; 8] = *b"CNBRREP1";
const MAX_CAMERA_OFFSET: f32 = 64_000_000.0;

pub(super) type Cells = [u32; BLOCKS_PER_SUB_CHUNK];

pub(super) struct Clip {
    pub(super) carrier: [u8; 32],
    pub(super) sky_ticks: u32,
    pub(super) weather: [f32; 2],
    pub(super) samples: Vec<Sample>,
    pub(super) sections: BTreeMap<SubChunkKey, Box<Cells>>,
}

impl Clip {
    pub(super) fn duration(&self) -> Duration {
        self.samples.last().expect("clip has samples").at
    }

    pub(super) fn pose_at(&self, at: Duration) -> Pose {
        let next = self.samples.partition_point(|sample| sample.at <= at);
        let before = self.samples[next.saturating_sub(1)];
        let Some(after) = self.samples.get(next) else {
            return before.pose;
        };
        let alpha =
            at.saturating_sub(before.at).as_secs_f32() / (after.at - before.at).as_secs_f32();
        before.pose.interpolate(after.pose, alpha)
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
            .with_extension("cnbrreplay");
        pending.persist_noclobber(&path)?;
        Ok(path)
    }

    pub(super) fn open(path: &Path) -> io::Result<Self> {
        Self::read(BufReader::new(File::open(path)?))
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
                    .map(f32::to_bits),
            )?;
        }
        for (key, cells) in &self.sections {
            write_words(&mut out, [key.x as u32, key.y as u32, key.z as u32])?;
            write_words(&mut out, cells.iter().copied())?;
        }
        Ok(())
    }

    fn read(mut input: impl Read) -> io::Result<Self> {
        if read_bytes(&mut input)? != MAGIC {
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
        if !(1..=MAX_SAMPLES).contains(&sample_count)
            || !(1..=MAX_SECTIONS).contains(&section_count)
        {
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
            if at > WINDOW
                || samples.last().map_or(!at.is_zero(), |last| last.at >= at)
                || !position.is_finite()
                || position.abs().max_element() > MAX_CAMERA_OFFSET
                || !rotation.is_normalized()
            {
                return Err(invalid("invalid replay camera sample"));
            }
            samples.push(Sample {
                at,
                pose: Pose { position, rotation },
            });
        }

        let mut sections = BTreeMap::new();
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
            let mut cells = Box::new([0; BLOCKS_PER_SUB_CHUNK]);
            for value in &mut *cells {
                *value = read_word(&mut input)?;
            }
            if sections
                .insert(SubChunkKey::new(0, x, y, z), cells)
                .is_some()
            {
                return Err(invalid("duplicate replay terrain section"));
            }
        }
        if input.read(&mut [0; 1])? != 0 {
            return Err(invalid("trailing replay data"));
        }
        Ok(Self {
            carrier,
            sky_ticks,
            weather,
            samples,
            sections,
        })
    }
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
