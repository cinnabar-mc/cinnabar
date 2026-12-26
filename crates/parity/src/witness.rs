//! Public evidence stores checksums and numeric expectations. Raw fixtures stay local.

use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::{
    probes::ProbeRule,
    scenario::{PacketRule, RectRule, SCHEMA, is_name, validate_images, validate_packets},
};

#[derive(Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Offline,
    RetailVerified,
    KnownFailure,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedPacket {
    pub rule: PacketRule,
    pub body_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParityWitness {
    pub schema: u32,
    pub id: String,
    pub gap_ids: Vec<String>,
    pub protocol_version: u32,
    pub retail_build: String,
    pub status: Status,
    pub test: String,
    pub mutant: String,
    pub fixture_sha256: String,
    pub expected_packets: Vec<ExpectedPacket>,
    pub expected_rects: Vec<RectRule>,
    pub expected_probes: Vec<ProbeRule>,
    pub waivers: Vec<String>,
}

impl ParityWitness {
    /// Checks the evidence contract. Repository references are resolved by the architecture gate.
    pub fn validate(&self, protocol: u32, game_version: &str) -> Result<()> {
        ensure!(
            self.schema == SCHEMA,
            "unsupported witness schema {}",
            self.schema
        );
        ensure!(is_name(&self.id), "invalid witness id");
        ensure!(
            self.protocol_version == protocol && protocol != 0,
            "stale_version: protocol {}, target {protocol}",
            self.protocol_version
        );
        ensure!(
            !self.gap_ids.is_empty()
                && self.gap_ids.iter().collect::<BTreeSet<_>>().len() == self.gap_ids.len(),
            "expected distinct gap_ids"
        );
        ensure!(is_name(&self.mutant), "invalid mutant");
        ensure!(!self.test.trim().is_empty(), "missing test");
        ensure!(
            self.waivers.iter().all(|w| is_name(w)),
            "expected waiver identifiers"
        );
        let offline = self.retail_build == "offline" && self.status != Status::RetailVerified;
        let numbered = self.retail_build.contains('.')
            && self.retail_build.split('.').all(|part| {
                part.bytes().all(|b| b.is_ascii_digit()) && part.parse::<u32>().is_ok()
            });
        ensure!(offline || numbered, "invalid retail_build");
        if self.status == Status::RetailVerified {
            ensure!(
                self.retail_build == game_version
                    || self
                        .retail_build
                        .rsplit_once('.')
                        .is_some_and(|(version, _)| version == game_version),
                "stale_version: retail build {}, target {game_version}",
                self.retail_build
            );
        }
        ensure!(is_digest(&self.fixture_sha256), "invalid fixture_sha256");
        ensure!(
            !self.expected_packets.is_empty()
                || !self.expected_rects.is_empty()
                || !self.expected_probes.is_empty(),
            "witness has no expectations"
        );
        for packet in &self.expected_packets {
            ensure!(is_digest(&packet.body_sha256), "invalid body_sha256");
        }
        validate_packets(self.expected_packets.iter().map(|packet| &packet.rule))?;
        for rect in &self.expected_rects {
            ensure!(
                rect.key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/_-[]~".contains(&b)),
                "invalid control key or asset reference"
            );
            ensure!(
                rect.dest.is_some() && rect.clip.is_some(),
                "{}: missing expected dest or clip",
                rect.key
            );
        }
        validate_images(&self.expected_rects, &self.expected_probes, [u32::MAX; 2])
    }

    /// Checks the exact bytes of a locally supplied fixture.
    pub fn verify_fixture(&self, data: &[u8]) -> Result<()> {
        let observed = format!("{:x}", Sha256::digest(data));
        ensure!(
            self.fixture_sha256 == observed,
            "fixture_sha256: expected {}, observed {observed}",
            self.fixture_sha256
        );
        Ok(())
    }
}

/// Only canonical lowercase SHA-256 is accepted.
fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
