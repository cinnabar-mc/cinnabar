mod budget;
mod fixed_float;

pub use budget::{FormTextBudget, MAX_FORM_TEXT_EXPANSION_BYTES};
use budget::{TranslationPrefix, push_bounded};
use fixed_float::FixedFloatText;
#[cfg(test)]
use fixed_float::MAX_FIXED_FLOAT_BYTES;
use std::{borrow::Cow, cell::Cell, rc::Rc, sync::Arc};

use serde::{
    Deserialize, Deserializer,
    de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor},
};

use crate::ui::UiPacketError;

pub const MAX_RAW_TEXT_INPUT_BYTES: usize = crate::ui::MAX_UI_TEXT_BYTES;
pub const MAX_RAW_TEXT_NODES: usize = 768;
pub const MAX_RAW_TEXT_DEPTH: usize = 16;
pub const MAX_RAW_TEXT_COMPONENTS: usize = 256;
pub const MAX_RAW_TEXT_OUTPUT_BYTES: usize = 8_192;
/// Bounds substitution growth for a standalone document resolution.
pub const MAX_RAW_TEXT_EXPANSION_BYTES: usize = crate::ui::MAX_FORM_JSON_BYTES;
// One extra scalar preserves the existing parent's exact truncation decision.
const MAX_FORMATTED_PREFIX_BYTES: usize = MAX_RAW_TEXT_OUTPUT_BYTES + 4;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RawTextDocument {
    components: Arc<[RawTextComponent]>,
    literal_text: Arc<str>,
    resolution: RawTextResolution,
    max_output_bytes: usize,
}

impl RawTextDocument {
    #[must_use]
    pub fn components(&self) -> &[RawTextComponent] {
        &self.components
    }

    #[must_use]
    pub fn literal_text(&self) -> &str {
        &self.literal_text
    }

    #[must_use]
    pub const fn resolution(&self) -> RawTextResolution {
        self.resolution
    }

    #[must_use]
    pub const fn has_unresolved_components(&self) -> bool {
        matches!(self.resolution, RawTextResolution::RequiresResolver)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RawTextResolution {
    /// Every retained component is literal text and can be displayed without external state.
    LiteralOnly,
    /// Translation, scoreboard, or selector state must be resolved by an authoritative catalog.
    RequiresResolver,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RawTextComponent {
    Text(Arc<str>),
    Translate {
        key: Arc<str>,
        with: Arc<[RawTextComponent]>,
    },
    Score {
        name: Arc<str>,
        objective: Arc<str>,
    },
    Selector(Arc<str>),
    Sequence(Arc<[RawTextComponent]>),
}

/// External authoritative state for one rawtext resolution pass.
///
/// The document itself never learns to query stores; the caller lends bounded
/// lookups. `translate` returns the localized template for a key, or `None`
/// for an unknown key — the vanilla client then presents the raw key.
/// `score` resolves an owner display name and objective to a value; the
/// reader sentinel `*` is replaced with `reader_name` before lookup.
/// `selector` resolves the selector patterns the retained authoritative
/// state can answer (`@s`, the known player list for `@a`); returning `None`
/// counts the selector as skipped and presents it as empty text.
pub struct RawTextResolver<'a> {
    pub reader_name: &'a str,
    pub translate: &'a dyn Fn(&str) -> Option<Arc<str>>,
    pub score: &'a dyn Fn(&str, &str) -> Option<i32>,
    pub selector: &'a dyn Fn(&str) -> Option<Arc<str>>,
}

/// The outcome of resolving one document: human text plus counters for every
/// component the lent state could not answer. Nothing in `text` is JSON.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ResolvedRawText {
    pub text: String,
    pub unknown_translations: u32,
    pub unresolved_scores: u32,
    /// Selectors the lent state could not answer. The vanilla server
    /// resolves selectors before sending; the reader (`@s`) and the known
    /// player list (`@a`) resolve from retained state, and anything needing
    /// a live entity query presents as empty text and counts here.
    pub skipped_selectors: u32,
    /// Set when the bounded output budget truncated the resolved text.
    pub truncated: bool,
}

impl RawTextDocument {
    /// Resolves presentable text with a standalone expansion allowance. Chat keeps
    /// [`MAX_RAW_TEXT_OUTPUT_BYTES`]; form builds share a [`FormTextBudget`] instead.
    /// Output and nested arguments share the allowance for this pass.
    /// Components the resolver cannot answer
    /// degrade exactly like the vanilla client: unknown translation keys
    /// present the key itself, unresolvable scores and selectors present as
    /// empty text, and each degradation is counted for diagnostics.
    #[must_use]
    pub fn resolve(&self, resolver: &RawTextResolver<'_>) -> ResolvedRawText {
        let mut remaining = MAX_RAW_TEXT_EXPANSION_BYTES;
        self.resolve_with_budget(resolver, &mut remaining)
    }

