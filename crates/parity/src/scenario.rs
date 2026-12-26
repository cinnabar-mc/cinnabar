//! A scenario describes the complete capture window and one image checkpoint.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, ensure};
use serde::Deserialize;

use crate::probes::ProbeRule;

pub const SCHEMA: u32 = 1;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScenarioManifest {
    pub schema: u32,
    pub id: String,
    pub protocol: u32,
    pub closes_gaps: Vec<String>,
    pub packs: Vec<String>,
    pub viewport: [u32; 2],
    pub steps: Vec<String>,
    pub packets: Vec<PacketRule>,
    pub rects: Vec<RectRule>,
    pub probes: Vec<ProbeRule>,
    pub mutant: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Clientbound,
    Serverbound,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PacketRule {
    pub direction: Direction,
    pub packet_id: u32,
    pub relative_tick: u64,
    /// Body ranges in wire order. Even a packet with no mappings must say so.
    pub map: Vec<SessionField>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionField {
    /// All occurrences bind the same byte string within a run.
    pub name: String,
    pub offset: usize,
    pub length: usize,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RectRule {
    pub key: String,
    pub color: [u8; 4],
    /// Unclipped destination when the overlay cannot expose all four edges.
    pub dest: Option<[f64; 4]>,
    /// Defaults to the viewport.
    pub clip: Option<[f64; 4]>,
    pub layer: i32,
    pub alpha: f32,
    #[serde(default)]
    pub tolerance_px: u32,
}

impl ScenarioManifest {
    /// Rejects ambiguous rules before reading any run.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == SCHEMA,
            "unsupported scenario schema {}",
            self.schema
        );
        ensure!(self.protocol > 0, "invalid protocol");
        ensure!(is_name(&self.id), "invalid scenario id");
        ensure!(is_name(&self.mutant), "invalid mutant");
        ensure!(!self.viewport.contains(&0), "empty viewport");
        ensure!(
            !self.steps.is_empty() && self.steps.iter().all(|s| !s.trim().is_empty()),
            "missing scenario step"
        );
        ensure!(
            self.packs.iter().all(|s| !s.trim().is_empty()),
            "empty pack"
        );
        ensure!(
            self.closes_gaps.iter().all(|id| !id.trim().is_empty()),
            "empty gap id"
        );
        ensure!(
            !self.packets.is_empty() || !self.rects.is_empty() || !self.probes.is_empty(),
            "no comparisons"
        );
        validate_packets(&self.packets)?;
        validate_images(&self.rects, &self.probes, self.viewport)
    }
}

/// Evidence names are identifiers, never filenames or embedded payloads.
pub(crate) fn is_name(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// The first packet anchors all offsets. A name always denotes one fixed-width value.
pub(crate) fn validate_packets<'a>(rules: impl IntoIterator<Item = &'a PacketRule>) -> Result<()> {
    let mut widths = BTreeMap::new();
    let mut previous = 0;
    for (index, rule) in rules.into_iter().enumerate() {
        ensure!(
            rule.relative_tick >= previous && (index != 0 || rule.relative_tick == 0),
            "packet {index}: invalid relative tick"
        );
        previous = rule.relative_tick;
        let mut end = 0;
        for field in &rule.map {
            ensure!(is_name(&field.name), "packet {index}: invalid mapping name");
            ensure!(
                field.length > 0 && field.offset >= end,
                "packet {index}: empty, overlapping or unordered mapping"
            );
            end = field
                .offset
                .checked_add(field.length)
                .ok_or_else(|| anyhow::anyhow!("packet {index}: mapping overflow"))?;
            ensure!(
                *widths.entry(&field.name).or_insert(field.length) == field.length,
                "packet {index}: width changed for {}",
                field.name
            );
        }
    }
    Ok(())
}

/// A probe must identify exactly one control or colour region.
pub(crate) fn validate_images(
    rects: &[RectRule],
    probes: &[ProbeRule],
    viewport: [u32; 2],
) -> Result<()> {
    let mut keys = BTreeSet::new();
    let mut colors = BTreeSet::new();
    for rule in rects {
        ensure!(
            !rule.key.trim().is_empty() && keys.insert(&rule.key),
            "invalid or duplicate control {}",
            rule.key
        );
        ensure!(
            rule.color[3] == 255 && colors.insert(rule.color),
            "{}: expected a unique opaque color",
            rule.key
        );
        ensure!(
            (0.0..=1.0).contains(&rule.alpha),
            "{}: invalid alpha",
            rule.key
        );
        for rect in [rule.dest, rule.clip].into_iter().flatten() {
            ensure!(
                rect.iter().all(|v| v.is_finite()) && rect[2] > 0.0 && rect[3] > 0.0,
                "{}: invalid rectangle",
                rule.key
            );
        }
    }
    let mut ids = BTreeSet::new();
    for rule in probes {
        ensure!(
            is_name(&rule.id) && ids.insert(&rule.id),
            "invalid or duplicate probe {}",
            rule.id
        );
        rule.check_bounds(viewport)?;
    }
    Ok(())
}
