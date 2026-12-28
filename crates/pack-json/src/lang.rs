//! Translation rows shared by installed pack metadata and session language overlays.

use std::collections::TryReserveError;

/// Yields nonempty definitions in source order. Keys are ASCII case-insensitive.
/// A failed allocation loses only that row, so the caller may keep earlier definitions.
pub fn translations(text: &str) -> impl Iterator<Item = Result<(String, String), TryReserveError>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.split(['\n', '\0']).filter_map(|line| {
        let line = line.trim_end_matches('\r');
        let mut cleaned;
        let line = if line.contains('\r') {
            cleaned = String::new();
            if let Err(error) = cleaned.try_reserve_exact(line.len()) {
                return Some(Err(error));
            }
            cleaned.extend(line.chars().filter(|&ch| ch != '\r'));
            &cleaned
        } else {
            line
        };
        let line = line.trim_start_matches([' ', '\t']);
        if line.starts_with("##") {
            return None;
        }
        let (key, value) = line.split_once('=')?;
        // A single hash is ordinary text. Spaces before a comment belong to the label.
        let value = value.split_once('\t').map_or(value, |(text, _)| text);
        let value = value.split_once("##").map_or(value, |(text, _)| text);
        if key.is_empty() || value.is_empty() {
            return None;
        }
        Some(definition(key, value))
    })
}

/// Copies one definition, interpreting only escaped newlines and backslashes.
fn definition(key: &str, value: &str) -> Result<(String, String), TryReserveError> {
    let mut folded = String::new();
    folded.try_reserve_exact(key.len())?;
    folded.push_str(key);
    folded.make_ascii_lowercase();
    let mut decoded = String::new();
    decoded.try_reserve_exact(value.len())?;
    if !value.contains('\\') {
        decoded.push_str(value);
    } else {
        let mut chars = value.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\\' && chars.next_if_eq(&'n').is_some() {
                decoded.push('\n');
            } else {
                if ch == '\\' {
                    chars.next_if_eq(&'\\');
                }
                decoded.push(ch);
            }
        }
    }
    Ok((folded, decoded))
}