    /// Resolves output and nested arguments against the caller's remaining allowance.
    fn resolve_with_budget(
        &self,
        resolver: &RawTextResolver<'_>,
        remaining: &mut usize,
    ) -> ResolvedRawText {
        let mut resolved = ResolvedRawText::default();
        let max_bytes = self.max_output_bytes.min(*remaining);
        for component in self.components.iter() {
            if resolve_component(component, resolver, &mut resolved, 0, max_bytes, remaining) {
                break;
            }
        }
        resolved
    }
}

/// Appends one component and returns whether this output must stop at its retained prefix.
fn resolve_component(
    component: &RawTextComponent,
    resolver: &RawTextResolver<'_>,
    resolved: &mut ResolvedRawText,
    depth: usize,
    max_output_bytes: usize,
    remaining: &mut usize,
) -> bool {
    if *remaining == 0 || resolved.text.len() == max_output_bytes {
        resolved.truncated = true;
        return true;
    }
    if depth > MAX_RAW_TEXT_DEPTH {
        resolved.truncated = true;
        return false;
    }
    match component {
        RawTextComponent::Text(text) => push_bounded(resolved, text, max_output_bytes, remaining),
        RawTextComponent::Sequence(children) => children.iter().any(|child| {
            resolve_component(
                child,
                resolver,
                resolved,
                depth + 1,
                max_output_bytes,
                remaining,
            )
        }),
        RawTextComponent::Selector(selector) => match (resolver.selector)(selector) {
            Some(text) => push_bounded(resolved, &text, max_output_bytes, remaining),
            None => {
                resolved.skipped_selectors = resolved.skipped_selectors.saturating_add(1);
                false
            }
        },
        RawTextComponent::Score { name, objective } => {
            let owner = if name.as_ref() == "*" {
                resolver.reader_name
            } else {
                name.as_ref()
            };
            match (resolver.score)(owner, objective) {
                Some(value) => {
                    push_bounded(resolved, &value.to_string(), max_output_bytes, remaining)
                }
                None => {
                    resolved.unresolved_scores = resolved.unresolved_scores.saturating_add(1);
                    false
                }
            }
        }
        RawTextComponent::Translate { key, with } => {
            let exact = (resolver.translate)(key);
            let marked = exact.is_none()
                && key.contains('%')
                && crate::marked_text_resolves(key, resolver.translate);
            if exact.is_none() && !marked {
                // The vanilla client presents an unknown key verbatim.
                resolved.unknown_translations = resolved.unknown_translations.saturating_add(1);
                return push_bounded(resolved, key, max_output_bytes, remaining);
            }
            // Eager arguments and their formatted result spend the same allowance.
            let arguments: Vec<(String, bool)> = with
                .iter()
                .map(|argument| {
                    let mut nested = ResolvedRawText::default();
                    let mut sealed = resolve_component(
                        argument,
                        resolver,
                        &mut nested,
                        depth + 1,
                        max_output_bytes,
                        remaining,
                    );
                    let parameter_limit = max_output_bytes.min(*remaining);
                    let clipped = Cell::new(false);
                    let translate = |key: &str| {
                        let value = (resolver.translate)(key);
                        clipped.set(
                            value
                                .as_ref()
                                .is_some_and(|value| value.len() > parameter_limit),
                        );
                        value
                    };
                    if parameter_limit != 0
                        && let Cow::Owned(localized) = crate::localize_parameter_prefix(
                            &nested.text,
                            &translate,
                            parameter_limit,
                        )
                    {
                        *remaining -= localized.len();
                        nested.text = localized;
                        nested.truncated |= clipped.get();
                        sealed |= clipped.get();
                    }
                    resolved.unknown_translations = resolved
                        .unknown_translations
                        .saturating_add(nested.unknown_translations);
                    resolved.unresolved_scores = resolved
                        .unresolved_scores
                        .saturating_add(nested.unresolved_scores);
                    resolved.skipped_selectors = resolved
                        .skipped_selectors
                        .saturating_add(nested.skipped_selectors);
                    resolved.truncated |= nested.truncated;
                    (nested.text, sealed)
                })
                .collect();
            let before = resolved.text.len();
            let prefix = TranslationPrefix {
                text: std::mem::take(&mut resolved.text),
                sealed: false,
                max_bytes: max_output_bytes
                    .saturating_add(4)
                    .min(before.saturating_add(*remaining)),
            };
            let argument = |index: usize| {
                arguments
                    .get(index)
                    .map(|(text, sealed)| (text.as_str(), *sealed))
            };
            let marked_truncated = Rc::new(Cell::new(false));
            let mut formatted = match exact.as_deref() {
                Some(template) => {
                    format_translation_chars_into(PlainChars(template.chars()), argument, prefix)
                }
                None => format_translation_chars_into(
                    BoundedTemplate {
                        template: crate::localize_marked_text_chars(key, resolver.translate),
                        remaining: MAX_FORM_TEXT_EXPANSION_BYTES,
                        truncated: Rc::clone(&marked_truncated),
                        probed: false,
                        stopped: false,
                    },
                    argument,
                    prefix,
                ),
            };
            *remaining -= formatted.text.len() - before;
            let end = formatted
                .text
                .floor_char_boundary(max_output_bytes.min(formatted.text.len()));
            let omitted = end < formatted.text.len();
            formatted.text.truncate(end);
            resolved.text = formatted.text;
            let truncated = omitted || formatted.sealed || marked_truncated.get();
            resolved.truncated |= truncated;
            truncated
        }
    }
}

/// A cloneable character source that records whether its own work allowance cut it short.
trait TemplateChars: Iterator<Item = char> + Clone {
    fn stopped_by_allowance(&self) -> bool {
        false
    }
}

#[derive(Clone)]
struct PlainChars<I>(I);

impl<I: Iterator<Item = char>> Iterator for PlainChars<I> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        self.0.next()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl<I: Iterator<Item = char> + Clone> TemplateChars for PlainChars<I> {}

/// Bounds a lazy template to one expansion allowance while reporting omitted scalars.
#[derive(Clone)]
struct BoundedTemplate<I> {
    template: I,
    remaining: usize,
    truncated: Rc<Cell<bool>>,
    probed: bool,
    stopped: bool,
}

impl<I: Iterator<Item = char>> Iterator for BoundedTemplate<I> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        if self.remaining == 0 {
            if !self.probed {
                self.probed = true;
                if self.template.next().is_some() {
                    self.stopped = true;
                    self.truncated.set(true);
                }
            }
            return None;
        }
        let item = self.template.next()?;
        self.remaining -= 1;
        Some(item)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.template.size_hint()
    }
}

