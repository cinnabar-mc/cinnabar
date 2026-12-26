//! Contextual shaping for cursive scripts onto the atlas's presentation-form
//! glyphs. Arabic letters map to their isolated, final, initial or medial
//! form from [`shaping_table`], which is generated from UnicodeData.txt and
//! DerivedJoiningType.txt (Unicode 18.0.0): joining types come from the
//! derived file, and each letter's forms are the UnicodeData entries named
//! after it plus ` ISOLATED/FINAL/INITIAL/MEDIAL FORM`. Lam-alef mandatory
//! ligatures come from the `ARABIC LIGATURE LAM WITH ALEF` names.
//!
//! A substituted form is used only when the font chain can resolve it, so
//! faces that map the base letters but not the forms keep their old output.
//! Marks and digits keep their own glyphs; layout centres an Arabic mark over
//! its letter because the atlas carries no font positioning data. The harakat
//! rows (U+064B..=U+0652) stay out of the letter-forms table so they never
//! take a presentation form.

use std::cmp::Ordering;

use assets::CompiledFontCatalog;

use super::TextStyle;
use super::shaping_table::{JOINING_RANGES, LAM_ALEF, LETTER_FORMS};

// Joining_Type codes emitted by the table generator.
const JOIN_NON: u8 = 0;
const JOIN_RIGHT: u8 = 1;
const JOIN_DUAL: u8 = 2;
const JOIN_CAUSE: u8 = 3;
const JOIN_TRANSPARENT: u8 = 4;
const JOIN_LEFT: u8 = 5;

/// The contextual form slot in a letter's `[isolated, final, initial, medial]` row.
const FORM_ISOLATED: usize = 0;
const FORM_FINAL: usize = 1;
const FORM_INITIAL: usize = 2;
const FORM_MEDIAL: usize = 3;

/// A letter's presentation forms, or `None` for characters that never shape.
fn letter_forms(codepoint: char) -> Option<&'static [u32; 4]> {
    let cp = u32::from(codepoint);
    LETTER_FORMS
        .binary_search_by(|&(base, _)| {
            if cp < base {
                Ordering::Greater
            } else if cp > base {
                Ordering::Less
            } else {
                Ordering::Equal
            }
        })
        .ok()
        .map(|index| &LETTER_FORMS[index].1)
}

/// The char's Joining_Type; unlisted characters do not join.
fn joining_type(codepoint: char) -> u8 {
    let cp = u32::from(codepoint);
    // Ranges are sorted by `lo`; the candidate is the last one starting at or
    // before `cp`.
    let index = JOINING_RANGES.partition_point(|&(lo, _, _)| lo <= cp);
    index
        .checked_sub(1)
        .and_then(|index| JOINING_RANGES.get(index))
        .filter(|&&(_, hi, _)| cp <= hi)
        .map_or(JOIN_NON, |&(_, _, typ)| typ)
}

/// Whether `codepoint` is an Arabic-block mark (Unicode 18.0.0 Mn) drawn over the letter before
/// it. Other scripts' marks keep their own advance.
pub(super) fn is_arabic_mark(codepoint: char) -> bool {
    matches!(
        u32::from(codepoint),
        0x0610..=0x061A
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0x0897..=0x089F
            | 0x08CA..=0x08E1
            | 0x08E3..=0x08FF
            | 0x10ECB..=0x10ECF
            | 0x10EF0..=0x10EFF
    )
}

/// Whether `form` is a lam-alef ligature glyph, which draws two characters.
pub(super) fn is_lam_alef(form: char) -> bool {
    LAM_ALEF
        .iter()
        .any(|(_, forms)| forms.contains(&u32::from(form)))
}

/// Whether `typ` joins to the preceding character.
fn joins_back(typ: u8) -> bool {
    matches!(typ, JOIN_RIGHT | JOIN_DUAL | JOIN_CAUSE)
}

