//! The `presentation` imports: retained parameters of native world presentation and the GUI scale,
//! published only after a successful callback. The client resolves every mod's output in load order.

use super::{
    State,
    cinnabar::extension::{presentation as wit, render::Rgba},
};
use anyhow::{Result, bail};
use mod_api::presentation::{MAX_DISPLAY_NAME_BYTES, MAX_DISPLAY_NAMES, MAX_PRESENTATION_WRITES};
use std::{collections::BTreeMap, sync::Arc};
use ui::mod_presentation::{
    ActorSelector, Annotation, ChatAction, ItemTransform, MAX_ANNOTATIONS, MAX_CHAT_ACTIONS,
    MAX_ITEM_SCALES, MAX_ITEM_TRANSFORMS, MAX_NAMETAG_RULES, MAX_TINT_RULES, MAX_TOOLTIP_LINES,
    ModPresentation, NametagRule, NametagStyle, NametagVisibility, Span, SpanPosition, Spans, Tint,
    TintRule, TintState, TooltipLine, validate_gui_scale, validate_item_scale,
};

// The guest-facing limits in `mod-api` are the ones the shared presentation types enforce.
const _: () = assert!(
    MAX_PRESENTATION_WRITES == mod_api::MAX_IMPORT_WRITES
        && mod_api::presentation::MAX_ANNOTATIONS == MAX_ANNOTATIONS
        && mod_api::presentation::MAX_ANNOTATION_SPANS
            == ui::mod_presentation::MAX_ANNOTATION_SPANS
        && mod_api::presentation::MAX_ANNOTATION_SPAN_BYTES
            == ui::mod_presentation::MAX_ANNOTATION_SPAN_BYTES
        && mod_api::presentation::MAX_NAMETAG_RULES == MAX_NAMETAG_RULES
        && mod_api::presentation::MAX_TINT_RULES == MAX_TINT_RULES
        && mod_api::presentation::MAX_TOOLTIP_LINES == MAX_TOOLTIP_LINES
        && mod_api::presentation::MAX_ITEM_TOOLTIP_LINES
            == ui::mod_presentation::MAX_ITEM_TOOLTIP_LINES
        && mod_api::presentation::MAX_TOOLTIP_LINE_BYTES
            == ui::mod_presentation::MAX_TOOLTIP_LINE_BYTES
        && mod_api::presentation::MAX_ITEM_SCALES == MAX_ITEM_SCALES
        && mod_api::presentation::MIN_ITEM_SCALE == ui::mod_presentation::MIN_ITEM_SCALE
        && mod_api::presentation::MAX_ITEM_SCALE == ui::mod_presentation::MAX_ITEM_SCALE
        && mod_api::presentation::MAX_ITEM_TRANSFORMS == MAX_ITEM_TRANSFORMS
        && mod_api::presentation::MAX_ITEM_TRANSFORM_ANGLE
            == ui::mod_presentation::MAX_ITEM_TRANSFORM_ANGLE
        && mod_api::presentation::MAX_ITEM_TRANSFORM_OFFSET_Y
            == ui::mod_presentation::MAX_ITEM_TRANSFORM_OFFSET_Y
        && mod_api::presentation::MIN_GUI_SCALE == ui::mod_presentation::MIN_GUI_SCALE
        && mod_api::presentation::MAX_GUI_SCALE == ui::mod_presentation::MAX_GUI_SCALE
        && mod_api::presentation::MAX_CHAT_ACTIONS == MAX_CHAT_ACTIONS
        && mod_api::presentation::MAX_CHAT_ACTION_TEXT_BYTES
            == ui::mod_presentation::MAX_CHAT_ACTION_TEXT_BYTES
        && mod_api::presentation::MAX_CHAT_ACTION_ID_BYTES == ui::mod_panel::MAX_PANEL_ID_BYTES
);

