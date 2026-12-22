//! Hover lines listing what a shulker box item holds.

use assets::block_entity_geometry::shulker_color_from_block_name;
use protocol::ItemStackFacts;

use super::{NAME_COLOR, PlayerInventoryLedger, TooltipLine, UiRuntime, default_name};

/// One line per listed item and a last line counting the rest.
///
/// An entry the client cannot name draws nothing but still takes one of the listed places.
pub(super) fn lines(
    runtime: &UiRuntime,
    ledger: &PlayerInventoryLedger,
    identifier: &str,
    facts: &ItemStackFacts,
) -> Vec<TooltipLine> {
    let mut lines = Lines::default();
    if shulker_color_from_block_name(identifier).is_none() {
        return lines.0;
    }
    let contents = facts.contents();
    for (index, item) in contents.listed.iter().enumerate() {
        let Some((item, identifier)) = item
            .as_ref()
            .and_then(|item| Some((item, known_identifier(ledger, &item.identifier)?)))
        else {
            continue;
        };
        if index > 0 {
            lines.break_after_missing_first();
        }
        let name = item.custom_name.as_deref().map_or_else(
            || default_name(runtime, identifier, item.metadata),
            str::to_owned,
        );
        lines.push("§7", &format!("{name} x{}", item.count));
    }
    if contents.unlisted > 0 {
        lines.break_after_missing_first();
        let template = runtime.translation("container.shulkerboxContains");
        let text = protocol::format_translation(
            template.as_deref().unwrap_or("and %d more..."),
            &[contents.unlisted.to_string()],
        );
        lines.push("", &text);
    }
    lines.0
}

/// The session or retail item a stored name means, following retired names to their current item.
fn known_identifier<'a>(ledger: &PlayerInventoryLedger, stored: &'a str) -> Option<&'a str> {
    if ledger.item_facts().contains(stored)
        || assets::item::names::serialization_ids(stored).is_some()
    {
        return Some(stored);
    }
    assets::item::retail::canonical_identifier(stored)
}

/// Lines of one continuous text: formatting left on by an item's name carries into the next line.
#[derive(Default)]
struct Lines(Vec<TooltipLine>);

impl Lines {
    /// Vanilla starts every entry but the first with a line break, so the list opens with a blank
    /// line when the first entry draws nothing.
    fn break_after_missing_first(&mut self) {
        if self.0.is_empty() {
            self.push("", "");
        }
    }

    /// Adds a line whose own formatting `codes` follow whatever the previous line left on.
    fn push(&mut self, codes: &str, text: &str) {
        let previous = self.0.last().map_or("", |line| line.text.as_str());
        let formatting = ui::active_formatting_codes(&format!("{previous}{codes}"));
        self.0.push(TooltipLine {
            text: formatting + text,
            color: NAME_COLOR,
        });
    }
}

#[cfg(test)]
mod tests;