/// Whether `typ` joins to the following character.
fn joins_forward(typ: u8) -> bool {
    matches!(typ, JOIN_DUAL | JOIN_CAUSE | JOIN_LEFT)
}

/// The character stream and its joining context for one shaping pass.
struct Context<'a> {
    chars: &'a [char],
    types: &'a [u8],
    /// Sorted character indices before which a line wrap broke the text; no
    /// letter joins across one of these boundaries.
    breaks: &'a [usize],
}

impl Context<'_> {
    /// The first non-transparent character index from `from` stepping `step`,
    /// skipping Joining_Type T characters such as harakat and tatweel marks
    /// and stopping at wrap breaks.
    fn neighbor(&self, from: usize, step: isize) -> Option<usize> {
        let mut at = from as isize + step;
        while at >= 0 && (at as usize) < self.chars.len() {
            let index = at as usize;
            // Moving into `index` crosses the boundary before it going forward,
            // or the boundary before `index + 1` going backward.
            let crossed = if step > 0 { index } else { index + 1 };
            if self.breaks.binary_search(&crossed).is_ok() {
                return None;
            }
            if self.types[index] != JOIN_TRANSPARENT {
                return Some(index);
            }
            at += step;
        }
        None
    }

    /// Whether the character at `index` connects to the previous letter.
    fn joins_prev(&self, index: usize) -> bool {
        joins_back(self.types[index])
            && self
                .neighbor(index, -1)
                .is_some_and(|prev| joins_forward(self.types[prev]))
    }

    /// Whether the character at `index` connects to the next letter.
    fn joins_next(&self, index: usize) -> bool {
        joins_forward(self.types[index])
            && self
                .neighbor(index, 1)
                .is_some_and(|next| joins_back(self.types[next]))
    }

    /// The lam-alef ligature following a lam at `index`: the next non-transparent
    /// letter's index and its `[isolated, final]` forms, when it is an alef
    /// variant that has one.
    fn lam_alef_follow(&self, index: usize) -> Option<(usize, [u32; 2])> {
        let next = self.neighbor(index, 1)?;
        if !joins_back(self.types[next]) {
            return None;
        }
        LAM_ALEF
            .binary_search_by_key(&u32::from(self.chars[next]), |&(follow, _)| follow)
            .ok()
            .map(|at| (next, LAM_ALEF[at].1))
    }
}

/// The presentation-form codepoint when the font chain resolves it.
fn resolvable(font: &CompiledFontCatalog, codepoint: u32) -> Option<char> {
    let character = char::from_u32(codepoint)?;
    font.glyph_source(character).map(|_| character)
}