/// One mod's committed presentation, its callback's staged copy and its write allowance.
#[derive(Default)]
pub(super) struct PresentationState {
    committed: Arc<ModPresentation>,
    pending: Option<Arc<ModPresentation>>,
    revision: u64,
    writes: u32,
    /// Kept from one completed frame callback to the next. It is local UI, not world presentation.
    gui_scale: Option<f32>,
    pending_gui_scale: Option<Option<f32>>, // Outer none: the callback made no call.
}

impl PresentationState {
    /// Freezes import reads and starts empty writes without copying committed output ownership.
    pub(super) fn transaction(&self) -> Self {
        Self {
            committed: self.committed.clone(),
            pending: None,
            revision: 0,
            writes: 0,
            gui_scale: None,
            pending_gui_scale: None,
        }
    }

    /// Moves only the staged presentation into the current committed owner.
    pub(super) fn accept(&mut self, transaction: Self) {
        self.pending = transaction.pending;
        self.pending_gui_scale = transaction.pending_gui_scale;
    }

    /// All native presentation parameters, including global styles, are world-scoped.
    /// Reset through normal publication so consumers observe a fresh revision immediately.
    /// The GUI scale also covers the menus outside a world, so it stays.
    pub fn clear_world(&mut self) {
        self.pending = Some(Arc::default());
        self.commit();
    }

    /// Starts a callback with nothing staged and a fresh write allowance.
    pub fn begin(&mut self) {
        self.pending = None;
        self.pending_gui_scale = None;
        self.writes = 0;
    }

    /// Replaces the GUI scale with the one a completed frame callback set, or none.
    pub fn commit_frame(&mut self) {
        self.gui_scale = self.pending_gui_scale.take().flatten();
    }

    /// Keeps the GUI scale through a restarted guest's `init`, unless that set or cleared it.
    pub fn hold_gui_scale(&mut self) {
        self.pending_gui_scale.get_or_insert(self.gui_scale);
    }

    /// The GUI scale the last completed frame callback set.
    pub fn gui_scale(&self) -> Option<f32> {
        self.gui_scale
    }