impl<I: Iterator<Item = char> + Clone> TemplateChars for BoundedTemplate<I> {
    fn stopped_by_allowance(&self) -> bool {
        self.stopped
    }
}

/// Peeks and replays characters while exposing the source's local exhaustion state.
#[derive(Clone)]
struct Lookahead<I> {
    current: Option<char>,
    chars: I,
}

impl<I: TemplateChars> Lookahead<I> {
    fn new(chars: I) -> Self {
        Self {
            current: None,
            chars,
        }
    }

    fn peek(&mut self) -> Option<char> {
        if self.current.is_none() {
            self.current = self.chars.next();
        }
        self.current
    }

    fn stopped_by_allowance(&self) -> bool {
        self.chars.stopped_by_allowance()
    }

    fn next_if_eq(&mut self, expected: char) -> Option<char> {
        (self.peek() == Some(expected))
            .then(|| self.next())
            .flatten()
    }

    fn next_if(&mut self, predicate: impl FnOnce(char) -> bool) -> Option<char> {
        self.peek().filter(|ch| predicate(*ch))?;
        self.next()
    }
}

impl<I: TemplateChars> Iterator for Lookahead<I> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        self.current.take().or_else(|| self.chars.next())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let (lower, upper) = self.chars.size_hint();
        let extra = usize::from(self.current.is_some());
        (
            lower.saturating_add(extra),
            upper.map(|upper| upper.saturating_add(extra)),
        )
    }
}

