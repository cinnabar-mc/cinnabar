//! The OreUI bed screen: shown while asleep, Leave bed (and Open chat with
//! other players present) taking input once the screen settles.

use super::*;
use oreui::BedHit;

fn asleep(presentation: &mut UiPresentationRuntime, runtime: &mut UiRuntime) {
    runtime.set_local_sleeping(true);
    presentation.hud_frame_mut().sleep.observe(true, 1_000);
}

fn build(
    player_runtime: &player_state::PlayerState,
    presentation: &mut UiPresentationRuntime,
    runtime: &UiRuntime,
    now: u64,
) -> render_model::UiRenderInput {
    presentation
        .build(
            player_runtime,
            runtime,
            now,
            [1280, 720],
            DpiScale::new(1.0).unwrap(),
        )
        .unwrap()
}

#[test]
fn leave_bed_takes_input_once_the_screen_settles() {
    let player_runtime = player_state::PlayerState::new(1);

    let mut presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    let mut runtime = UiRuntime::new(1);
    build(&player_runtime, &mut presentation, &runtime, 0);
    assert!(presentation.bed_hits().is_empty(), "awake: no bed screen");
    asleep(&mut presentation, &mut runtime);
    build(&player_runtime, &mut presentation, &runtime, 1_000 + 1_000);
    assert!(presentation.bed_hits().is_empty(), "not yet interactive");
    build(&player_runtime, &mut presentation, &runtime, 1_000 + 2_000);
    let hits: Vec<BedHit> = presentation
        .bed_hits()
        .iter()
        .map(|(hit, _)| *hit)
        .collect();
    assert_eq!(hits, [BedHit::LeaveBed], "alone: no chat button");
    let (_, bounds) = presentation.bed_hits()[0];
    let centre = UiPoint::new(
        (bounds.min().x() + bounds.max().x()) * 0.5,
        (bounds.min().y() + bounds.max().y()) * 0.5,
    )
    .unwrap();
    assert_eq!(presentation.hit_test_bed(centre), Some(BedHit::LeaveBed));
    // The block sits 17.2% above the bottom edge.
    assert!((bounds.max().y() - 720.0 * (1.0 - 0.172)).abs() < 1.0);
}

#[test]
fn other_players_add_the_open_chat_button() {
    let player_runtime = player_state::PlayerState::new(1);

    let mut presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    let mut runtime = UiRuntime::new(1);
    runtime.refresh_raw_text_identities(|_| None, vec![Arc::from("Me"), Arc::from("Alex")]);
    asleep(&mut presentation, &mut runtime);
    build(&player_runtime, &mut presentation, &runtime, 1_000 + 2_000);
    let hits: Vec<BedHit> = presentation
        .bed_hits()
        .iter()
        .map(|(hit, _)| *hit)
        .collect();
    assert_eq!(hits, [BedHit::LeaveBed, BedHit::OpenChat]);
}

#[test]
fn dark_bands_reach_the_window_edges_while_leave_bed_stays_in_the_safe_area() {
    /// The bands' colour along the edge they sweep in from.
    const EDGE: [u8; 4] = [0, 0, 0, 204];
    let player_runtime = player_state::PlayerState::new(1);
    let mut presentation = UiPresentationRuntime::with_hud(fixture_font(), fixture_hud()).unwrap();
    presentation.set_safe_area(ui::SafeArea::new(48.0, 24.0, 32.0, 16.0).unwrap());
    let mut runtime = UiRuntime::new(1);
    asleep(&mut presentation, &mut runtime);
    let input = build(&player_runtime, &mut presentation, &runtime, 1_000 + 3_000);
    let edges = input
        .vertices
        .iter()
        .filter(|vertex| vertex.color == EDGE)
        .map(|vertex| vertex.position)
        .collect::<Vec<_>>();
    for corner in [[0.0, 0.0], [1280.0, 0.0], [0.0, 720.0], [1280.0, 720.0]] {
        assert!(edges.contains(&corner), "no band at {corner:?}");
    }
    let corner = |index: &u32| {
        let vertex = &input.vertices[*index as usize];
        vertex.color == EDGE && vertex.position == [0.0, 0.0]
    };
    let bands = input
        .batches
        .iter()
        .find(|batch| {
            let first = batch.first_index as usize;
            let end = first + batch.index_count as usize;
            input.indices[first..end].iter().any(corner)
        })
        .expect("painted bands");
    assert_eq!(bands.scissor, render_model::UiScissor::new(0, 0, 1280, 720));
    let (_, leave) = presentation.bed_hits()[0];
    assert!(leave.min().x() >= 48.0 && leave.max().x() <= 1280.0 - 32.0);
    // The block sits 17.2% above the safe area's bottom edge.
    assert!((leave.max().y() - (24.0 + 680.0 * (1.0 - 0.172))).abs() < 1.0);
}
