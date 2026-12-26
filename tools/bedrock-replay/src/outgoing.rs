//! Observe the client's Batch frames after Connect without decoding packet bodies.

use crate::{
    capture::{capture_bytes, versioned_capture},
    options::Options,
    runner::{create_private, unix_ms},
};
use anyhow::{Result, bail, ensure};
use bytes::Bytes;
use protocol::{
    capture::{CaptureHeader, CaptureRecord, CaptureWriter},
    packet_tap::{PacketDirection, carries_secrets},
    session_wire::{CoreMessage, decode_core_message},
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::BufWriter,
    path::Path,
};
use tokio::time::Instant;

#[derive(Default, Serialize)]
pub struct OutgoingSummary {
    pub packets: usize,
    pub packet_counts: BTreeMap<u32, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_packets: Option<usize>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub selected_ids: BTreeSet<u32>,
}

pub struct Outgoing {
    pub summary: OutgoingSummary,
    expected: Option<Vec<(u32, Bytes)>>,
    writer: Option<CaptureWriter<BufWriter<File>>>,
    started: Instant,
}

impl Outgoing {
    /// Validates expectations before publishing the replay endpoint.
    pub fn open(options: &Options) -> Result<Option<Self>> {
        if !options.outgoing_summary
            && options.record_outgoing.is_none()
            && options.expect_outgoing.is_none()
        {
            return Ok(None);
        }
        let ids = &options.outgoing_ids;
        let expected = options
            .expect_outgoing
            .as_deref()
            .map(|path| expectations(path, ids))
            .transpose()?;
        let started = Instant::now();
        let writer = if let Some(path) = &options.record_outgoing {
            Some(CaptureWriter::new(
                BufWriter::new(create_private(path)?),
                CaptureHeader {
                    protocol_version: protocol::PROTOCOL_VERSION,
                    started_unix_ms: unix_ms().try_into()?,
                },
            )?)
        } else {
            None
        };
        Ok(Some(Self {
            summary: OutgoingSummary {
                expected_packets: expected.as_ref().map(Vec::len),
                selected_ids: ids.clone(),
                ..OutgoingSummary::default()
            },
            expected,
            writer,
            started,
        }))
    }

    /// Records the actual packet before checking it, including the first differing body.
    pub fn observe(&mut self, frame: Bytes) -> Result<()> {
        let CoreMessage::Batch(packets) = decode_core_message(frame)? else {
            bail!("expected an outgoing Batch frame after Connect");
        };
        for wire in packets {
            let (id, body) = split_packet(&wire)?;
            let ids = &self.summary.selected_ids;
            if !ids.is_empty() && !ids.contains(&id) {
                continue;
            }
            ensure!(
                !carries_secrets(id),
                "refusing sensitive outgoing packet {id}"
            );
            let index = self.summary.packets;
            self.summary.packets += 1;
            *self.summary.packet_counts.entry(id).or_default() += 1;
            if let Some(writer) = &mut self.writer {
                ensure!(
                    writer.write(&CaptureRecord::Packet {
                        sequence: self.summary.packets as u64,
                        direction: PacketDirection::Serverbound,
                        packet_id: id,
                        elapsed_us: self.started.elapsed().as_micros().try_into()?,
                        body: body.clone(),
                    })?,
                    "outgoing capture reached its size limit"
                );
            }
            if let Some(expected) = &self.expected {
                let Some((expected_id, expected_body)) = expected.get(index) else {
                    bail!("outgoing packet {index}: unexpected ID {id} after end of expectations");
                };
                ensure!(
                    *expected_id == id,
                    "outgoing packet {index}: expected ID {expected_id}, got {id}"
                );
                if expected_body.as_ref() != body.as_ref() {
                    let offset = expected_body
                        .iter()
                        .zip(&body)
                        .position(|(a, b)| a != b)
                        .unwrap_or(expected_body.len().min(body.len()));
                    bail!(
                        "outgoing packet {index} (ID {id}): body differs at byte {offset} (expected {} bytes, got {})",
                        expected_body.len(),
                        body.len()
                    );
                }
            }
        }
        Ok(())
    }

    /// The end of the observation window must also be the end of the expected stream.
    pub fn finish(&mut self) -> Result<()> {
        if let Some(writer) = &mut self.writer {
            writer.flush()?;
        }
        let index = self.summary.packets;
        if let Some((id, _)) = self
            .expected
            .as_ref()
            .and_then(|packets| packets.get(index))
        {
            bail!("outgoing packet {index}: missing ID {id}");
        }
        Ok(())
    }
}

/// Keeps ordered serverbound bodies, independent of timestamps and session sequences.
fn expectations(path: &Path, ids: &BTreeSet<u32>) -> Result<Vec<(u32, Bytes)>> {
    let file = versioned_capture(capture_bytes(File::open(path)?)?)?;
    ensure!(!file.cut_short, "incomplete outgoing expectations");
    let mut packets = Vec::new();
    for record in file.records {
        match record {
            CaptureRecord::Packet {
                direction: PacketDirection::Serverbound,
                packet_id,
                body,
                ..
            } => {
                ensure!(packet_id <= 0x3ff, "invalid expected packet ID {packet_id}");
                if ids.is_empty() || ids.contains(&packet_id) {
                    packets.push((packet_id, body));
                }
            }
            CaptureRecord::Gap { .. } | CaptureRecord::Truncated { .. } => {
                bail!("incomplete outgoing expectations")
            }
            _ => {}
        }
    }
    ensure!(!packets.is_empty(), "no matching serverbound expectations");
    Ok(packets)
}

/// Removes the header varint, including both two-bit subclient fields.
pub fn split_packet(wire: &Bytes) -> Result<(u32, Bytes)> {
    let mut header = 0;
    for (index, &byte) in wire.iter().take(5).enumerate() {
        ensure!(
            index != 4 || byte <= 0x0f,
            "overflowing outgoing packet header"
        );
        header |= u32::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            ensure!(header <= 0x3fff, "invalid outgoing packet header");
            return Ok((header & 0x3ff, wire.slice(index + 1..)));
        }
    }
    bail!("incomplete outgoing packet header")
}