/// Substitutes `%s`/`%d` sequentially, then indexes `%1` / `%1$s` into the
/// remaining arguments by position. The fixed-precision `%.Nf` form also
/// consumes one sequential argument. `%%` escapes a percent sign. Missing
/// positions keep their number and nonnumeric floats stay literal. Output is
/// bounded by [`MAX_RAW_TEXT_OUTPUT_BYTES`].
pub fn format_translation(template: &str, arguments: &[String]) -> String {
    format_translation_chars(template.chars(), arguments)
}

/// Formats a lazy template with the same substitutions and output budget as [`format_translation`].
/// A numbered token needs a replayable iterator to count subsequent sequential arguments.
/// Streams without an upper bound spend at most one expansion allowance of input scalars
/// per pass, even if every substitution is empty.
pub fn format_translation_chars(
    template: impl Iterator<Item = char> + Clone,
    arguments: &[String],
) -> String {
    let (lower, upper) = template.size_hint();
    let prefix = TranslationPrefix::new(lower, MAX_FORMATTED_PREFIX_BYTES);
    format_translation_chars_into(
        PlainChars(template.take(upper.unwrap_or(MAX_RAW_TEXT_EXPANSION_BYTES))),
        |index| arguments.get(index).map(|text| (text.as_str(), false)),
        prefix,
    )
    .text
}

#[derive(Clone, Copy)]
enum Token {
    Literal(char),
    Sequential(Option<usize>),
    Positional(char),
}

/// Reads one formatting token. Invalid precision specifiers stay literal.
fn next_token<I: TemplateChars>(chars: &mut Lookahead<I>) -> Option<Token> {
    let ch = chars.next()?;
    if ch != '%' {
        return Some(Token::Literal(ch));
    }
    let token = match chars.peek() {
        Some('%') => {
            chars.next();
            Token::Literal('%')
        }
        Some('s' | 'd') => {
            chars.next();
            Token::Sequential(None)
        }
        Some('.') => {
            let mut lookahead = chars.clone();
            lookahead.next();
            let precision = lookahead.next();
            let format = lookahead.next();
            if let (Some(precision @ '0'..='9'), Some('f')) = (precision, format) {
                *chars = lookahead;
                Token::Sequential(Some(precision as usize - '0' as usize))
            } else if lookahead.stopped_by_allowance() {
                return None;
            } else {
                Token::Literal('%')
            }
        }
        Some(digit @ '1'..='9') => {
            chars.next();
            if chars.next_if_eq('$').is_some() {
                chars.next_if(|ch| matches!(ch, 's' | 'd'));
            }
            Token::Positional(digit)
        }
        None if chars.stopped_by_allowance() => return None,
        _ => Token::Literal('%'),
    };
    Some(token)
}