/// Replaces each cursive letter with its contextual presentation form.
///
/// `styles` parallels `characters` and `breaks` lists the sorted character
/// indices at which an emergency line wrap split a join run; both stay empty
/// for text without formatting codes or mid-word wraps.
///
/// Returns `None` when no character can shape, so callers keep the plain
/// path. Otherwise the result parallels `characters`: `Some` is the glyph
/// lookup codepoint (the original character when unshaped) and `None` marks a
/// character consumed into a ligature, which emits no glyph.
pub(super) fn shape_characters(
    characters: &[char],
    styles: &[TextStyle],
    font: &CompiledFontCatalog,
    breaks: &[usize],
) -> Option<Vec<Option<char>>> {
    if !characters.iter().any(|&c| letter_forms(c).is_some()) {
        return None;
    }
    debug_assert_eq!(characters.len(), styles.len());
    let types: Vec<u8> = characters.iter().map(|&c| joining_type(c)).collect();
    let context = Context {
        chars: characters,
        types: &types,
        breaks,
    };
    let mut shaped: Vec<Option<char>> = characters.iter().map(|&c| Some(c)).collect();
    let mut consumed = vec![false; characters.len()];
    for index in 0..characters.len() {
        if consumed[index] || types[index] == JOIN_TRANSPARENT {
            continue;
        }
        // Lam-alef is a mandatory ligature: it replaces the pair before the
        // lam's own contextual form is considered. It never forms across a
        // style change (the ligature has one color), around anything but marks
        // drawn over the lam (one glyph cannot surround another's cell), or
        // when the alef variant joins onward — U+0649 is dual-joining, so
        // ل + ى + letter stays cursive instead of ligating.
        if characters[index] == '\u{0644}'
            && context.joins_next(index)
            && let Some((follow, forms)) = context.lam_alef_follow(index)
            && !context.joins_next(follow)
            && styles[index..=follow]
                .iter()
                .all(|&style| style == styles[index])
            && characters[index + 1..follow]
                .iter()
                .all(|&mark| is_arabic_mark(mark) && font.glyph_source(mark).is_some())
        {
            let slot = usize::from(context.joins_prev(index));
            if let Some(ligature) = resolvable(font, forms[slot]) {
                shaped[index] = Some(ligature);
                shaped[follow] = None;
                consumed[follow] = true;
                continue;
            }
        }
        let Some(forms) = letter_forms(characters[index]) else {
            continue;
        };
        let slot = match (context.joins_prev(index), context.joins_next(index)) {
            (true, true) => FORM_MEDIAL,
            (true, false) => FORM_FINAL,
            (false, true) => FORM_INITIAL,
            (false, false) => FORM_ISOLATED,
        };
        if let Some(form) = resolvable(font, forms[slot]) {
            shaped[index] = Some(form);
        }
    }
    Some(shaped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context<'a>(chars: &'a [char], types: &'a [u8]) -> Context<'a> {
        Context {
            chars,
            types,
            breaks: &[],
        }
    }

    #[test]
    fn isolated_and_joined_forms_follow_neighbours() {
        // beh(0628) dal(062F): beh joins forward, dal joins back only.
        let chars: Vec<char> = "بد".chars().collect();
        let types: Vec<u8> = chars.iter().map(|&c| joining_type(c)).collect();
        let context = context(&chars, &types);
        assert!(context.joins_next(0));
        assert!(!context.joins_next(1));
        assert!(context.joins_prev(1));
        assert!(!context.joins_prev(0));
    }

    #[test]
    fn transparent_marks_do_not_break_joining() {
        // beh + fatha + beh: the mark is transparent to the join context.
        let chars: Vec<char> = "ب\u{64e}ب".chars().collect();
        let types: Vec<u8> = chars.iter().map(|&c| joining_type(c)).collect();
        assert_eq!(types[1], JOIN_TRANSPARENT);
        let context = context(&chars, &types);
        assert!(context.joins_next(0));
        assert!(context.joins_prev(2));
    }

    #[test]
    fn only_arabic_marks_attach() {
        for mark in ['\u{64b}', '\u{651}', '\u{670}', '\u{8f0}'] {
            assert!(is_arabic_mark(mark), "{mark:?}");
        }
        // Latin, Hebrew, Devanagari and Thai marks, an Arabic letter and a digit.
        for other in [
            '\u{301}', '\u{5b8}', '\u{900}', '\u{94d}', '\u{e34}', 'ب', '\u{661}',
        ] {
            assert!(!is_arabic_mark(other), "{other:?}");
        }
    }

    #[test]
    fn non_joining_characters_break_the_run() {
        // hamza(0621, non-joining) between two behs.
        let chars: Vec<char> = "بءب".chars().collect();
        let types: Vec<u8> = chars.iter().map(|&c| joining_type(c)).collect();
        let context = context(&chars, &types);
        assert!(!context.joins_next(0));
        assert!(!context.joins_prev(2));
    }

    #[test]
    fn wrap_breaks_stop_joining() {
        // beh + beh split across an emergency wrap: neither joins the other.
        let chars: Vec<char> = "بب".chars().collect();
        let types: Vec<u8> = chars.iter().map(|&c| joining_type(c)).collect();
        let context = Context {
            chars: &chars,
            types: &types,
            breaks: &[1],
        };
        assert!(!context.joins_next(0));
        assert!(!context.joins_prev(1));
    }
}
