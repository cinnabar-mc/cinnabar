//! Compare original packet bodies. The first packet in each capture anchors tick zero.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail, ensure};
use bytes::Bytes;
use protocol::{
    capture::{CAPTURE_VERSION, CaptureRecord, read_capture},
    packet_tap::PacketDirection,
};
use simulation_clock::TICK_DURATION;

use crate::scenario::{Direction, PacketRule, ScenarioManifest};

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Exact,
    Mapped,
    Different,
    Inconclusive,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Report {
    pub verdict: Verdict,
    pub detail: String,
}

struct Packet {
    direction: Direction,
    id: u32,
    offset_us: u64,
    body: Bytes,
}

impl Packet {
    /// Round from the shared event, with half-tick ties going to the later tick.
    fn tick(&self) -> u64 {
        let tick_us = TICK_DURATION.as_micros();
        ((u128::from(self.offset_us) + tick_us / 2) / tick_us) as u64
    }
}

// Each name binds one value on each side, including unchanged observations.
type Bindings = BTreeMap<String, (Bytes, Bytes)>;

/// A retail disagreement outside the declared fields invalidates the baseline.
pub fn check_retail_stability(scenario: &ScenarioManifest, a: Bytes, b: Bytes) -> Report {
    evaluate(scenario, a, b, None)
}

/// Requires self-agreement before allowing any session substitution in the client.
pub fn diff_packets(scenario: &ScenarioManifest, a: Bytes, b: Bytes, client: Bytes) -> Report {
    evaluate(scenario, a, b, Some(client))
}

/// Capture and baseline failures cannot establish a client mismatch.
fn evaluate(scenario: &ScenarioManifest, a: Bytes, b: Bytes, client: Option<Bytes>) -> Report {
    compare_runs(scenario, a, b, client).unwrap_or_else(|error| Report {
        verdict: Verdict::Inconclusive,
        detail: format!("{error:#}"),
    })
}

/// A declared field must also differ between retail runs to justify a substitution.
fn compare_runs(
    scenario: &ScenarioManifest,
    a: Bytes,
    b: Bytes,
    client: Option<Bytes>,
) -> Result<Report> {
    scenario.validate()?;
    let rules = &scenario.packets;
    ensure!(!rules.is_empty(), "no packet rules");
    let reference = canonicalize(a, scenario.protocol).context("retail A")?;
    let second = canonicalize(b, scenario.protocol).context("retail B")?;
    let baseline = compare(rules, &reference, &second, None).context("unstable retail")?;
    drop(second);
    let bindings = if let Some(data) = client {
        let packets = canonicalize(data, scenario.protocol).context("Cinnabar")?;
        match compare(rules, &reference, &packets, Some(&baseline)) {
            Ok(bindings) => bindings,
            Err(error) => {
                return Ok(Report {
                    verdict: Verdict::Different,
                    detail: format!("{error:#}"),
                });
            }
        }
    } else {
        baseline
    };
    let changes = bindings
        .iter()
        .filter(|(_, (a, b))| a != b)
        .map(|(name, (a, b))| format!("{name}={:02x?}->{:02x?}", a.as_ref(), b.as_ref()))
        .collect::<Vec<_>>();
    Ok(if changes.is_empty() {
        Report {
            verdict: Verdict::Exact,
            detail: format!("{} packets", rules.len()),
        }
    } else {
        Report {
            verdict: Verdict::Mapped,
            detail: changes.join(", "),
        }
    })
}

/// Discards capture metadata and pick diagnostics, preserving order and all packet bytes.
fn canonicalize(data: Bytes, protocol: u32) -> Result<Vec<Packet>> {
    const { assert!(CAPTURE_VERSION == 3) };
    let capture = read_capture(data)?;
    ensure!(
        capture.version == CAPTURE_VERSION,
        "expected CNBRCAP2 v3, got v{}",
        capture.version
    );
    ensure!(
        u32::try_from(capture.header.protocol_version) == Ok(protocol),
        "protocol {}, expected {protocol}",
        capture.header.protocol_version
    );
    ensure!(!capture.cut_short, "partial capture record");
    let mut packets = Vec::new();
    let mut anchor = None;
    let mut previous = 0;
    for record in capture.records {
        match record {
            CaptureRecord::Gap { dropped, .. } => bail!("capture dropped {dropped} packets"),
            CaptureRecord::Truncated { .. } => bail!("capture reached its size limit"),
            CaptureRecord::Pick { .. } => continue,
            CaptureRecord::Packet {
                direction,
                packet_id,
                elapsed_us,
                body,
                ..
            } => {
                ensure!(
                    elapsed_us >= previous,
                    "packet {}: capture time moved backwards",
                    packets.len()
                );
                previous = elapsed_us;
                packets.push(Packet {
                    direction: match direction {
                        PacketDirection::Clientbound => Direction::Clientbound,
                        PacketDirection::Serverbound => Direction::Serverbound,
                    },
                    id: packet_id,
                    offset_us: elapsed_us - *anchor.get_or_insert(elapsed_us),
                    body,
                });
            }
        }
    }
    Ok(packets)
}