/// Counts the arguments still reserved by sequential tokens, even after a numbered token.
/// Stop once no arguments remain or the shortest possible output fills the budget.
fn positional_start<'a, I: TemplateChars>(
    first: char,
    mut chars: Lookahead<I>,
    mut base: usize,
    mut bytes: usize,
    argument: &impl Fn(usize) -> Option<(&'a str, bool)>,
) -> usize {
    // Later sequential tokens can only move a position to the right. Beyond
    // the last empty argument even a missing position emits at least one byte.
    let last_empty = (base..)
        .map_while(|i| argument(i).map(|(value, _)| (i, value)))
        .filter_map(|(i, value)| value.is_empty().then_some(i))
        .last();
    let mut tokens = std::iter::once(Token::Positional(first))
        .chain(std::iter::from_fn(|| next_token(&mut chars)));
    while bytes != 0 && argument(base).is_some() {
        match tokens.next() {
            Some(Token::Sequential(_)) => base += 1,
            Some(Token::Literal(ch)) => bytes = bytes.saturating_sub(ch.len_utf8()),
            Some(Token::Positional(digit)) => {
                let index = base + (digit as usize - '1' as usize);
                if last_empty.is_none_or(|last| index > last) {
                    bytes -= 1;
                }
            }
            None => break,
        }
    }
    base
}

/// Appends substitutions to the supplied UTF-8 prefix within its byte budget.
fn format_translation_chars_into<'a>(
    template: impl TemplateChars,
    argument: impl Fn(usize) -> Option<(&'a str, bool)>,
    mut output: TranslationPrefix,
) -> TranslationPrefix {
    let max_bytes = output.max_bytes;
    let mut sequential = 0usize;
    let mut positional_base = None;
    let mut chars = Lookahead::new(template);
    while !output.sealed && output.text.len() < max_bytes {
        match next_token(&mut chars) {
            None => break,
            Some(Token::Literal(ch)) => output.push(ch),
            Some(Token::Sequential(precision)) => {
                if let Some((value, sealed)) = argument(sequential) {
                    if let Some(precision) = precision
                        && let Ok(value) = value.trim().parse::<f64>()
                        && value.is_finite()
                    {
                        use std::fmt::Write as _;
                        let mut number = FixedFloatText::default();
                        write!(&mut number, "{value:.precision$}")
                            .expect("finite f64 with precision 0..9 fits the fixed buffer");
                        output.push_str(number.as_str());
                    } else {
                        output.push_str(value);
                        output.sealed |= sealed;
                    }
                }
                sequential += 1;
            }
            Some(Token::Positional(digit)) => {
                let base = *positional_base.get_or_insert_with(|| {
                    positional_start(
                        digit,
                        chars.clone(),
                        sequential,
                        max_bytes - output.text.len(),
                        &argument,
                    )
                });
                let index = base + (digit as usize - '1' as usize);
                if let Some((argument, sealed)) = argument(index) {
                    output.push_str(argument);
                    output.sealed |= sealed;
                } else {
                    output.push('%');
                    output.push(digit);
                }
            }
        }
    }
    output.sealed |= output.text.len() == max_bytes && chars.size_hint().1 != Some(0);
    output
}

/// Parses chat structured text with its input, component and output budgets.
pub fn parse_raw_text(value: &str) -> Result<Arc<RawTextDocument>, UiPacketError> {
    if value.len() > MAX_RAW_TEXT_INPUT_BYTES {
        return Err(UiPacketError::RawTextInputTooLarge {
            bytes: value.len(),
            max: MAX_RAW_TEXT_INPUT_BYTES,
        });
    }
    parse_document(value, MAX_RAW_TEXT_OUTPUT_BYTES)
}

/// Parses form display text after the outer form admission has bounded its input.
pub(crate) fn parse_form_raw_text(value: &str) -> Result<Arc<RawTextDocument>, UiPacketError> {
    parse_document(value, usize::MAX)
}

/// Parses NPC display text, whose input is already bounded to one UI text field.
/// Every component and node costs at least one JSON byte, so the field length
/// bounds both counts and the form budget never rejects admitted dialogue text.
pub(crate) fn parse_npc_raw_text(value: &str) -> Result<Arc<RawTextDocument>, UiPacketError> {
    let limit = value.len().max(MAX_RAW_TEXT_NODES);
    parse_document_with_limits(value, usize::MAX, limit, limit)
}

