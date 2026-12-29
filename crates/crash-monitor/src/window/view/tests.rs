//! The crash window lays out every headline, collapsed and expanded, at any window size.

use std::path::PathBuf;

use super::*;
use crate::window::Headline;

fn font() -> Text {
    Text::from_bytes(include_bytes!(
        "../../../../../assets/fonts/CinnanglesSans.ttf"
    ))
    .unwrap()
}

fn summaries() -> [CrashSummary; 3] {
    let crashed = CrashSummary {
        headline: Headline::Crashed {
            activity: "joining a server".into(),
        },
        fault: "EXCEPTION_ACCESS_VIOLATION reading 0x18".into(),
        location: "cinnabar.exe+0x1a2b3c on thread world-2".into(),
        version: "0.1.20".into(),
        graphics: "Vulkan".into(),
        session: "32 min".into(),
        log_tail: (0..80)
            .map(|line| format!("12:00:{line:02}  INFO  line {line}"))
            .collect(),
        last_packets: vec!["+1.0s  in  LevelChunk  4 KiB".into()],
        folder: PathBuf::from("/scratch/crash-reports/one"),
    };
    let could_not_start = CrashSummary {
        headline: Headline::CouldNotStart,
        fault: format!(
            "required carrier is missing: {}\nrun `make assets` to rebuild it",
            "/scratch/install/assets/compiled/".repeat(8)
        ),
        last_packets: Vec::new(),
        ..crashed.clone()
    };
    let stopped = CrashSummary {
        headline: Headline::Stopped {
            activity: "playing on a server".into(),
        },
        fault: "Bevy app exited after a fatal runtime error: network session stopped unexpectedly"
            .into(),
        ..crashed.clone()
    };
    [crashed, could_not_start, stopped]
}

#[test]
fn every_headline_fits_collapsed_and_expanded_at_every_size() {
    let mut text = font();
    let mut discord = DiscordMark::new();
    let logo = bootstrap_ui::decode_logo();
    for summary in summaries() {
        let details = summary.detail_lines();
        for size in [[560, 420], [960, 640], [2048, 1280]] {
            for expanded in [false, true] {
                let mut canvas = Canvas::new(size[0], size[1]);
                let screen = CrashScreen {
                    expanded,
                    copied: None,
                };
                let style = Style {
                    rem: f32::from(ui::DesktopGuiScale::for_window(size).scale_for_offset(0))
                        * theme::GUI_PIXELS_PER_REM,
                    appearance: Appearance::Default,
                    hovered: None,
                    focused: None,
                    pressed: None,
                    logo: logo.as_ref(),
                    scroll: f32::MAX,
                    thumb_hovered: false,
                    thumb_dragged: false,
                };
                let frame = draw(
                    &mut canvas,
                    &mut text,
                    &summary,
                    &details,
                    &mut discord,
                    &screen,
                    &style,
                );
                assert_eq!(frame.hits.len(), super::super::ACTIONS.len());
                for (_, rect) in &frame.hits {
                    assert!(rect.w > 0.0 && rect.h > 0.0);
                    assert!(rect.x >= 0.0 && rect.x + rect.w <= size[0] as f32);
                    assert!(rect.y >= 0.0 && rect.y + rect.h <= size[1] as f32);
                }
                let log = frame.log.filter(|log| log.visible >= 1.0);
                assert_eq!(log.is_some(), expanded);
                if let Some(log) = log {
                    // The view opens at its end: the whole fault for a start failure.
                    assert_eq!(log.scroll, log.max_scroll);
                }
            }
        }
    }
}

#[test]
fn small_percentages_scale_every_target_and_its_layout() {
    use ui::{DesktopGuiScale, GuiScaleModifier, GuiScalePercent};
    let mut text = font();
    let mut discord = DiscordMark::new();
    let [summary, ..] = summaries();
    let details = summary.detail_lines();
    let size = [960, 640];
    for expanded in [false, true] {
        let mut frame = |percent| {
            let modifier = GuiScaleModifier::Percent(GuiScalePercent::new(percent).unwrap());
            let style = Style {
                rem: DesktopGuiScale::for_window(size).scale(modifier) * theme::GUI_PIXELS_PER_REM,
                appearance: Appearance::Default,
                hovered: None,
                focused: None,
                pressed: None,
                logo: None,
                scroll: 0.0,
                thumb_hovered: false,
                thumb_dragged: false,
            };
            draw(
                &mut Canvas::new(size[0], size[1]),
                &mut text,
                &summary,
                &details,
                &mut discord,
                &CrashScreen {
                    expanded,
                    copied: None,
                },
                &style,
            )
        };
        let one = frame(1);
        for percent in 1..=9 {
            let scaled = frame(percent);
            assert_eq!(scaled.log.is_some(), expanded);
            for ((action, small), (_, large)) in one.hits.iter().zip(&scaled.hits) {
                for (small, large) in [(small.w, large.w), (small.h, large.h)] {
                    let expected = small * f32::from(percent);
                    assert!(
                        small > 0.0 && (large - expected).abs() < expected * 0.05,
                        "{action:?} at {percent}%: {large} != {expected}"
                    );
                }
            }
        }
    }
}
