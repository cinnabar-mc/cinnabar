//! Keyboard and gamepad focus movement for an engine-drawn form, through the
//! engine's vanilla focus navigation.

use json_ui::{FocusDirection, FocusMove, HitKind, HitRegion, Rect, RectOut, ViewState};

use protocol::ServerFormModel;
use semantic_input::KeyboardKey;

use super::engine_input::{FORM_BUTTON_CLICK, SELECT, is_form_dismissal};
use super::values::FormEngineState;
use ui_engine::frame::EngineFrame;

/// Forms whose content factory gives a control focus on open with mouse or controller input.
pub(crate) fn uses_default_focus(model: &ServerFormModel) -> bool {
    matches!(
        model,
        ServerFormModel::TextMenu(_) | ServerFormModel::ElementMenu(_) | ServerFormModel::Custom(_)
    )
}

/// A partially visible button can take focus while its entrance is playing.
pub(super) fn visible(region: &HitRegion, viewport: Rect) -> bool {
    let area = clipped_area(region, viewport);
    area.w > 0.0 && area.h > 0.0
}

/// The part of a hit region inside both its painted clip and the viewport.
fn clipped_area(region: &HitRegion, viewport: Rect) -> Rect {
    let clip = region.clip;
    json_ui::region_rect(region)
        .intersect(Rect::new(clip.x, clip.y, clip.w, clip.h))
        .intersect(viewport)
}

/// An indexed control that routes an input to a server menu choice.
fn menu_choice(region: &HitRegion) -> bool {
    region.collection_index.is_some()
        && region
            .input
            .mappings
            .iter()
            .any(|mapping| mapping.to == FORM_BUTTON_CLICK)
}

/// Backdrops catch clicks while the menu's visible controls hold focus.
fn menu_focus_target(region: &HitRegion, hits: &[HitRegion], viewport: Rect) -> bool {
    let area = clipped_area(region, viewport);
    if area.w <= 0.0 || area.h <= 0.0 {
        return false;
    }
    if !matches!(
        region.kind,
        HitKind::Button | HitKind::Panel | HitKind::Modal
    ) || menu_choice(region)
    {
        return true;
    }
    if area == viewport {
        return false;
    }
    let dismisses = region
        .input
        .mappings
        .iter()
        .any(|mapping| mapping.from == SELECT && is_form_dismissal(&mapping.to));
    !dismisses
        || !hits
            .iter()
            .rev()
            .take_while(|hit| hit.key != region.key)
            .filter(|hit| menu_choice(hit))
            .any(|hit| {
                let overlap = clipped_area(hit, viewport).intersect(area);
                overlap.w > 0.0 && overlap.h > 0.0
            })
}

pub(super) fn hovered_target<'a>(
    view: &ViewState,
    hits: &'a [HitRegion],
    viewport: Rect,
    default_focus: bool,
) -> Option<&'a HitRegion> {
    view.hovered
        .as_deref()
        .and_then(|key| hits.iter().find(|region| region.key == key))
        .filter(|region| !default_focus || menu_focus_target(region, hits, viewport))
}

/// Follows pointer focus and uses retained focus for the highlight off interactive controls.
pub(super) fn follow_hover(
    view: &mut ViewState,
    hits: &[HitRegion],
    viewport: Rect,
    follow_pointer: bool,
    default_focus: bool,
) -> bool {
    let hovered_control = hovered_target(view, hits, viewport, default_focus);
    let use_focus = view.hovered.is_none()
        || (default_focus
            && !hovered_control
                .is_some_and(|region| region.takes_focus() || region.widget.hover_without_focus));
    let focused = view.focused.as_deref();
    let needs_default = default_focus
        && focused.is_none_or(|key| {
            !hits.iter().any(|region| {
                region.key == key
                    && region.takes_focus()
                    && if follow_pointer {
                        menu_focus_target(region, hits, viewport)
                    } else {
                        visible(region, viewport)
                    }
            })
        });
    let target = if let Some(region) =
        hovered_control.filter(|region| follow_pointer && region.takes_focus())
    {
        Some(region.key.as_str())
    } else if needs_default {
        json_ui::default_focus_where(hits, viewport.w, |region| {
            menu_focus_target(region, hits, viewport)
        })
        .map(|region| region.key.as_str())
    } else {
        focused
    };
    let changed = target != focused;
    if changed {
        let target = target.map(str::to_owned);
        json_ui::set_focus(view, hits, target);
        if needs_default {
            view.focus_memory.held = None;
        }
    }
    if use_focus && view.focused.is_some() {
        view.hovered.clone_from(&view.focused);
    }
    changed
}