/// Shares component validation while keeping each document's display byte policy.
fn parse_document(
    value: &str,
    max_output_bytes: usize,
) -> Result<Arc<RawTextDocument>, UiPacketError> {
    parse_document_with_limits(
        value,
        max_output_bytes,
        MAX_RAW_TEXT_NODES,
        MAX_RAW_TEXT_COMPONENTS,
    )
}

fn parse_document_with_limits(
    value: &str,
    max_output_bytes: usize,
    max_nodes: usize,
    max_components: usize,
) -> Result<Arc<RawTextDocument>, UiPacketError> {
    let wire =
        serde_json::from_str::<WireDocument>(value).map_err(|_| UiPacketError::InvalidRawText)?;
    let mut budget = ParseBudget {
        max_output_bytes,
        max_nodes,
        max_components,
        ..Default::default()
    };
    let components = convert_document(wire, 1, true, true, &mut budget)?;
    Ok(Arc::new(RawTextDocument {
        components: Arc::from(components),
        max_output_bytes,
        literal_text: Arc::from(budget.output),
        resolution: if budget.has_unresolved_components {
            RawTextResolution::RequiresResolver
        } else {
            RawTextResolution::LiteralOnly
        },
    }))
}

pub(crate) fn parse_raw_text_envelope(
    value: &str,
) -> Result<Option<Arc<RawTextDocument>>, UiPacketError> {
    parse_text_envelope(value, parse_raw_text)
}

/// NPC display text scales its parse allowance to the field's bounded input.
pub(crate) fn parse_npc_raw_text_envelope(
    value: &str,
) -> Result<Option<Arc<RawTextDocument>>, UiPacketError> {
    parse_text_envelope(value, parse_npc_raw_text)
}

fn parse_text_envelope(
    value: &str,
    parse: fn(&str) -> Result<Arc<RawTextDocument>, UiPacketError>,
) -> Result<Option<Arc<RawTextDocument>>, UiPacketError> {
    // Rawtext probing has its own input budget. Larger admitted Text messages stay literal
    // here instead of entering another semantic JSON pass.
    if value.len() > MAX_RAW_TEXT_INPUT_BYTES || !starts_with_json_object(value) {
        return Ok(None);
    }

    let has_raw_text_member = Cell::new(false);
    let mut deserializer = serde_json::Deserializer::from_str(value);
    let probe_result = RawTextEnvelopeProbe {
        has_raw_text_member: &has_raw_text_member,
    }
    .deserialize(&mut deserializer)
    .and_then(|()| deserializer.end());

    let has_raw_text_intent = has_raw_text_member.get()
        || (probe_result.is_err() && has_top_level_raw_text_member_fallback(value));
    if has_raw_text_intent {
        // Reparse with the strict schema so duplicate/unknown members, malformed values,
        // and all rawtext resource limits fail closed instead of becoming visible JSON.
        return parse(value).map(Some);
    }

    // Malformed JSON without a semantically decoded top-level `rawtext` member is still
    // ordinary user/server text and must be preserved byte-for-byte.
    Ok(None)
}