    /// Publishes staged parameters, giving changed output a process-unique revision.
    pub fn commit(&mut self) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        if let Some(pending) = self.pending.take() {
            self.committed = pending;
            self.revision = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// The last committed parameters and their revision.
    pub fn output(&self) -> (&ModPresentation, u64) {
        (&self.committed, self.revision)
    }

    /// Clones retained parameters only on the first changed field.
    fn stage(&mut self) -> &mut ModPresentation {
        Arc::make_mut(
            self.pending
                .get_or_insert_with(|| Arc::clone(&self.committed)),
        )
    }
}

/// Compare before detaching so repeated identical writes keep the revision.
macro_rules! replace {
    ($state:expr, $field:ident, $value:ident) => {
        if $state.pending.as_ref().unwrap_or(&$state.committed).$field != $value {
            $state.stage().$field = $value;
        }
    };
}

/// Charges one presentation write, then checks hud authority and, when `actor_rows` is set,
/// players or entities authority.
fn admit(state: &mut State, actor_rows: bool) -> Result<Result<(), String>> {
    state.presentation.writes += 1;
    if state.presentation.writes > mod_api::MAX_IMPORT_WRITES {
        bail!("presentation import budget exhausted");
    }
    Ok(if !state.grants.hud {
        Err("HUD capability denied".into())
    } else if actor_rows && !state.grants.players && !state.grants.entities {
        Err("actor observation capability denied".into())
    } else {
        Ok(())
    })
}

/// Copies a WIT colour into channel order.
fn rgba(color: Rgba) -> [f32; 4] {
    [color.r, color.g, color.b, color.a]
}

/// Converts one surface's spans; an empty list draws nothing on that surface.
fn spans(
    spans: Vec<wit::TextSpan>,
    position: wit::AnnotationPosition,
) -> Result<Option<Arc<Spans>>, String> {
    if spans.is_empty() {
        return Ok(None);
    }
    let spans = Spans {
        spans: spans
            .into_iter()
            .map(|span| Span {
                text: span.text.into(),
                color: rgba(span.color),
            })
            .collect(),
        position: match position {
            wit::AnnotationPosition::Before => SpanPosition::Before,
            wit::AnnotationPosition::After => SpanPosition::After,
            wit::AnnotationPosition::Above => SpanPosition::Above,
            wit::AnnotationPosition::Below => SpanPosition::Below,
        },
    };
    spans.validate()?;
    Ok(Some(Arc::new(spans)))
}

/// Requires distinct nonzero runtime IDs within a bound.
fn keyed<T>(rows: Vec<(u64, T)>, limit: usize) -> Result<BTreeMap<u64, T>, String> {
    if rows.len() > limit {
        return Err("too many actor rows".into());
    }
    let count = rows.len();
    let rows: BTreeMap<_, _> = rows.into_iter().collect();
    if rows.len() != count || rows.contains_key(&0) {
        return Err("actor rows need distinct nonzero runtime IDs".into());
    }
    Ok(rows)
}

/// Converts and validates every annotation, dropping those with no spans on either surface.
fn annotations(annotations: Vec<wit::Annotation>) -> Result<BTreeMap<u64, Annotation>, String> {
    let rows = annotations
        .into_iter()
        .map(|annotation| {
            Ok((
                annotation.runtime_id,
                Annotation {
                    nametag: spans(annotation.nametag, annotation.nametag_position)?,
                    roster: spans(annotation.roster, annotation.roster_position)?,
                },
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut rows = keyed(rows, MAX_ANNOTATIONS)?;
    rows.retain(|_, annotation| annotation.nametag.is_some() || annotation.roster.is_some());
    Ok(rows)
}

/// Converts and validates a nametag style.
fn nametag_style(style: wit::NametagStyle) -> Result<NametagStyle, String> {
    let style = NametagStyle {
        opacity: style.opacity,
        scale: style.scale,
        shadow: style.shadow,
        border_width: style.border_width,
        text_color: style.text_color.map(rgba),
        own_text_color: style.own_text_color.map(rgba),
        border_color: style.border_color.map(rgba),
        background_color: style.background_color.map(rgba),
    };
    style.validate()?;
    Ok(style)
}

/// The host selector a WIT selector names, rejecting runtime ID zero.
fn selector(selector: wit::ActorSelector) -> Result<ActorSelector, String> {
    let selector = match selector {
        wit::ActorSelector::All => ActorSelector::All,
        wit::ActorSelector::Players => ActorSelector::Players,
        wit::ActorSelector::NonPlayers => ActorSelector::NonPlayers,
        wit::ActorSelector::LocalPlayer => ActorSelector::LocalPlayer,
        wit::ActorSelector::Riding => ActorSelector::Riding,
        wit::ActorSelector::Actor(runtime_id) => ActorSelector::Actor(runtime_id),
    };
    selector.validate()?;
    Ok(selector)
}

/// Whether a WIT selector names one actor, which needs an actor grant.
fn names_actor(selector: wit::ActorSelector) -> bool {
    matches!(selector, wit::ActorSelector::Actor(_))
}

/// Converts and validates at most [`MAX_NAMETAG_RULES`] nametag rules.
fn nametag_rules(rules: Vec<wit::NametagRule>) -> Result<Vec<NametagRule>, String> {
    if rules.len() > MAX_NAMETAG_RULES {
        return Err("too many nametag rules".into());
    }
    rules
        .into_iter()
        .map(|rule| {
            Ok(NametagRule {
                actors: selector(rule.actors)?,
                hud_hidden: rule.hud_hidden,
                visibility: match rule.visibility {
                    wit::NametagVisibility::Native => NametagVisibility::Native,
                    wit::NametagVisibility::Shown => NametagVisibility::Shown,
                    wit::NametagVisibility::Hidden => NametagVisibility::Hidden,
                },
            })
        })
        .collect()
}

/// Converts and validates at most [`MAX_TINT_RULES`] tint rules, each with a valid colour.
fn tint_rules(tints: Vec<wit::ActorTint>) -> Result<Vec<TintRule>, String> {
    if tints.len() > MAX_TINT_RULES {
        return Err("too many tint rules".into());
    }
    tints
        .into_iter()
        .map(|rule| {
            let tint = Tint {
                body: rule.body.map(rgba),
                armor: rule.armor.map(rgba),
            };
            tint.validate()?;
            Ok(TintRule {
                actors: selector(rule.actors)?,
                state: match rule.state {
                    wit::TintState::Hurt => TintState::Hurt,
                    wit::TintState::NotHurt => TintState::NotHurt,
                },
                tint,
            })
        })
        .collect()
}

/// Converts and validates at most [`MAX_ITEM_SCALES`] scales of distinct items. The count is
/// checked first, so repeated identifiers cannot add work.
fn item_scales(rows: Vec<wit::ItemScale>) -> Result<BTreeMap<Arc<str>, f32>, String> {
    if rows.len() > MAX_ITEM_SCALES {
        return Err("too many item scales".into());
    }
    let mut scales = BTreeMap::new();
    for row in rows {
        validate_item_scale(&row.identifier, row.scale)?;
        if scales.insert(row.identifier.into(), row.scale).is_some() {
            return Err("item scales need distinct identifiers".into());
        }
    }
    Ok(scales)
}

/// Converts and validates at most [`MAX_ITEM_TRANSFORMS`] pose overrides of distinct nonzero
/// runtime IDs. The count is checked first, so repeated IDs cannot add work.
fn item_transforms(
    rows: Vec<wit::ItemTransform>,
) -> Result<std::collections::BTreeMap<u64, ItemTransform>, String> {
    if rows.len() > MAX_ITEM_TRANSFORMS {
        return Err("too many item transforms".into());
    }
    let mut transforms = std::collections::BTreeMap::new();
    for row in rows {
        let transform = ItemTransform {
            roll_degrees: row.roll_degrees,
            pitch_degrees: row.pitch_degrees,
            yaw_degrees: row.yaw_degrees,
            offset_y: row.offset_y,
        };
        transform.validate()?;
        if row.runtime_id == 0 || transforms.insert(row.runtime_id, transform).is_some() {
            return Err("item transforms need distinct nonzero runtime IDs".into());
        }
    }
    Ok(transforms)
}

impl wit::Host for State {
    fn set_nametag_style(
        &mut self,
        style: Option<wit::NametagStyle>,
    ) -> Result<Result<(), String>> {
        if let Err(error) = admit(self, false)? {
            return Ok(Err(error));
        }
        match style.map(nametag_style).transpose() {
            Ok(style) => {
                replace!(self.presentation, nametag_style, style);
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    fn set_display_names(&mut self, names: Vec<wit::DisplayName>) -> Result<Result<(), String>> {
        if let Err(error) = admit(self, !names.is_empty())? {
            return Ok(Err(error));
        }
        if names.len() > MAX_DISPLAY_NAMES {
            return Ok(Err("too many display names".into()));
        }
        let mut rows = BTreeMap::new();
        for name in names {
            if !ui::mod_presentation::plain_text(&name.text, MAX_DISPLAY_NAME_BYTES)
                || name.text.trim().is_empty()
            {
                return Ok(Err("invalid display name".into()));
            }
            if name.runtime_id == 0 || rows.insert(name.runtime_id, Arc::from(name.text)).is_some()
            {
                return Ok(Err("display names need distinct nonzero runtime IDs".into()));
            }
        }
        replace!(self.presentation, display_names, rows);
        Ok(Ok(()))
    }

    fn set_annotations(&mut self, rows: Vec<wit::Annotation>) -> Result<Result<(), String>> {
        if let Err(error) = admit(self, !rows.is_empty())? {
            return Ok(Err(error));
        }
        match annotations(rows) {
            Ok(rows) => {
                replace!(self.presentation, annotations, rows);
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    fn set_nametag_rules(&mut self, rules: Vec<wit::NametagRule>) -> Result<Result<(), String>> {
        let actor_rows = rules.iter().any(|rule| names_actor(rule.actors));
        if let Err(error) = admit(self, actor_rows)? {
            return Ok(Err(error));
        }
        match nametag_rules(rules) {
            Ok(rules) => {
                replace!(self.presentation, nametag_rules, rules);
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    fn set_actor_tints(&mut self, rows: Vec<wit::ActorTint>) -> Result<Result<(), String>> {
        let actor_rows = rows.iter().any(|rule| names_actor(rule.actors));
        if let Err(error) = admit(self, actor_rows)? {
            return Ok(Err(error));
        }
        match tint_rules(rows) {
            Ok(rules) => {
                replace!(self.presentation, tint_rules, rules);
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    fn set_tooltip_lines(&mut self, lines: Vec<wit::TooltipLine>) -> Result<Result<(), String>> {
        if let Err(error) = admit(self, false)? {
            return Ok(Err(error));
        }
        if lines.len() > MAX_TOOLTIP_LINES {
            return Ok(Err("too many tooltip lines".into()));
        }
        let lines: Vec<_> = lines
            .into_iter()
            .map(|line| TooltipLine {
                identifier: line.identifier,
                metadata: line.metadata,
                text: line.text,
                color: rgba(line.color),
            })
            .collect();
        if let Err(error) = lines.iter().try_for_each(TooltipLine::validate) {
            return Ok(Err(error));
        }
        replace!(self.presentation, tooltip_lines, lines);
        Ok(Ok(()))
    }

    fn set_item_scales(&mut self, rows: Vec<wit::ItemScale>) -> Result<Result<(), String>> {
        if let Err(error) = admit(self, false)? {
            return Ok(Err(error));
        }
        match item_scales(rows) {
            Ok(scales) => {
                replace!(self.presentation, item_scales, scales);
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    fn set_item_transforms(&mut self, rows: Vec<wit::ItemTransform>) -> Result<Result<(), String>> {
        if let Err(error) = admit(self, !rows.is_empty())? {
            return Ok(Err(error));
        }
        // Dropped items are entity-kind actors, so only the entities grant admits their rows.
        if !rows.is_empty() && !self.grants.entities {
            return Ok(Err("actor observation capability denied".into()));
        }
        match item_transforms(rows) {
            Ok(transforms) => {
                replace!(self.presentation, item_transforms, transforms);
                Ok(Ok(()))
            }
            Err(error) => Ok(Err(error)),
        }
    }

    /// Stages the GUI scale until the next completed frame callback.
    fn set_gui_scale(&mut self, scale: Option<f32>) -> Result<Result<(), String>> {
        if let Err(error) = admit(self, false)? {
            return Ok(Err(error));
        }
        if let Err(error) = scale.map_or(Ok(()), validate_gui_scale) {
            return Ok(Err(error));
        }
        self.presentation.pending_gui_scale = Some(scale);
        Ok(Ok(()))
    }

    fn set_chat_actions(&mut self, actions: Vec<wit::ChatAction>) -> Result<Result<(), String>> {
        if let Err(error) = admit(self, false)? {
            return Ok(Err(error));
        }
        if actions.len() > MAX_CHAT_ACTIONS {
            return Ok(Err("too many chat actions".into()));
        }
        let actions: Vec<_> = actions
            .into_iter()
            .map(|action| ChatAction {
                text: action.text,
                action: action.action,
            })
            .collect();
        if let Err(error) = actions.iter().try_for_each(ChatAction::validate) {
            return Ok(Err(error));
        }
        replace!(self.presentation, chat_actions, actions);
        Ok(Ok(()))
    }
}

#[cfg(test)]
#[path = "presentation_host_tests.rs"]
mod tests;
