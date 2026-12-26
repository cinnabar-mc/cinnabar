//! Preserve a retained message's screen position when the history factory changes.

use super::*;
use json_ui::{Draw, DrawNode, FormRender, LayoutEnv};

pub(super) struct Anchor {
    key: String,
    y: f64,
}

/// Remember message labels nearest the viewport top, including any unpainted wheel delta.
pub(super) fn anchors(
    nodes: &[DrawNode],
    scroll: Option<&(String, ScrollMetrics)>,
    from_bottom: f64,
    view: &ViewState,
) -> Vec<Anchor> {
    let Some((key, metrics)) = scroll.filter(|_| from_bottom > 0.0) else {
        return Vec::new();
    };
    let delta = metrics.offset - (metrics.max_offset() - from_bottom).max(0.0);
    let mut anchors: Vec<_> = nodes
        .iter()
        .filter(|node| {
            node.key.starts_with(key)
                && node.shown(view)
                && node.key.split('/').any(|part| {
                    part.strip_prefix(MESSAGE_ROW_PREFIX)
                        .is_some_and(|id| id.parse::<u64>().is_ok())
                })
                && matches!(&node.draw, Draw::Text { text, .. } if !text.is_empty())
        })
        .map(|node| Anchor {
            key: node.key.clone(),
            y: node.dest.y + delta - metrics.viewport_top,
        })
        .collect();
    anchors.sort_by(|left, right| left.y.abs().total_cmp(&right.y.abs()));
    anchors
}

/// Measure updated rows, then restore the nearest surviving label before emitting pixels or hits.
#[allow(clippy::too_many_arguments)]
pub(super) fn render<'a>(
    screen: &'a mut CachedScreen,
    reference: &str,
    catalog: &Arc<json_ui::Catalog>,
    context: &json_ui::Context,
    data: Arc<DataSource>,
    at: ([f64; 2], f32, [usize; 3]),
    env: &LayoutEnv<'_>,
    view: &ViewState,
    anchors: &[Anchor],
) -> Option<&'a FormRender> {
    screen.gate_interaction();
    if anchors.is_empty() {
        return screen.render_shared_with(reference, catalog, context, data, at, env, view);
    }
    let drawn = screen.render_shared_with(
        reference,
        catalog,
        context,
        Arc::clone(&data),
        at,
        env,
        view,
    )?;
    let anchored = anchored_view(drawn, at.0, env, view, anchors);
    // Re-enter the cache so an unchanged view reuses its layout without another pass.
    screen.render_shared_with(
        reference,
        catalog,
        context,
        data,
        at,
        env,
        anchored.as_ref().unwrap_or(view),
    )
}

/// Returns `view` scrolled so the first surviving anchor keeps its viewport offset,
/// or `None` when the drawn form has no message history.
fn anchored_view(
    drawn: &FormRender,
    origin: [f64; 2],
    env: &LayoutEnv<'_>,
    view: &ViewState,
    anchors: &[Anchor],
) -> Option<ViewState> {
    let (key, metrics) = drawn
        .report
        .scrolls
        .iter()
        .find(|(key, _)| key.contains(MESSAGES_VIEW))?;
    let offset = anchors
        .iter()
        .find_map(|anchor| {
            let node = drawn
                .nodes
                .iter()
                .find(|node| node.key == anchor.key && node.shown(view))?;
            Some(metrics.offset + node.dest.y - metrics.viewport_top - anchor.y)
        })
        .or_else(|| {
            // A burst can move every anchor outside the emitted clip even though
            // the rows survive. Measure the bound tree without viewport culling.
            let (laid, _) = json_ui::layout_with(&drawn.bound, origin, env, view);
            anchors.iter().find_map(|anchor| {
                let y = label_y(&laid, &anchor.key)?;
                Some(metrics.offset + y - metrics.viewport_top - anchor.y)
            })
        })
        .unwrap_or(0.0)
        .clamp(0.0, metrics.max_offset());
    let mut anchored = view.clone();
    anchored.scroll.insert(key.clone(), offset);
    anchored
        .scroll_state
        .insert(key.clone(), json_ui::ScrollRetained::default());
    Some(anchored)
}

/// Find a retained label even when its current position lies outside the viewport.
fn label_y(node: &json_ui::LaidOut<'_>, key: &str) -> Option<f64> {
    if node.key == key && node.visible {
        return Some(node.rect.y);
    }
    node.children.iter().find_map(|child| label_y(child, key))
}

type Style = (json_ui::ChatText, f64, [usize; 3]);

/// The last visible slice, keyed by stable message id and exact source content.
#[derive(Default)]
pub(super) struct Rows {
    pub(super) completions: super::Completions,
    style: Option<Style>,
    first: u64,
    messages: Vec<ui::ChatMessage>,
    items: Arc<[Arc<FactoryItem>]>,
    #[cfg(test)]
    pub(super) rebuilt: usize,
}

impl Rows {
    /// Reuse overlapping rows as the oldest messages leave the factory.
    pub(super) fn bind(
        &mut self,
        data: &mut DataSource,
        input: &ChatInput<'_>,
        hidden: bool,
        style: Style,
        translate: &dyn Fn(&str) -> Option<Arc<str>>,
    ) {
        #[cfg(test)]
        {
            self.rebuilt = 0;
        }
        let start = input
            .messages
            .len()
            .saturating_sub(if hidden { 0 } else { MAX_MESSAGES });
        let first = input.first_message_id.saturating_add(start as u64);
        let messages = input.messages.iter().skip(start);
        let styled = self.style == Some(style);
        if !styled || first != self.first || !messages.clone().eq(self.messages.iter()) {
            let (chat_text, opacity, _) = style;
            let items = messages
                .clone()
                .enumerate()
                .map(|(index, line)| {
                    let id = first + index as u64;
                    if styled
                        && let Some(previous) = id
                            .checked_sub(self.first)
                            .and_then(|i| usize::try_from(i).ok())
                        && self.messages.get(previous) == Some(line)
                    {
                        return Arc::clone(&self.items[previous]);
                    }
                    #[cfg(test)]
                    {
                        self.rebuilt += 1;
                    }
                    let text = original_chat_line(line, translate);
                    Arc::new(
                        FactoryItem::new("chat_screen_messages", 0.0)
                            .named(format!("{MESSAGE_ROW_PREFIX}{id}"))
                            .value("#text", Scalar::Text(text.into_owned()))
                            .display_text(line.display_text.clone())
                            .var("chat_font_type", Value::from("default"))
                            .var("chat_font_scale_factor", Value::from(chat_text.font_scale))
                            .var("chat_line_spacing", Value::from(chat_text.line_spacing))
                            .var("chat_background_opacity", Value::from(opacity)),
                    )
                })
                .collect();
            self.items = items;
            self.messages.clear();
            self.messages.extend(messages.cloned());
            self.first = first;
            self.style = Some(style);
        }
        data.set_shared_factory("messages_factory", Arc::clone(&self.items));
    }
}
