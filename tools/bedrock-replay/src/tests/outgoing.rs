use super::arguments;
use crate::{options::Options, outgoing::Outgoing};
use bytes::Bytes;
use protocol::{
    capture::{CaptureHeader, CaptureRecord, CaptureWriter},
    packet_tap::PacketDirection,
    session_wire::{encode_batch, packet_from_body},
};
use std::path::Path;

/// Two responses interleaved with unrelated traffic in the original session.
pub(super) fn canonical(path: &Path) {
    let mut writer = CaptureWriter::new(
        Vec::new(),
        CaptureHeader {
            protocol_version: protocol::PROTOCOL_VERSION,
            started_unix_ms: 0,
        },
    )
    .unwrap();
    for (sequence, direction, packet_id, body) in [
        (1, PacketDirection::Clientbound, 321, &[0xff][..]),
        (2, PacketDirection::Serverbound, 321, &[0x80, 0, 0xff]),
        (3, PacketDirection::Serverbound, 144, &[42]),
        (4, PacketDirection::Serverbound, 45, &[]),
    ] {
        writer
            .write(&CaptureRecord::Packet {
                direction,
                sequence,
                packet_id,
                elapsed_us: sequence * 10,
                body: Bytes::copy_from_slice(body),
            })
            .unwrap();
    }
    std::fs::write(path, writer.into_inner()).unwrap();
}

/// A response filter applies to the reference and actual stream alike.
pub(super) fn select(opts: &mut Options, path: &Path) {
    opts.expect_outgoing = Some(path.to_owned());
    opts.outgoing_ids.extend([321, 45]);
}

#[test]
fn matches_raw_bodies_across_batches_and_reports_the_first_difference() {
    let dir = tempfile::tempdir().unwrap();
    let reference = dir.path().join("canonical.cnbrcap");
    canonical(&reference);
    let mut opts = Options::parse(arguments()).unwrap().unwrap();
    assert!(Outgoing::open(&opts).unwrap().is_none());
    select(&mut opts, &reference);
    let open = || Outgoing::open(&opts).unwrap().unwrap();
    // A nonzero subclient header carries the same ID and opaque body.
    let first = Bytes::from_static(&[0xc1, 0x2a, 0x80, 0, 0xff]);
    let last = packet_from_body(45, &[]).unwrap();
    let other = packet_from_body(144, &[1, 2]).unwrap();
    let mut actual = open();
    actual
        .observe(encode_batch([first.clone(), other]).unwrap())
        .unwrap();
    actual.observe(encode_batch([&last]).unwrap()).unwrap();
    actual.finish().unwrap();
    assert_eq!(actual.summary.packets, 2);
    assert_eq!(actual.summary.expected_packets, Some(2));
    assert_eq!(actual.summary.packet_counts.get(&321), Some(&1));
    let extra = actual.observe(encode_batch([&last]).unwrap()).unwrap_err();
    assert!(extra.to_string().contains("unexpected ID 45"));

    let mut missing = open();
    missing.observe(encode_batch([first]).unwrap()).unwrap();
    assert!(
        missing
            .finish()
            .unwrap_err()
            .to_string()
            .contains("missing ID 45")
    );
    for (wire, reason) in [
        (last, "expected ID 321, got 45"),
        (packet_from_body(321, &[0x80, 1, 0xff]).unwrap(), "byte 1"),
        (packet_from_body(321, &[0x80, 0]).unwrap(), "byte 2"),
        (
            packet_from_body(321, &[0x80, 0, 0xff, 0]).unwrap(),
            "byte 3",
        ),
    ] {
        let error = open().observe(encode_batch([wire]).unwrap()).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
    }
}

#[test]
fn summary_rejects_invalid_framing_and_sensitive_packets() {
    let mut opts = Options::parse(arguments().into_iter().chain(["--outgoing-summary".into()]))
        .unwrap()
        .unwrap();
    let mut outgoing = Outgoing::open(&opts).unwrap().unwrap();
    for wire in [
        &[0x80][..],
        &[0xff, 0xff, 0xff, 0xff, 0x10],
        &[0x80, 0x80, 1],
        &[1, 2],
    ] {
        assert!(outgoing.observe(encode_batch([wire]).unwrap()).is_err());
    }
    assert!(outgoing.observe(Bytes::new()).is_err());
    assert_eq!(outgoing.summary.packets, 0);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("torn.cnbrcap");
    canonical(&path);
    let mut bytes = std::fs::read(&path).unwrap();
    bytes.pop();
    std::fs::write(&path, bytes).unwrap();
    opts.expect_outgoing = Some(path);
    assert!(Outgoing::open(&opts).is_err());
}

#[test]
fn outgoing_flags_require_a_valid_selection() {
    for args in [
        vec!["-outgoing-id=45"],
        vec!["-outgoing-summary", "-outgoing-id=1024"],
        vec!["-expect-outgoing"],
    ] {
        assert!(
            Options::parse(
                arguments()
                    .into_iter()
                    .chain(args.into_iter().map(str::to_owned))
            )
            .is_err()
        );
    }
    let options = Options::parse(
        arguments().into_iter().chain(
            [
                "--record-outgoing=actual.cnbrcap",
                "-expect-outgoing",
                "canonical.cnbrcap",
                "-outgoing-id",
                "321",
                "-outgoing-id=45",
            ]
            .map(str::to_owned),
        ),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        options.outgoing_ids,
        std::collections::BTreeSet::from([45, 321])
    );
    assert_eq!(
        options.record_outgoing.as_deref(),
        Some(Path::new("actual.cnbrcap"))
    );
    assert_eq!(
        options.expect_outgoing.as_deref(),
        Some(Path::new("canonical.cnbrcap"))
    );
}
