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
//! Marks and digits keep their own glyphs; combining-mark attachment needs
//! font positioning data the atlas does not carry.

use std::cmp::Ordering;

use assets::CompiledFontCatalog;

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

/// Whether `typ` joins to the preceding character.
fn joins_back(typ: u8) -> bool {
    matches!(typ, JOIN_RIGHT | JOIN_DUAL | JOIN_CAUSE)
}

/// Whether `typ` joins to the following character.
fn joins_forward(typ: u8) -> bool {
    matches!(typ, JOIN_DUAL | JOIN_CAUSE | JOIN_LEFT)
}

/// The first non-transparent character index from `from` stepping `step`,
/// skipping Joining_Type T characters such as harakat and tatweel marks.
fn neighbor(chars: &[char], types: &[u8], from: usize, step: isize) -> Option<usize> {
    let mut index = from as isize + step;
    while index >= 0 && (index as usize) < chars.len() {
        if types[index as usize] != JOIN_TRANSPARENT {
            return Some(index as usize);
        }
        index += step;
    }
    None
}

/// Whether the character at `index` connects to the previous letter.
fn joins_prev(chars: &[char], types: &[u8], index: usize) -> bool {
    joins_back(types[index])
        && neighbor(chars, types, index, -1).is_some_and(|prev| joins_forward(types[prev]))
}

/// Whether the character at `index` connects to the next letter.
fn joins_next(chars: &[char], types: &[u8], index: usize) -> bool {
    joins_forward(types[index])
        && neighbor(chars, types, index, 1).is_some_and(|next| joins_back(types[next]))
}

/// The lam-alef ligature following a lam at `index`: the next non-transparent
/// letter's index and its `[isolated, final]` forms, when it is an alef
/// variant that has one.
fn lam_alef_follow(chars: &[char], types: &[u8], index: usize) -> Option<(usize, [u32; 2])> {
    let next = neighbor(chars, types, index, 1)?;
    if !joins_back(types[next]) {
        return None;
    }
    LAM_ALEF
        .binary_search_by_key(&u32::from(chars[next]), |&(follow, _)| follow)
        .ok()
        .map(|at| (next, LAM_ALEF[at].1))
}

/// The presentation-form codepoint when the font chain resolves it.
fn resolvable(font: &CompiledFontCatalog, codepoint: u32) -> Option<char> {
    let character = char::from_u32(codepoint)?;
    font.glyph_source(character).map(|_| character)
}

/// Replaces each cursive letter with its contextual presentation form.
///
/// Returns `None` when no character can shape, so callers keep the plain
/// path. Otherwise the result parallels `characters`: `Some` is the glyph
/// lookup codepoint (the original character when unshaped) and `None` marks a
/// character consumed into a ligature, which emits no glyph.
pub(super) fn shape_characters(
    characters: &[char],
    font: &CompiledFontCatalog,
) -> Option<Vec<Option<char>>> {
    if !characters.iter().any(|&c| letter_forms(c).is_some()) {
        return None;
    }
    let types: Vec<u8> = characters.iter().map(|&c| joining_type(c)).collect();
    let mut shaped: Vec<Option<char>> = characters.iter().map(|&c| Some(c)).collect();
    let mut consumed = vec![false; characters.len()];
    for index in 0..characters.len() {
        if consumed[index] {
            continue;
        }
        // Lam-alef is a mandatory ligature: it replaces the pair before the
        // lam's own contextual form is considered.
        if characters[index] == '\u{0644}'
            && joins_next(&characters, &types, index)
            && let Some((follow, forms)) = lam_alef_follow(&characters, &types, index)
        {
            let slot = usize::from(joins_prev(&characters, &types, index));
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
        let slot = match (
            joins_prev(&characters, &types, index),
            joins_next(&characters, &types, index),
        ) {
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

    #[test]
    fn isolated_and_joined_forms_follow_neighbours() {
        // beh(0628) dal(062F): beh joins forward, dal joins back only.
        let chars: Vec<char> = "بد".chars().collect();
        let types: Vec<u8> = chars.iter().map(|&c| joining_type(c)).collect();
        assert!(joins_next(&chars, &types, 0));
        assert!(!joins_next(&chars, &types, 1));
        assert!(joins_prev(&chars, &types, 1));
        assert!(!joins_prev(&chars, &types, 0));
    }

    #[test]
    fn transparent_marks_do_not_break_joining() {
        // beh + fatha + beh: the mark is transparent to the join context.
        let chars: Vec<char> = "ب\u{64e}ب".chars().collect();
        let types: Vec<u8> = chars.iter().map(|&c| joining_type(c)).collect();
        assert_eq!(types[1], JOIN_TRANSPARENT);
        assert!(joins_next(&chars, &types, 0));
        assert!(joins_prev(&chars, &types, 2));
    }

    #[test]
    fn non_joining_characters_break_the_run() {
        // hamza(0621, non-joining) between two behs.
        let chars: Vec<char> = "بءب".chars().collect();
        let types: Vec<u8> = chars.iter().map(|&c| joining_type(c)).collect();
        assert!(!joins_next(&chars, &types, 0));
        assert!(!joins_prev(&chars, &types, 2));
    }
}