/// The focus direction an arrow key moves.
pub fn direction_of(key: KeyboardKey) -> Option<FocusDirection> {
    Some(match key {
        KeyboardKey::ArrowUp => FocusDirection::Up,
        KeyboardKey::ArrowDown => FocusDirection::Down,
        KeyboardKey::ArrowLeft => FocusDirection::Left,
        KeyboardKey::ArrowRight => FocusDirection::Right,
        _ => return None,
    })
}

/// Move focus toward a `direction` the dispatcher left unconsumed; a control
/// claiming the direction already received it as `button.menu_*`.
pub fn step(engine: &mut FormEngineState, frame: &EngineFrame, direction: FocusDirection) {
    if let FocusMove::Moved(key) =
        json_ui::navigate(&frame.hits, &engine.view, direction, screen(&frame.hits))
    {
        focus(engine, frame, key);
    }
}

/// Tab: the next focusable control in document order.
pub fn tab(engine: &mut FormEngineState, frame: &EngineFrame) {
    let focused = engine.view.focused.as_deref();
    if let Some(next) = json_ui::next_in_order(&frame.hits, focused, false) {
        focus(engine, frame, next.key.clone());
    }
}

/// Focus `key`, showing its hover look and keeping it inside its scroll view. The resting
/// pointer stops hovering until it moves, so it cannot take the hover look back.
fn focus(engine: &mut FormEngineState, frame: &EngineFrame, key: String) {
    json_ui::set_focus(&mut engine.view, &frame.hits, Some(key.clone()));
    engine.view.hovered = Some(key.clone());
    engine.keyboard_hover = Some(engine.pointer_at);
    let Some(region) = frame.hits.iter().find(|region| region.key == key) else {
        return;
    };
    if let Some((view, _, offset)) = reveal(frame, region) {
        engine.view.scroll.insert(view.key.clone(), offset);
    }
}

/// The scroll view holding `region`, its metrics and the offset that shows all of `region`.
pub(crate) fn reveal<'a>(
    frame: &'a EngineFrame,
    region: &HitRegion,
) -> Option<(&'a HitRegion, &'a json_ui::ScrollMetrics, f64)> {
    let view = owning_view(&frame.hits, region)?;
    let metrics = frame.report.scrolls.get(&view.key)?;
    let (start, length) = if metrics.horizontal {
        (region.rect.x, region.rect.w)
    } else {
        (region.rect.y, region.rect.h)
    };
    let offset = metrics.offset_revealing(start, start + length);
    Some((view, metrics, offset))
}

/// The innermost scroll view whose key prefixes `region`'s key.
fn owning_view<'a>(hits: &'a [HitRegion], region: &HitRegion) -> Option<&'a HitRegion> {
    hits.iter()
        .filter(|view| view.kind == HitKind::ScrollView && region.key.starts_with(&view.key))
        .max_by_key(|view| view.key.len())
}

/// The virtual screen: every region's clip descends from the root's.
pub(crate) fn screen(hits: &[HitRegion]) -> RectOut {
    let (x1, y1) = hits.iter().fold((0.0f64, 0.0f64), |(x, y), region| {
        (
            x.max(region.clip.x + region.clip.w),
            y.max(region.clip.y + region.clip.h),
        )
    });
    RectOut {
        x: 0.0,
        y: 0.0,
        w: x1,
        h: y1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_focus_reveals_the_controls_horizontal_span() {
        use crate::ui_runtime::presentation::forms::{
            pack_harness, tests::mini_engine_presentation,
        };
        let mut presentation = mini_engine_presentation();
        let mut player_runtime = player_state::PlayerState::new(1);
        let mut runtime = pack_harness::action_form(&mut player_runtime, "Test", &["Button"]);
        presentation
            .build(
                &player_runtime,
                &runtime,
                0,
                [800, 600],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        let identity = runtime.server_forms().active().unwrap().identity;
        let mut frame = presentation.form_engine_frame(identity).unwrap().clone();
        let mut region = frame
            .hits
            .iter()
            .find(|region| region.kind == HitKind::Button)
            .unwrap()
            .clone();
        region.key = "scroll/button".into();
        region.rect = RectOut {
            x: 150.0,
            y: 10.0,
            w: 20.0,
            h: 20.0,
        };
        let mut scroll = region.clone();
        scroll.key = "scroll".into();
        scroll.kind = HitKind::ScrollView;
        frame.hits = vec![scroll, region].into();
        frame.report.scrolls.insert(
            "scroll".into(),
            json_ui::ScrollMetrics {
                content: 300.0,
                viewport: 100.0,
                horizontal: true,
                ..Default::default()
            },
        );
        focus(
            runtime.server_forms_mut().engine_mut(),
            &frame,
            "scroll/button".into(),
        );
        assert_eq!(runtime.server_forms().engine().view.scroll["scroll"], 70.0);
    }
}
