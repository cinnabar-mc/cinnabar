//! Flat-colour readouts in tightly packed, row-major RGBA8.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::scenario::validate_images;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeRule {
    pub id: String,
    pub region: [u32; 4],
    pub rgba: [u8; 4],
    #[serde(default)]
    pub tolerance: [u8; 4],
}

impl ProbeRule {
    /// Rejects empty, overflowing and partially off-screen regions.
    pub(crate) fn check_bounds(&self, [width, height]: [u32; 2]) -> Result<()> {
        let [x, y, w, h] = self.region;
        ensure!(
            w != 0
                && h != 0
                && x.checked_add(w).is_some_and(|v| v <= width)
                && y.checked_add(h).is_some_and(|v| v <= height),
            "{}: invalid region {:?}",
            self.id,
            self.region
        );
        Ok(())
    }
}

/// The real pixel with the largest single-channel deviation, first in reading order on ties.
#[derive(Debug, Serialize)]
pub struct ProbeReading {
    pub id: String,
    pub at: [u32; 2],
    pub expected: [u8; 4],
    pub observed: [u8; 4],
    pub tolerance: [u8; 4],
}

pub struct Frame<'a> {
    pub(crate) size: [u32; 2],
    pub(crate) pixels: &'a [[u8; 4]],
}

impl<'a> Frame<'a> {
    /// Borrows a complete image without trailing bytes or row padding.
    pub fn new(size: [u32; 2], rgba: &'a [u8]) -> Result<Self> {
        let (pixels, tail) = rgba.as_chunks::<4>();
        ensure!(
            !size.contains(&0)
                && tail.is_empty()
                && pixels.len() as u64 == u64::from(size[0]) * u64::from(size[1]),
            "invalid RGBA buffer for {size:?}"
        );
        Ok(Self { size, pixels })
    }

    /// Checks every pixel and reports the first out-of-tolerance sample in reading order.
    pub fn check_probes(&self, rules: &[ProbeRule]) -> Result<Vec<ProbeReading>> {
        ensure!(!rules.is_empty(), "no color probes");
        validate_images(&[], rules, self.size)?;
        let mut readings = Vec::with_capacity(rules.len());
        for rule in rules {
            let [x, y, w, h] = rule.region;
            let mut worst = None;
            for row in y..y + h {
                for column in x..x + w {
                    let pixel = self.pixels[row as usize * self.size[0] as usize + column as usize];
                    let delta: [u8; 4] = std::array::from_fn(|i| pixel[i].abs_diff(rule.rgba[i]));
                    ensure!(
                        delta.iter().zip(rule.tolerance).all(|(&d, t)| d <= t),
                        "probe {} at ({column}, {row}): expected {:?}, observed {pixel:?}, tolerance {:?}",
                        rule.id,
                        rule.rgba,
                        rule.tolerance
                    );
                    let distance = delta.into_iter().max().expect("RGBA channels");
                    if worst.is_none_or(|(previous, _, _)| distance > previous) {
                        worst = Some((distance, [column, row], pixel));
                    }
                }
            }
            let (_, at, observed) = worst.expect("validated nonempty region");
            readings.push(ProbeReading {
                id: rule.id.clone(),
                at,
                expected: rule.rgba,
                observed,
                tolerance: rule.tolerance,
            });
        }
        Ok(readings)
    }
}