fn starts_with_json_object(value: &str) -> bool {
    value
        .bytes()
        .find(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        == Some(b'{')
}

/// Recovers top-level member boundaries after the semantic probe stops on malformed input.
///
/// This is deliberately not a permissive JSON parser. It only decodes strings in object-key
/// position and structurally skips preceding values. The packet byte limit bounds its scan and
/// nesting stack; unterminated strings or mismatched containers stop classification.
fn has_top_level_raw_text_member_fallback(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(mut cursor) = bytes.iter().position(|byte| !is_json_whitespace(*byte)) else {
        return false;
    };
    if bytes[cursor] != b'{' {
        return false;
    }
    cursor += 1;

    loop {
        skip_json_whitespace(bytes, &mut cursor);
        if cursor >= bytes.len() || bytes[cursor] == b'}' || bytes[cursor] != b'"' {
            return false;
        }

        let key_start = cursor;
        let Some(key_end) = json_string_end(bytes, key_start) else {
            return false;
        };
        cursor = key_end;
        skip_json_whitespace(bytes, &mut cursor);
        if cursor >= bytes.len() || bytes[cursor] != b':' {
            return false;
        }

        let is_raw_text_key = serde_json::from_str::<String>(&value[key_start..key_end])
            .is_ok_and(|key| key == "rawtext");
        if is_raw_text_key {
            return true;
        }

        cursor += 1;
        let Some((boundary, delimiter)) = top_level_member_boundary(bytes, cursor) else {
            return false;
        };
        if delimiter == b'}' {
            return false;
        }
        cursor = boundary + 1;
    }
}

fn top_level_member_boundary(bytes: &[u8], mut cursor: usize) -> Option<(usize, u8)> {
    let mut closing_delimiters = Vec::new();
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'"' => cursor = json_string_end(bytes, cursor)?,
            b'{' => {
                closing_delimiters.push(b'}');
                cursor += 1;
            }
            b'[' => {
                closing_delimiters.push(b']');
                cursor += 1;
            }
            b'}' | b']' if closing_delimiters.last() == Some(&bytes[cursor]) => {
                closing_delimiters.pop();
                cursor += 1;
            }
            b',' | b'}' if closing_delimiters.is_empty() => {
                return Some((cursor, bytes[cursor]));
            }
            b'}' | b']' => return None,
            _ => cursor += 1,
        }
    }
    None
}

fn json_string_end(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'"') {
        return None;
    }
    let mut cursor = start + 1;
    while cursor < bytes.len() {
        match bytes[cursor] {
            b'"' => return Some(cursor + 1),
            b'\\' => cursor = cursor.checked_add(2)?,
            0x00..=0x1f => return None,
            _ => cursor += 1,
        }
    }
    None
}

fn skip_json_whitespace(bytes: &[u8], cursor: &mut usize) {
    while bytes
        .get(*cursor)
        .is_some_and(|byte| is_json_whitespace(*byte))
    {
        *cursor += 1;
    }
}

fn is_json_whitespace(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

struct RawTextEnvelopeProbe<'a> {
    has_raw_text_member: &'a Cell<bool>,
}

impl<'de> DeserializeSeed<'de> for RawTextEnvelopeProbe<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(self)
    }
}

impl<'de> Visitor<'de> for RawTextEnvelopeProbe<'_> {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("a top-level JSON object")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        while let Some(key) = map.next_key::<String>()? {
            if key == "rawtext" {
                self.has_raw_text_member.set(true);
            }
            map.next_value::<IgnoredAny>()?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct ParseBudget {
    nodes: usize,
    components: usize,
    output: String,
    has_unresolved_components: bool,
    max_output_bytes: usize,
    max_nodes: usize,
    max_components: usize,
}

impl ParseBudget {
    fn node(&mut self) -> Result<(), UiPacketError> {
        self.nodes = self.nodes.saturating_add(1);
        let max = self.max_nodes.max(MAX_RAW_TEXT_NODES);
        if self.nodes > max {
            return Err(UiPacketError::RawTextNodeLimitExceeded {
                count: self.nodes,
                max,
            });
        }
        Ok(())
    }

    fn component(&mut self) -> Result<(), UiPacketError> {
        self.components = self.components.saturating_add(1);
        let max = self.max_components.max(MAX_RAW_TEXT_COMPONENTS);
        if self.components > max {
            return Err(UiPacketError::RawTextComponentLimitExceeded {
                count: self.components,
                max,
            });
        }
        Ok(())
    }

    fn append(&mut self, value: &str) -> Result<(), UiPacketError> {
        let bytes = self.output.len().saturating_add(value.len());
        if bytes > self.max_output_bytes {
            return Err(UiPacketError::RawTextOutputTooLarge {
                bytes,
                max: self.max_output_bytes,
            });
        }
        self.output.push_str(value);
        Ok(())
    }
}

