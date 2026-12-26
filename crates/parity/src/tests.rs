use bytes::Bytes;
use json_ui::{Draw, DrawNode, RectOut};
use protocol::{
    GAME_VERSION, PROTOCOL_VERSION,
    capture::{CaptureHeader, CaptureRecord, CaptureWriter, PickState},
    packet_tap::PacketDirection,
};
use simulation_clock::TICK_DURATION;

use crate::{
    packets::{Report, Verdict, check_retail_stability, diff_packets},
    probes::Frame,
    scenario::ScenarioManifest,
    witness::{ParityWitness, Status},
};

const SCENARIO: &str = include_str!("../fixtures/synthetic.toml");

/// The example is also the contract for the operator-facing TOML.
fn scenario() -> ScenarioManifest {
    let manifest: ScenarioManifest = toml::from_str(SCENARIO).unwrap();
    manifest.validate().unwrap();
    assert_eq!(manifest.protocol, PROTOCOL_VERSION as u32);
    manifest
}

/// Only the response's low float byte and the named session field can vary here.
fn records(session: u8, low: u8, start: u64) -> Vec<CaptureRecord> {
    vec![
        CaptureRecord::Packet {
            sequence: start + 1,
            direction: PacketDirection::Clientbound,
            packet_id: 11,
            elapsed_us: start,
            body: Bytes::from(vec![0xaa, session]),
        },
        CaptureRecord::Packet {
            sequence: start + 2,
            direction: PacketDirection::Serverbound,
            packet_id: 42,
            elapsed_us: start + TICK_DURATION.as_micros() as u64,
            body: Bytes::from(vec![session, low, 0, 0x80, 0x3f]),
        },
    ]
}

/// Encode with the capture writer so metadata and body boundaries follow the production contract.
fn encode(records: &[CaptureRecord]) -> Bytes {
    let mut writer = CaptureWriter::new(
        Vec::new(),
        CaptureHeader {
            protocol_version: PROTOCOL_VERSION,
            started_unix_ms: 100,
        },
    )
    .unwrap();
    for record in records {
        assert!(writer.write(record).unwrap());
    }
    writer.into_inner().into()
}

/// Retail sessions differ in both sequence origin and elapsed time.
fn runs() -> (Bytes, Bytes) {
    (encode(&records(1, 0, 0)), encode(&records(2, 0, 123_456)))
}

#[test]
fn exact_and_mapped_runs_are_distinct_and_pick_metadata_is_not_a_packet() {
    let (a, b) = runs();
    let mut same = records(1, 0, 777);
    same.push(CaptureRecord::Pick {
        elapsed_us: 777 + TICK_DURATION.as_micros() as u64,
        packet_sequence: 779,
        state: PickState::default(),
    });
    assert_eq!(
        check_retail_stability(&scenario(), a.clone(), encode(&same)).verdict,
        Verdict::Exact
    );
    assert_eq!(
        check_retail_stability(&scenario(), a.clone(), b.clone()),
        Report {
            verdict: Verdict::Mapped,
            detail: "session=[01]->[02]".into(),
        }
    );
    assert_eq!(
        diff_packets(&scenario(), a, b, encode(&records(3, 0, 900))),
        Report {
            verdict: Verdict::Mapped,
            detail: "session=[01]->[03]".into(),
        }
    );
}

#[test]
fn one_float_bit_fails_at_its_original_body_offset() {
    let (a, b) = runs();
    let mutant = encode(&records(3, 1, 0));
    assert_eq!(diff_packets(&scenario(), a, b, mutant), Report {
        verdict: Verdict::Different,
        detail: "packet 1 id 42 tick +1 Serverbound (retail A +50000 us, observed +50000 us): byte 1: expected [01, 00, 00, 80, 3f], observed [03, 01, 00, 80, 3f] (from 0)".into(),
    });
}

#[test]
fn unstable_retail_blocks_client_comparison() {
    let (a, _) = runs();
    let b = encode(&records(2, 1, 100));
    let result = check_retail_stability(&scenario(), a.clone(), b.clone());
    assert_eq!(result.verdict, Verdict::Inconclusive);
    assert_eq!(
        result.detail,
        "unstable retail: packet 1 id 42 tick +1 Serverbound (retail A +50000 us, observed +50000 us): byte 1: expected [01, 00, 00, 80, 3f], observed [02, 01, 00, 80, 3f] (from 0)"
    );
    assert_eq!(diff_packets(&scenario(), a.clone(), b, a), result);
}

