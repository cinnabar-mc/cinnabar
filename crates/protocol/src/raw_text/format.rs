//! Streaming `%`-substitution formatting for rawtext translation templates.

use std::{cell::Cell, rc::Rc};

use super::fixed_float::FixedFloatText;
#[cfg(test)]
use super::fixed_float::MAX_FIXED_FLOAT_BYTES;
use super::{MAX_RAW_TEXT_EXPANSION_BYTES, MAX_RAW_TEXT_OUTPUT_BYTES, budget::TranslationPrefix};

// One extra scalar preserves the existing parent's exact truncation decision.
const MAX_FORMATTED_PREFIX_BYTES: usize = MAX_RAW_TEXT_OUTPUT_BYTES + 4;

/// A cloneable character source that records whether its own work allowance cut it short.
pub(super) trait TemplateChars: Iterator<Item = char> + Clone {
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

pub(super) fn plain_chars<I: Iterator<Item = char> + Clone>(chars: I) -> impl TemplateChars {
    PlainChars(chars)
}

/// Bounds a lazy template to one expansion allowance while reporting omitted scalars.
#[derive(Clone)]
pub(super) struct BoundedTemplate<I> {
    template: I,
    remaining: usize,
    truncated: Rc<Cell<bool>>,
    probed: bool,
    stopped: bool,
}

impl<I> BoundedTemplate<I> {
    pub(super) fn new(template: I, remaining: usize, truncated: Rc<Cell<bool>>) -> Self {
        Self {
            template,
            remaining,
            truncated,
            probed: false,
            stopped: false,
        }
    }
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
    eof: bool,
    chars: I,
}

impl<I: TemplateChars> Lookahead<I> {
    fn new(chars: I) -> Self {
        Self {
            current: None,
            eof: false,
            chars,
        }
    }

    fn peek(&mut self) -> Option<char> {
        if !self.eof && self.current.is_none() {
            self.current = self.chars.next();
            self.eof = self.current.is_none();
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
        if let Some(ch) = self.current.take() {
            return Some(ch);
        }
        if self.eof {
            return None;
        }
        let next = self.chars.next();
        self.eof = next.is_none();
        next
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        if self.eof {
            return (0, Some(0));
        }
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
) -> (usize, bool) {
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
    drop(tokens);
    (base, !chars.stopped_by_allowance())
}

/// Appends substitutions to the supplied UTF-8 prefix within its byte budget.
pub(super) fn format_translation_chars_into<'a>(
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
                let (base, complete) = match positional_base {
                    Some(state) => state,
                    None => {
                        let state = positional_start(
                            digit,
                            chars.clone(),
                            sequential,
                            max_bytes - output.text.len(),
                            &argument,
                        );
                        positional_base = Some(state);
                        state
                    }
                };
                if !complete {
                    break;
                }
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

#[cfg(test)]
mod formatting_tests;