fn convert_document(
    wire: WireDocument,
    depth: usize,
    emit_literal: bool,
    count_object: bool,
    budget: &mut ParseBudget,
) -> Result<Vec<RawTextComponent>, UiPacketError> {
    if depth > MAX_RAW_TEXT_DEPTH {
        return Err(UiPacketError::RawTextDepthExceeded {
            depth,
            max: MAX_RAW_TEXT_DEPTH,
        });
    }
    if count_object {
        budget.node()?;
    }
    budget.node()?;
    wire.rawtext
        .into_iter()
        .map(|component| convert_component(component, depth, emit_literal, budget))
        .collect()
}

fn convert_component(
    wire: WireComponent,
    depth: usize,
    emit_literal: bool,
    budget: &mut ParseBudget,
) -> Result<RawTextComponent, UiPacketError> {
    budget.component()?;
    budget.node()?;
    match wire {
        WireComponent::Text(WireText { text }) => {
            budget.node()?;
            if emit_literal {
                budget.append(&text)?;
            }
            Ok(RawTextComponent::Text(Arc::from(text)))
        }
        WireComponent::Translate(WireTranslate { translate, with }) => {
            budget.has_unresolved_components = true;
            budget.node()?;
            let with = convert_with(with, depth.saturating_add(1), budget)?;
            Ok(RawTextComponent::Translate {
                key: Arc::from(translate),
                with: Arc::from(with),
            })
        }
        WireComponent::Score(WireScoreComponent { score }) => {
            budget.has_unresolved_components = true;
            budget.node()?;
            budget.node()?;
            budget.node()?;
            Ok(RawTextComponent::Score {
                name: Arc::from(score.name),
                objective: Arc::from(score.objective),
            })
        }
        WireComponent::Selector(WireSelector { selector }) => {
            budget.has_unresolved_components = true;
            budget.node()?;
            Ok(RawTextComponent::Selector(Arc::from(selector)))
        }
        WireComponent::Sequence(document) => {
            Ok(RawTextComponent::Sequence(Arc::from(convert_document(
                document,
                depth.saturating_add(1),
                emit_literal,
                false,
                budget,
            )?)))
        }
    }
}

fn convert_with(
    wire: Option<WireWith>,
    depth: usize,
    budget: &mut ParseBudget,
) -> Result<Vec<RawTextComponent>, UiPacketError> {
    let Some(wire) = wire else {
        return Ok(Vec::new());
    };
    if depth > MAX_RAW_TEXT_DEPTH {
        return Err(UiPacketError::RawTextDepthExceeded {
            depth,
            max: MAX_RAW_TEXT_DEPTH,
        });
    }
    match wire {
        WireWith::List(arguments) => {
            budget.node()?;
            arguments
                .into_iter()
                .map(|argument| match argument {
                    WireArgument::Text(value) => {
                        budget.component()?;
                        budget.node()?;
                        Ok(RawTextComponent::Text(Arc::from(value)))
                    }
                    WireArgument::Component(component) => {
                        convert_component(component, depth, false, budget)
                    }
                })
                .collect()
        }
        // A `with` document contributes one placeholder argument per child
        // component, exactly like the list form; wrapping the children in a
        // single sequence would collapse them into `%1` alone.
        WireWith::Document(document) => convert_document(document, depth, false, true, budget),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireDocument {
    rawtext: Vec<WireComponent>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireComponent {
    Text(WireText),
    Translate(WireTranslate),
    Score(WireScoreComponent),
    Selector(WireSelector),
    Sequence(WireDocument),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireText {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireTranslate {
    translate: String,
    #[serde(default, deserialize_with = "deserialize_optional_with")]
    with: Option<WireWith>,
}

fn deserialize_optional_with<'de, D>(deserializer: D) -> Result<Option<WireWith>, D::Error>
where
    D: Deserializer<'de>,
{
    WireWith::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireWith {
    List(Vec<WireArgument>),
    Document(WireDocument),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireArgument {
    Text(String),
    Component(WireComponent),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireScoreComponent {
    score: WireScore,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireScore {
    name: String,
    objective: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSelector {
    selector: String,
}

#[cfg(test)]
mod formatting_tests;
