//! HTTP(S) targets and clipped glyph hits from the rendered chat history.
use assets::RuntimeFontCatalog;
use json_ui::{Draw, DrawNode, ViewState};
use std::ops::Range;
use ui::{TextLayoutCache, UiPoint, UiRect};
use ui_engine::{
    engine::text_paint::{label_origin, painted_label_request},
    text_metrics::TextMetrics,
};

struct Target {
    chars: Range<usize>,
    url: String,
}

fn targets(text: &str) -> Vec<Target> {
    let Ok(spans) = ui::parse_bedrock_text(text, ui::UiLimits::MAX_TEXT_BYTES) else {
        return Vec::new();
    };
    let plain = spans.plain_text();
    let mut found = Vec::new();
    for (start, _) in plain.char_indices().filter(|(_, c)| !c.is_whitespace()) {
        if start > 0
            && plain[..start]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | '[' | '<' | '"' | '\''))
        {
            continue;
        }
        let end = plain[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
            .map_or(plain.len(), |n| start + n);
        let mut candidate = &plain[start..end];
        candidate = candidate.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        while candidate.ends_with(')')
            && candidate.matches(')').count() > candidate.matches('(').count()
        {
            candidate = &candidate[..candidate.len() - 1];
        }
        while candidate.ends_with(']')
            && candidate.matches(']').count() > candidate.matches('[').count()
        {
            candidate = &candidate[..candidate.len() - 1];
        }
        let explicit = candidate
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
            || candidate
                .get(..8)
                .is_some_and(|p| p.eq_ignore_ascii_case("https://"));
        let authority = candidate.split('/').next().unwrap_or_default();
        let bare = !candidate.contains('@')
            && !candidate.contains(':')
            && authority.split('.').count() >= 2
            && authority.split('.').all(|part| {
                !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            })
            && authority
                .rsplit('.')
                .next()
                .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()));
        if !explicit && !bare {
            continue;
        }
        let url = if explicit {
            candidate.to_owned()
        } else {
            format!("https://{candidate}")
        };
        let Ok(parsed) = url::Url::parse(&url) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            continue;
        }
        // The confirmation shows the address the launcher opens, so nothing in it may reorder.
        let url = if ui::may_be_bidirectional(&url) {
            String::from(parsed)
        } else {
            url
        };
        found.push(Target {
            chars: plain[..start].chars().count()..plain[..start + candidate.len()].chars().count(),
            url,
        });
    }
    found
}