#[test]
fn unmapped_and_unproven_session_ids_both_fail() {
    let (a, b) = runs();
    let mut manifest = scenario();
    let expected = "packet 0 id 11 tick +0 Clientbound (retail A +0 us, observed +0 us): byte 1: expected [aa, 01], observed [aa, 02] (from 0)";
    for rule in &mut manifest.packets {
        rule.map.clear();
    }
    for rules in [manifest, scenario()] {
        let result = diff_packets(&rules, a.clone(), a.clone(), b.clone());
        assert_eq!(result.verdict, Verdict::Different);
        assert_eq!(result.detail, expected);
    }
}

#[test]
fn a_mapped_value_must_repeat_consistently() {
    let (a, b) = runs();
    let mut mutant = records(3, 0, 0);
    mutant[1] = records(4, 0, 0).remove(1);
    let result = diff_packets(&scenario(), a, b, encode(&mutant));
    assert_eq!(result.verdict, Verdict::Different);
    assert_eq!(
        result.detail,
        "packet 1 id 42 tick +1 Serverbound (retail A +50000 us, observed +50000 us): inconsistent mapping session (previously [01]->[03]): byte 0: expected [01, 00, 00, 80, 3f], observed [04, 00, 00, 80, 3f] (from 0)"
    );
}

#[test]
fn nearest_tick_tolerates_boundary_jitter_and_rounds_half_ticks_up() {
    let tick = TICK_DURATION.as_micros() as u64;
    let capture = |offset| {
        let mut run = records(1, 0, 0);
        if let CaptureRecord::Packet { elapsed_us, .. } = &mut run[1] {
            *elapsed_us = offset;
        }
        encode(&run)
    };
    let s = scenario();
    let a = capture(tick - 1);
    let b = capture(tick + 1);
    assert_eq!(
        check_retail_stability(&s, a.clone(), b.clone()).verdict,
        Verdict::Exact
    );
    let compare = |offset| diff_packets(&s, a.clone(), b.clone(), capture(offset));
    for offset in [tick / 2, tick + tick / 2 - 1] {
        assert_eq!(compare(offset).verdict, Verdict::Exact);
    }
    let late = compare(tick + tick / 2);
    assert_eq!(late.verdict, Verdict::Different);
    assert_eq!(
        late.detail,
        "packet 1 id 42 tick +1 Serverbound (retail A +49999 us, observed +75000 us): observed id 42 tick +2 Serverbound"
    );
    assert_eq!(compare(u64::MAX).verdict, Verdict::Different);
}

#[test]
fn order_direction_ticks_and_count_are_strict() {
    let (a, b) = runs();
    let compare = |records: &[CaptureRecord]| {
        let report = diff_packets(&scenario(), a.clone(), b.clone(), encode(records));
        assert_eq!(report.verdict, Verdict::Different);
        report.detail
    };
    let mut client = records(1, 0, 0);
    assert_eq!(
        compare(&client[..1]),
        "packet 1 id 42 tick +1 Serverbound: missing in observed (retail A +50000 us)"
    );
    client.push(client[1].clone());
    assert_eq!(
        compare(&client),
        "extra packet 2 id 42 tick +1 Serverbound in observed (+50000 us)"
    );
    client.pop();
    if let CaptureRecord::Packet { elapsed_us, .. } = &mut client[1] {
        *elapsed_us -= TICK_DURATION.as_micros() as u64 / 2 + 1;
    }
    assert_eq!(
        compare(&client),
        "packet 1 id 42 tick +1 Serverbound (retail A +50000 us, observed +24999 us): observed id 42 tick +0 Serverbound"
    );
    if let CaptureRecord::Packet { direction, .. } = &mut client[0] {
        *direction = PacketDirection::Serverbound;
    }
    assert_eq!(
        compare(&client),
        "packet 0 id 11 tick +0 Clientbound (retail A +0 us, observed +0 us): observed id 11 tick +0 Serverbound"
    );
    if let CaptureRecord::Packet { packet_id, .. } = &mut client[0] {
        *packet_id = 42;
    }
    assert_eq!(
        compare(&client),
        "packet 0 id 11 tick +0 Clientbound (retail A +0 us, observed +0 us): observed id 42 tick +0 Serverbound"
    );
}

#[test]
fn missing_body_tail_reports_the_first_absent_byte() {
    let (a, b) = runs();
    let mut client = records(1, 0, 0);
    if let CaptureRecord::Packet { body, .. } = &mut client[1] {
        body.truncate(4);
    }
    assert_eq!(
        diff_packets(&scenario(), a, b, encode(&client)).detail,
        "packet 1 id 42 tick +1 Serverbound (retail A +50000 us, observed +50000 us): byte 4: expected [01, 00, 00, 80, 3f], observed [01, 00, 00, 80] (from 0)"
    );
}

