//! A streaming 32-bit float WAV writer for captured game audio.

use std::{
    fs::File,
    io::{self, BufWriter, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

const HEADER_BYTES: u32 = 44;
const FLOAT_FORMAT: u16 = 3;

pub struct WavWriter {
    out: BufWriter<File>,
    path: PathBuf,
    data_bytes: u32,
}

/// A WAV path proven writable but not changed yet, so an earlier file there survives until
/// [`WavFile::begin`].
pub struct WavFile {
    file: File,
    path: PathBuf,
}

impl WavFile {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        Ok(Self {
            file,
            path: path.to_owned(),
        })
    }

    /// Replaces the file's contents with a new recording.
    pub fn begin(self, channels: u16, rate: u32) -> io::Result<WavWriter> {
        self.file.set_len(0)?;
        let mut out = BufWriter::new(self.file);
        let block = channels * 4;
        out.write_all(b"RIFF")?;
        out.write_all(&(HEADER_BYTES - 8).to_le_bytes())?;
        out.write_all(b"WAVEfmt ")?;
        out.write_all(&16_u32.to_le_bytes())?;
        out.write_all(&FLOAT_FORMAT.to_le_bytes())?;
        out.write_all(&channels.to_le_bytes())?;
        out.write_all(&rate.to_le_bytes())?;
        out.write_all(&(rate * u32::from(block)).to_le_bytes())?;
        out.write_all(&block.to_le_bytes())?;
        out.write_all(&32_u16.to_le_bytes())?;
        out.write_all(b"data")?;
        out.write_all(&0_u32.to_le_bytes())?;
        Ok(WavWriter {
            out,
            path: self.path,
            data_bytes: 0,
        })
    }
}

impl WavWriter {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends interleaved samples.
    pub fn write(&mut self, samples: impl IntoIterator<Item = f32>) -> io::Result<()> {
        for sample in samples {
            self.out.write_all(&sample.to_le_bytes())?;
            self.data_bytes = self.data_bytes.saturating_add(4);
        }
        Ok(())
    }

    /// Patches the chunk sizes and flushes.
    pub fn finish(mut self) -> io::Result<PathBuf> {
        self.out.flush()?;
        let mut file = self.out.into_inner().map_err(io::Error::other)?;
        file.seek(SeekFrom::Start(4))?;
        file.write_all(&(HEADER_BYTES - 8 + self.data_bytes).to_le_bytes())?;
        file.seek(SeekFrom::Start(40))?;
        file.write_all(&self.data_bytes.to_le_bytes())?;
        file.sync_all()?;
        Ok(self.path)
    }
}

/// Interleaved samples owed for output frame `frame` at `fps`, so every second carries
/// exactly `rate` sample frames even when `rate / fps` is fractional.
pub fn samples_for_frame(rate: u32, channels: u16, fps: u32, frame: u64) -> usize {
    let at = |frame: u64| u128::from(frame) * u128::from(rate) / u128::from(fps.max(1));
    let frames = at(frame + 1) - at(frame);
    usize::try_from(frames).unwrap_or(usize::MAX) * usize::from(channels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_replaces_an_earlier_file_and_patches_its_sizes() {
        let path = std::env::temp_dir().join(format!("cinnabar-wav-{}.wav", std::process::id()));
        let earlier = vec![7; 4096];
        std::fs::write(&path, &earlier).unwrap();
        let file = WavFile::open(&path).unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            earlier,
            "opening changes nothing"
        );
        let mut wav = file.begin(2, 48_000).unwrap();
        wav.write([0.5, -0.5, 0.25, -0.25]).unwrap();
        let path = wav.finish().unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 44 + 16);
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 36 + 16);
        assert_eq!(u16::from_le_bytes(bytes[20..22].try_into().unwrap()), 3);
        assert_eq!(u32::from_le_bytes(bytes[40..44].try_into().unwrap()), 16);
        assert_eq!(f32::from_le_bytes(bytes[44..48].try_into().unwrap()), 0.5);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn audio_per_frame_sums_to_the_rate() {
        let total: usize = (0..30)
            .map(|frame| samples_for_frame(44_100, 2, 30, frame))
            .sum();
        assert_eq!(total, 44_100 * 2);
        assert_eq!(samples_for_frame(48_000, 2, 60, 0), 1_600);
    }
}