/// The web and extension targets painted in the chat history `nodes`, each with its clipped
/// glyph rect in window-logical px and its node key.
#[allow(clippy::too_many_arguments)]
pub fn hits(
    nodes: &[DrawNode],
    view: &ViewState,
    metrics: TextMetrics,
    font: &RuntimeFontCatalog,
    layouts: &mut TextLayoutCache,
    scale: f32,
    origin: [f32; 2],
    annotations: &[ui::mod_presentation::ChatAction],
) -> Vec<(String, UiRect, String)> {
    let mut result = Vec::new();
    for node in nodes {
        if node.alpha <= 0.0
            || !node.shown(view)
            || !(node.key.contains("messages_text")
                || node.key.contains("messages_factory")
                || node.key.contains("messages_panel"))
        {
            continue;
        }
        let Draw::Text {
            text,
            scale: factor,
            align,
            options,
            ..
        } = &node.draw
        else {
            continue;
        };
        let mut targets = targets(text);
        if let Ok(spans) = ui::parse_bedrock_text(text, ui::UiLimits::MAX_TEXT_BYTES) {
            let plain = spans.plain_text();
            for annotation in annotations {
                for (start, found) in plain.match_indices(&annotation.text) {
                    targets.push(Target {
                        chars: plain[..start].chars().count()
                            ..plain[..start + found.len()].chars().count(),
                        url: format!("extension-action:{}", annotation.action),
                    });
                }
            }
        }
        if targets.is_empty() {
            continue;
        }
        let dest = [
            node.dest.x as f32 * scale,
            node.dest.y as f32 * scale,
            (node.dest.x + node.dest.w) as f32 * scale,
            (node.dest.y + node.dest.h) as f32 * scale,
        ];
        let request =
            painted_label_request(metrics, text, dest, font, *factor, options, *align, scale);
        let paint_origin = label_origin(dest, font, options, scale);
        let Ok(layout) = layouts.layout(request) else {
            continue;
        };
        for target in targets {
            // Glyphs run left to right, so other text inside a mixed-direction target parts it.
            let mut runs = Vec::<(u16, [f32; 4])>::new();
            let mut open = false;
            for (glyph, source) in layout.glyphs().iter().zip(layout.glyph_source_indices()) {
                if !source.is_some_and(|source| target.chars.contains(&source)) {
                    open = false;
                    continue;
                }
                let [x0, y0, x1, y1] = glyph.bounds_64.map(|n| n as f32 / 64.0);
                let bounds = [
                    paint_origin[0] + x0,
                    paint_origin[1] + y0,
                    paint_origin[0] + x1,
                    paint_origin[1] + y1,
                ];
                match runs
                    .last_mut()
                    .filter(|(line, _)| open && *line == glyph.line)
                {
                    Some((_, rect)) => {
                        rect[0] = rect[0].min(bounds[0]);
                        rect[1] = rect[1].min(bounds[1]);
                        rect[2] = rect[2].max(bounds[2]);
                        rect[3] = rect[3].max(bounds[3]);
                    }
                    None => runs.push((glyph.line, bounds)),
                }
                open = true;
            }
            for (_, bounds) in runs {
                let clip = [
                    node.clip.x as f32 * scale,
                    node.clip.y as f32 * scale,
                    (node.clip.x + node.clip.w) as f32 * scale,
                    (node.clip.y + node.clip.h) as f32 * scale,
                ];
                let [x0, y0, x1, y1] = [
                    bounds[0].max(clip[0]),
                    bounds[1].max(clip[1]),
                    bounds[2].min(clip[2]),
                    bounds[3].min(clip[3]),
                ];
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                if let (Ok(min), Ok(max)) = (
                    UiPoint::new(x0 + origin[0], y0 + origin[1]),
                    UiPoint::new(x1 + origin[0], y1 + origin[1]),
                ) && let Ok(rect) = UiRect::new(min, max)
                {
                    result.push((target.url.clone(), rect, node.key.clone()));
                }
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::history_node;

    #[test]
    fn web_targets_keep_punctuation_balanced_and_strip_formatting() {
        let links = targets(
            "Go (§bhttps://example.org/a_(b)§r), www.example.com, example.net/test! ftp://bad.test file:///tmp user@example.com javascript:example.com",
        );
        assert_eq!(
            links.iter().map(|l| l.url.as_str()).collect::<Vec<_>>(),
            [
                "https://example.org/a_(b)",
                "https://www.example.com",
                "https://example.net/test"
            ]
        );
        assert!(targets("https://user:password@example.com http:/// https://").is_empty());
    }

    /// A direction control or right-to-left letter would show another address than the one opened.
    #[test]
    fn web_targets_encode_text_that_could_reorder() {
        for (link, url) in [
            (
                "https://example.com/\u{202e}gpj.exe",
                "https://example.com/%E2%80%AEgpj.exe",
            ),
            (
                "example.com/\u{627}/1?\u{2067}2",
                "https://example.com/%D8%A7/1?%E2%81%A72",
            ),
            (
                "https://example.com/caf\u{e9}",
                "https://example.com/caf\u{e9}",
            ),
        ] {
            let found = targets(link);
            assert_eq!(found.len(), 1, "{link:?}");
            assert_eq!(found[0].url, url);
            assert_eq!(found[0].chars, 0..link.chars().count());
        }
    }

    #[test]
    fn multiple_links_hit_their_own_glyphs_and_wrapped_links_keep_one_target() {
        let font = ui_engine::test_support::fixture_font();
        let metrics =
            TextMetrics::for_viewport([800, 600], ui::DpiScale::new(1.0).unwrap(), Some(1));
        let scale = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
        let mut layouts = TextLayoutCache::new(32, 1 << 20);
        let node = history_node(
            "prefix https://one.example then https://two.example suffix",
            600.0,
        );
        let regions = hits(
            &[node],
            &ViewState::default(),
            metrics,
            &font,
            &mut layouts,
            scale,
            [3.0, 7.0],
            &[],
        );
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].0, "https://one.example");
        assert_eq!(regions[1].0, "https://two.example");
        assert!(regions[0].1.max().x() < regions[1].1.min().x());
        let wrapped = history_node("https://example.com/a_very_long_path", 25.0);
        let regions = hits(
            std::slice::from_ref(&wrapped),
            &ViewState::default(),
            metrics,
            &font,
            &mut layouts,
            scale,
            [0.0; 2],
            &[],
        );
        assert!(regions.len() > 1);
        assert!(
            regions
                .iter()
                .all(|r| r.0 == "https://example.com/a_very_long_path")
        );
        let Draw::Text {
            text,
            scale: factor,
            align,
            options,
            ..
        } = &wrapped.draw
        else {
            unreachable!()
        };
        let dest = [10.0 * scale, 20.0 * scale, 35.0 * scale, 420.0 * scale];
        let layout = layouts
            .layout(painted_label_request(
                metrics, text, dest, &font, *factor, options, *align, scale,
            ))
            .unwrap();
        let plain = ui::parse_bedrock_text(text, ui::UiLimits::MAX_TEXT_BYTES)
            .unwrap()
            .plain_text()
            .chars()
            .collect::<Vec<_>>();
        assert!(layout.glyph_source_indices().contains(&None));
        for (glyph, source) in layout.glyphs().iter().zip(layout.glyph_source_indices()) {
            if let Some(index) = source {
                assert_eq!(glyph.codepoint, plain[*index]);
            }
        }
    }

    #[test]
    fn clipped_and_non_history_text_never_produce_background_link_hits() {
        let font = ui_engine::test_support::fixture_font();
        let metrics =
            TextMetrics::for_viewport([800, 600], ui::DpiScale::new(1.0).unwrap(), Some(1));
        let scale = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
        let mut layouts = TextLayoutCache::new(32, 1 << 20);
        let mut node = history_node("https://example.com", 500.0);
        let original = hits(
            &[node.clone()],
            &ViewState::default(),
            metrics,
            &font,
            &mut layouts,
            scale,
            [0.0; 2],
            &[],
        );
        assert_eq!(original.len(), 1);
        node.clip = json_ui::RectOut {
            x: 12.0,
            y: 20.0,
            w: 3.0,
            h: 400.0,
        };
        let clipped = hits(
            &[node.clone()],
            &ViewState::default(),
            metrics,
            &font,
            &mut layouts,
            scale,
            [0.0; 2],
            &[],
        );
        assert_eq!(clipped.len(), 1);
        assert!(clipped[0].1.width() < original[0].1.width());
        assert!(clipped[0].1.min().x() >= 12.0 * scale);
        assert!(clipped[0].1.max().x() <= 15.0 * scale);
        node.clip.y = -200.0;
        node.clip.h = 1.0;
        assert!(
            hits(
                &[node.clone()],
                &ViewState::default(),
                metrics,
                &font,
                &mut layouts,
                scale,
                [0.0; 2],
                &[]
            )
            .is_empty()
        );
        node = history_node("https://example.com", 500.0);
        node.key = "chat/text_edit_box/text".into();
        assert!(
            hits(
                &[node],
                &ViewState::default(),
                metrics,
                &font,
                &mut layouts,
                scale,
                [0.0; 2],
                &[]
            )
            .is_empty()
        );
    }
    #[test]
    fn extension_annotation_hits_only_the_selected_glyph_span() {
        let font = ui_engine::test_support::fixture_font();
        let metrics =
            TextMetrics::for_viewport([800, 600], ui::DpiScale::new(1.0).unwrap(), Some(1));
        let scale = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
        let mut layouts = TextLayoutCache::new(32, 1 << 20);
        let node = history_node("Alex: meet at 10 64 -20 please", 500.);
        let actions = [ui::mod_presentation::ChatAction {
            text: "10 64 -20".into(),
            action: "marker_0".into(),
        }];
        let regions = hits(
            &[node],
            &ViewState::default(),
            metrics,
            &font,
            &mut layouts,
            scale,
            [0.; 2],
            &actions,
        );
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0].0, "extension-action:marker_0");
        assert!(regions[0].1.width() < 500. * scale);
    }

    /// Reordering can part a target's letters; the text drawn between them is not part of it.
    #[test]
    fn a_target_split_by_reordering_leaves_the_text_between_unclickable() {
        let font = ui_engine::test_support::fixture_font();
        let metrics =
            TextMetrics::for_viewport([800, 600], ui::DpiScale::new(1.0).unwrap(), Some(1));
        let scale = metrics.scale.get() * ui::FONT_DESIGN_PIXEL_TEXELS as f32;
        // Drawn as "a", space, beh, alef: the target's alef lies past the beh.
        let actions = [ui::mod_presentation::ChatAction {
            text: "a ا".into(),
            action: "marker_0".into(),
        }];
        let regions = hits(
            &[history_node("a اب", 500.)],
            &ViewState::default(),
            metrics,
            &font,
            &mut TextLayoutCache::new(32, 1 << 20),
            scale,
            [0.; 2],
            &actions,
        );
        let [(first, left, _), (second, right, _)] = &regions[..] else {
            panic!("one region per run: {regions:?}");
        };
        assert_eq!([first, second], ["extension-action:marker_0"; 2]);
        assert!(
            (left.max().x() + right.width() - right.min().x()).abs() < 0.5,
            "the beh between them stays free: {regions:?}"
        );
    }
}