#[test]
fn incomplete_or_wrong_version_captures_are_inconclusive() {
    let (a, b) = runs();
    let mut gaps = records(1, 0, 0);
    gaps.push(CaptureRecord::Gap {
        elapsed_us: 100_000,
        dropped: 2,
    });
    let mut limited = records(1, 0, 0);
    limited.push(CaptureRecord::Truncated {
        elapsed_us: 100_000,
    });
    let mut legacy = a.to_vec();
    legacy[8..10].copy_from_slice(&2u16.to_le_bytes());
    let mut stale = a.to_vec();
    stale[10..14].copy_from_slice(&(PROTOCOL_VERSION - 1).to_le_bytes());
    for input in [
        encode(&gaps),
        encode(&limited),
        a.slice(..a.len() - 1),
        legacy.into(),
        stale.into(),
        Bytes::new(),
    ] {
        assert_eq!(
            diff_packets(&scenario(), a.clone(), b.clone(), input).verdict,
            Verdict::Inconclusive
        );
    }
}

#[test]
fn a_scenario_cannot_hide_a_tolerance_or_omit_mapping_policy() {
    for invalid in [
        SCENARIO.replace("map =", "float_tolerance = 1e-6\nmap ="),
        SCENARIO.replace(
            r#"map = [{ name = "session", offset = 1, length = 1 }]"#,
            "",
        ),
        SCENARIO.replace(r#"mutant = "change_one_byte""#, ""),
    ] {
        assert!(toml::from_str::<ScenarioManifest>(&invalid).is_err());
    }
    for invalid in [
        SCENARIO.replace("schema = 1", "schema = 2"),
        SCENARIO.replace("length = 1", "length = 0"),
        SCENARIO.replace("change_one_byte", " "),
        SCENARIO.replace("relative_tick = 0", "relative_tick = 1"),
        SCENARIO.replace("1, 1, 2, 2", "1, 1, 5, 5"),
    ] {
        assert!(
            toml::from_str::<ScenarioManifest>(&invalid)
                .unwrap()
                .validate()
                .is_err()
        );
    }
    let mut invalid = scenario();
    invalid.packets[0].map[0].offset = usize::MAX;
    assert!(invalid.validate().is_err());
}

/// An opaque two-by-two panel offset by one pixel on each axis.
fn panel() -> (Vec<u8>, DrawNode) {
    let mut pixels = vec![[0; 4]; 15];
    for index in [6, 7, 11, 12] {
        pixels[index] = [7, 8, 9, 255];
    }
    let node = DrawNode {
        name: "panel".into(),
        key: "/panel".into(),
        dest: RectOut {
            x: 1.,
            y: 1.,
            w: 2.,
            h: 2.,
        },
        clip: RectOut {
            x: 0.,
            y: 0.,
            w: 5.,
            h: 3.,
        },
        layer: 2,
        alpha: 1.0,
        paint_region: None,
        anim: None,
        draw: Draw::Solid {
            color: [7, 8, 9, 255],
        },
        gates: vec![],
    };
    (pixels.into_flattened(), node)
}

#[test]
fn one_pixel_shift_fails_unless_explicitly_tolerated() {
    let (rgba, mut node) = panel();
    let mut s = scenario();
    let frame = Frame::new(s.viewport, &rgba).unwrap();
    let bounds = frame
        .compare_rects(&s.rects, std::slice::from_ref(&node))
        .unwrap();
    assert_eq!(bounds["/panel"], [1, 1, 2, 2]);
    node.dest.x += 1.0;
    let error = frame
        .compare_rects(&s.rects, std::slice::from_ref(&node))
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "/panel dest: expected [1.0, 1.0, 2.0, 2.0], observed [2.0, 1.0, 2.0, 2.0], tolerance 0px"
    );
    s.rects[0].tolerance_px = 1;
    frame.compare_rects(&s.rects, &[node]).unwrap();
}

#[test]
fn missing_overlay_and_missing_control_are_distinct() {
    let (rgba, _) = panel();
    let s = scenario();
    let frame = Frame::new(s.viewport, &rgba).unwrap();
    assert_eq!(
        frame.compare_rects(&s.rects, &[]).unwrap_err().to_string(),
        "missing control /panel"
    );
    let empty = Frame::new(s.viewport, &[0; 60]).unwrap();
    assert_eq!(
        empty.decode_rects(&s.rects).unwrap_err().to_string(),
        "missing overlay /panel color [7, 8, 9, 255]"
    );
}