/// Compares headers, relative ticks and bodies in a single pass for first-difference ordering.
fn compare(
    rules: &[PacketRule],
    reference: &[Packet],
    observed: &[Packet],
    baseline: Option<&Bindings>,
) -> Result<Bindings> {
    let mut bindings = Bindings::new();
    for (index, rule) in rules.iter().enumerate() {
        let description = || {
            format!(
                "packet {index} id {} tick +{} {:?}",
                rule.packet_id, rule.relative_tick, rule.direction
            )
        };
        let a = reference
            .get(index)
            .with_context(|| format!("{}: missing in retail A", description()))?;
        let b = observed.get(index).with_context(|| {
            format!(
                "{}: missing in observed (retail A +{} us)",
                description(),
                a.offset_us
            )
        })?;
        let detail = || {
            format!(
                "{} (retail A +{} us, observed +{} us)",
                description(),
                a.offset_us,
                b.offset_us
            )
        };
        for (side, packet) in [("retail A", a), ("observed", b)] {
            ensure!(
                packet.direction == rule.direction
                    && packet.id == rule.packet_id
                    && packet.tick() == rule.relative_tick,
                "{}: {side} id {} tick +{} {:?}",
                detail(),
                packet.id,
                packet.tick(),
                packet.direction
            );
        }
        compare_body(rule, &a.body, &b.body, baseline, &mut bindings).with_context(detail)?;
    }
    for (side, stream) in [("retail A", reference), ("observed", observed)] {
        if let Some(packet) = stream.get(rules.len()) {
            bail!(
                "extra packet {} id {} tick +{} {:?} in {side} (+{} us)",
                rules.len(),
                packet.id,
                packet.tick(),
                packet.direction,
                packet.offset_us
            );
        }
    }
    Ok(bindings)
}

/// A mapping may replace a whole field, never hide a changed length or inconsistent reuse.
fn compare_body(
    rule: &PacketRule,
    a: &Bytes,
    b: &Bytes,
    baseline: Option<&Bindings>,
    bindings: &mut Bindings,
) -> Result<()> {
    let mut cursor = 0;
    for field in &rule.map {
        let start = field.offset;
        let end = start + field.length;
        ensure!(
            end <= a.len(),
            "mapping {} exceeds retail body at byte {start}",
            field.name
        );
        compare_bytes(a, b, cursor, start)?;
        if let Some(retail) = baseline {
            let (first, second) = &retail[&field.name];
            if first == second {
                compare_bytes(a, b, start, end)?;
            }
        }
        ensure!(end <= b.len(), "{}", difference(a, b, b.len()));
        let left = a.slice(start..end);
        let right = b.slice(start..end);
        if let Some((prior_a, prior_b)) = bindings.get(&field.name) {
            if prior_a != &left || prior_b != &right {
                let offset = (0..field.length)
                    .find(|&i| prior_a[i] != left[i] || prior_b[i] != right[i])
                    .expect("different field");
                bail!(
                    "inconsistent mapping {} (previously {:02x?}->{:02x?}): {}",
                    field.name,
                    prior_a.as_ref(),
                    prior_b.as_ref(),
                    difference(a, b, start + offset)
                );
            }
        } else {
            bindings.insert(field.name.clone(), (left, right));
        }
        cursor = end;
    }
    compare_bytes(a, b, cursor, a.len().max(b.len()))
}

/// Reports the first unequal byte or the first missing byte at end of body.
fn compare_bytes(a: &[u8], b: &[u8], start: usize, end: usize) -> Result<()> {
    if let Some(offset) = (start..end).find(|&i| a.get(i) != b.get(i)) {
        bail!("{}", difference(a, b, offset));
    }
    Ok(())
}

/// Context includes up to four bytes on each side of the difference.
fn difference(a: &[u8], b: &[u8], offset: usize) -> String {
    let start = offset.saturating_sub(4);
    let end = offset + 5;
    format!(
        "byte {offset}: expected {:02x?}, observed {:02x?} (from {start})",
        &a[start..end.min(a.len())],
        &b[start..end.min(b.len())]
    )
}
