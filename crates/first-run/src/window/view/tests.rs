//! Bootstrap rendering uses only the shipped font and original logo.

use super::*;

/// Loads the open font directly, before any installed carriers exist.
fn font() -> Text {
    Text::from_bytes(include_bytes!(
        "../../../../../assets/fonts/CinnanglesSans.ttf"
    ))
    .unwrap()
}

/// Representative setup states, named for their captures: long titles, consent, progress and retry.
fn screens() -> Vec<(&'static str, Screen)> {
    vec![
        ("consent", Screen::Consent),
        ("starting", Screen::Starting),
        (
            "downloading",
            Screen::Downloading {
                received: 81_200_000,
                total: Some(162_400_000),
                bytes_per_second: Some(5_300_000.0),
            },
        ),
        (
            "unpacking",
            Screen::Preparing {
                step: 1,
                total: assets::carriers::CARRIERS.len() + 1,
                label: crate::prepare::UNPACK_LABEL.into(),
            },
        ),
        (
            "error",
            Screen::Failed {
                message:
                    "Download failed: connection timed out. Check your connection and try again."
                        .into(),
            },
        ),
        ("done", Screen::Done),
        ("verifying", Screen::Verifying),
        (
            "sign-in",
            Screen::SignIn {
                uri: "https://www.microsoft.com/link".into(),
                code: "ABCD1234".into(),
            },
        ),
        (
            "not-installed",
            Screen::Refused {
                refusal: crate::ownership::Refusal::NotInstalled,
                sources: launcher::ownership::Sources {
                    local_install: Some(launcher::ownership::Store::Microsoft),
                    account: false,
                },
            },
        ),
        (
            "not-owned",
            Screen::Refused {
                refusal: crate::ownership::Refusal::NotOwned,
                sources: launcher::ownership::Sources {
                    local_install: Some(launcher::ownership::Store::Microsoft),
                    account: true,
                },
            },
        ),
    ]
}

#[test]
fn setup_actions_and_wrapped_text_fit_gui_scales_and_dpi() {
    let mut text = font();
    let logo = bootstrap_ui::decode_logo();
    for size in [[560, 420], [1024, 640], [2048, 1280]] {
        for offset in [-3, 0] {
            for (_, screen) in screens() {
                let mut canvas = Canvas::new(size[0], size[1]);
                let style = Style {
                    rem: f32::from(ui::DesktopGuiScale::for_window(size).scale_for_offset(offset))
                        * theme::GUI_PIXELS_PER_REM,
                    appearance: Appearance::Default,
                    hovered: None,
                    focused: None,
                    pressed: None,
                    updating: true,
                    logo: logo.as_ref(),
                    log_hint: "/scratch/install/logs/first-run.log",
                };
                let layout = layout(&canvas, &mut text, &screen, &style);
                let hits = draw(&mut canvas, &mut text, &screen, &style);
                assert_eq!(
                    hits.iter().map(|(action, _)| *action).collect::<Vec<_>>(),
                    screen.actions()
                );
                assert!(layout.panel.y >= 0.0 && layout.panel.y + layout.panel.h <= size[1] as f32);
                for (_, rect) in hits {
                    assert!(rect.w > 0.0 && rect.h > 0.0);
                    assert!(rect.x >= 0.0 && rect.x + rect.w <= size[0] as f32);
                    assert!(rect.y >= 0.0 && rect.y + rect.h <= size[1] as f32);
                }
                let max_width = layout.panel.w - 2.0 * theme::LOADING_PAD * layout.rem;
                for line in layout.title {
                    assert!(text.width(&line, theme::HEADER5.size * layout.rem) <= max_width);
                }
            }
        }
    }
}

#[test]
fn render_bootstrap_states_without_downloaded_assets() {
    let root = std::env::temp_dir().join("cinnabar-first-run-style");
    std::fs::create_dir_all(&root).unwrap();
    let mut text = font();
    let logo = bootstrap_ui::decode_logo();
    for (name, screen) in screens() {
        for appearance in [Appearance::Default, Appearance::Dark] {
            let mut canvas = Canvas::new(1024, 640);
            canvas.fill(
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w: 1024.0,
                    h: 640.0,
                },
                theme::NEUTRAL90,
            );
            let style = Style {
                rem: ui::gui_scale([1024, 640], None) as f32 * theme::GUI_PIXELS_PER_REM,
                appearance,
                hovered: None,
                focused: screen.actions().first().copied(),
                pressed: None,
                updating: true,
                logo: logo.as_ref(),
                log_hint: "/scratch/install/logs/first-run.log",
            };
            draw(&mut canvas, &mut text, &screen, &style);
            image::save_buffer(
                root.join(format!("{name}-{appearance:?}.png")),
                &canvas.pixels,
                canvas.width,
                canvas.height,
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
    }
}

#[test]
fn small_percentages_scale_every_target_and_its_layout() {
    use ui::{DesktopGuiScale, GuiScaleModifier, GuiScalePercent};
    let mut text = font();
    let size = [1024, 640];
    for (name, screen) in screens() {
        let mut painted = |percent| {
            let modifier = GuiScaleModifier::Percent(GuiScalePercent::new(percent).unwrap());
            let style = Style {
                rem: DesktopGuiScale::for_window(size).scale(modifier) * theme::GUI_PIXELS_PER_REM,
                appearance: Appearance::Default,
                hovered: None,
                focused: None,
                pressed: None,
                updating: true,
                logo: None,
                log_hint: "/scratch/install/logs/first-run.log",
            };
            let mut canvas = Canvas::new(size[0], size[1]);
            let panel = layout(&canvas, &mut text, &screen, &style).panel;
            let hits = draw(&mut canvas, &mut text, &screen, &style);
            let mut bounds = vec![panel];
            bounds.extend(hits.into_iter().map(|(_, rect)| rect));
            bounds
        };
        let one = painted(1);
        for percent in 1..=10 {
            for (small, large) in one.iter().zip(painted(percent)) {
                for (small, large) in [(small.w, large.w), (small.h, large.h)] {
                    let expected = small * f32::from(percent);
                    assert!(
                        small > 0.0 && (large - expected).abs() < expected * 0.05,
                        "{name} at {percent}%: {large} != {expected}"
                    );
                }
            }
        }
    }
}