#[test]
fn clipping_does_not_hide_wrong_draw_metadata() {
    let (rgba, mut node) = panel();
    let mut s = scenario();
    let frame = Frame::new(s.viewport, &rgba).unwrap();
    s.rects[0].dest = Some([0., 1., 3., 2.]);
    s.rects[0].clip = Some([1., 0., 4., 3.]);
    node.dest.x = 0.;
    node.dest.w = 3.;
    node.clip.x = 1.;
    node.clip.w = 4.;
    frame
        .compare_rects(&s.rects, std::slice::from_ref(&node))
        .unwrap();
    let check = |node: DrawNode| {
        frame
            .compare_rects(&s.rects, &[node])
            .unwrap_err()
            .to_string()
    };
    let mut wrong = node.clone();
    wrong.clip.h = 4.;
    assert!(check(wrong).starts_with("/panel clip:"));
    assert_eq!(
        check(DrawNode {
            layer: 3,
            ..node.clone()
        }),
        "/panel layer: expected 2, observed 3"
    );
    assert_eq!(
        check(DrawNode { alpha: 0.5, ..node }),
        "/panel alpha: expected 1, observed 0.5"
    );
}

#[test]
fn each_pixel_and_alpha_respect_their_own_channel_tolerance() {
    let (mut rgba, _) = panel();
    let s = scenario();
    let check = |data: &[u8]| {
        Frame::new(s.viewport, data)
            .unwrap()
            .check_probes(&s.probes)
    };
    rgba[48..52].copy_from_slice(&[8, 6, 9, 255]);
    let readings = check(&rgba).unwrap();
    assert_eq!(readings[0].at, [2, 2]);
    assert_eq!(readings[0].expected, [7, 8, 9, 255]);
    assert_eq!(readings[0].observed, [8, 6, 9, 255]);
    rgba[51] -= 1;
    assert_eq!(
        check(&rgba).unwrap_err().to_string(),
        "probe panel at (2, 2): expected [7, 8, 9, 255], observed [8, 6, 9, 254], tolerance [1, 2, 0, 0]"
    );
    assert!(Frame::new(s.viewport, &rgba[1..]).is_err());
}

#[test]
fn fog_reset_offline_detects_wrong_color() {
    let witness: ParityWitness = toml::from_str(include_str!(
        "../../../docs/evidence/witnesses/example_fog_reset_offline.toml"
    ))
    .unwrap();
    witness
        .validate(PROTOCOL_VERSION as u32, GAME_VERSION)
        .unwrap();
    assert_eq!(witness.status, Status::Offline);
    assert_eq!(witness.mutant, "wrong_fog_color");
    let mut pixels = [32, 64, 96, 255, 32, 64, 96, 255];
    witness.verify_fixture(&pixels).unwrap();
    Frame::new([2, 1], &pixels)
        .unwrap()
        .check_probes(&witness.expected_probes)
        .unwrap();
    pixels[6] += 1;
    assert!(witness.verify_fixture(&pixels).is_err());
    let error = Frame::new([2, 1], &pixels)
        .unwrap()
        .check_probes(&witness.expected_probes)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "probe fog_panel at (1, 0): expected [32, 64, 96, 255], observed [32, 64, 97, 255], tolerance [0, 0, 0, 0]"
    );
}

#[test]
fn several_overlays_are_independent_and_must_have_distinct_opaque_colors() {
    let (mut rgba, _) = panel();
    let mut rules = scenario().rects;
    let mut other = scenario().rects.remove(0);
    other.key = "/edge".into();
    other.color = [12, 13, 14, 255];
    rgba[16..20].copy_from_slice(&other.color);
    rules.push(other);
    let frame = Frame::new([5, 3], &rgba).unwrap();
    let bounds = frame.decode_rects(&rules).unwrap();
    assert_eq!(bounds["/edge"], [4, 0, 1, 1]);
    assert_eq!(bounds["/panel"], [1, 1, 2, 2]);
    rules[1].color = rules[0].color;
    assert!(frame.decode_rects(&rules).is_err());
    rules[1].color[3] = 254;
    assert!(frame.decode_rects(&rules).is_err());
}

#[test]
fn overlapping_or_out_of_range_mappings_cannot_certify_a_capture() {
    let extra = scenario().packets.remove(0).map.remove(0);
    let mut s = scenario();
    s.packets[0].map.push(extra);
    assert!(s.validate().is_err());
    s.packets[0].map[1].offset = 2;
    let (a, b) = runs();
    let report = check_retail_stability(&s, a, b);
    assert_eq!(report.verdict, Verdict::Inconclusive);
    assert_eq!(
        report.detail,
        "unstable retail: packet 0 id 11 tick +0 Clientbound (retail A +0 us, observed +0 us): mapping session exceeds retail body at byte 2"
    );
}
