//! Changing editor positions, feedback and the contextual widget caption.

use super::*;

impl HudEditor {
    /// Binds changing values without regenerating the catalog.
    pub(super) fn data(&self) -> DataSource {
        let mut data = cards::data(&self.draft, self.viewport);
        data.set_global("#editor_label", Scalar::Text(self.editor_label().into()));
        data.set_global("#grid_visible", Scalar::Bool(self.grid));
        data.set_global(
            "#grid_label",
            Scalar::Text(if self.grid { "Grid: ON" } else { "Grid: OFF" }.into()),
        );
        data.set_global(
            "#snap_label",
            Scalar::Text(if self.snap { "Snap: ON" } else { "Snap: OFF" }.into()),
        );
        for (name, available) in ["undo", "redo"].into_iter().zip(self.history.available()) {
            data.set_global(format!("#hud_can_{name}"), Scalar::Bool(available));
            data.set_global(
                format!("#hud_{name}_alpha"),
                Scalar::Num(if available { 1. } else { 0.35 }),
            );
        }
        self.write_geometry(&mut data);
        data
    }

    /// Writes the alignment guides, card outlines and distance measurements.
    fn write_geometry(&self, data: &mut DataSource) {
        for axis in 0..2 {
            let guide = self.drag.as_ref().and_then(|drag| drag.guides[axis]);
            data.set_global(
                format!("#guide_{axis}_visible"),
                Scalar::Bool(guide.is_some()),
            );
            let mut at = [0.; 2];
            at[axis] = guide.unwrap_or(0.);
            data.set_global(
                format!("#guide_{axis}_offset"),
                Scalar::Json(serde_json::json!(at)),
            );
        }
        let style = EditorStyle::default();
        let hovered = self.hovered_card();
        for index in 0..self.draft.cards.len() {
            data.set_global(
                format!("#bounds_{index}_color"),
                Scalar::Json(serde_json::json!(if self.selected == Some(index) {
                    style.selected
                } else if hovered == Some(index) {
                    style.outline
                } else {
                    [0_f32; 4]
                })),
            );
        }
        if let Some(drag) = &self.drag {
            for index in drag.targets.into_iter().flatten() {
                data.set_global(
                    format!("#bounds_{index}_color"),
                    Scalar::Json(serde_json::json!(style.guide)),
                );
            }
        }
        let rect = |card: &ui::mod_hud::Card| {
            (cards::origin(card, self.viewport), cards::dimensions(card))
        };
        let selected = self
            .selected
            .and_then(|index| self.draft.cards.get(index))
            .map(rect);
        let obstacles: Vec<_> = self
            .draft
            .cards
            .iter()
            .map(|card| {
                let (at, size) = rect(card);
                [at[0], at[1], size[0], size[1]]
            })
            .collect();
        feedback::measurements(data, self.viewport, selected, &obstacles);
    }

    /// Hovered card index, independent of the retained frame so rebuilds keep the outline.
    fn hovered_card(&self) -> Option<usize> {
        self.hovered.filter(|index| *index < self.draft.cards.len())
    }

    /// Names the hovered widget or current selection without placing labels over nearby cards.
    fn editor_label(&self) -> &str {
        self.hovered_card()
            .or(self.selected)
            .and_then(|index| self.draft.cards.get(index))
            .map(ui::mod_hud::Card::editor_name)
            .unwrap_or("Select a widget")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads emitted label text through the real binding pipeline without depending on geometry.
    fn has_text(control: &json_ui::ResolvedControl, text: &str) -> bool {
        control
            .properties
            .get("text")
            .and_then(serde_json::Value::as_str)
            == Some(text)
            || control.children.iter().any(|child| has_text(child, text))
    }

    /// Default chrome names one selection, leaving crowded widget bounds free of labels.
    #[test]
    fn contextual_caption_follows_selection_and_uses_an_identity_fallback() {
        let preview = Hud {
            cards: vec![ui::mod_hud::Card {
                id: "fps".into(),
                editor_label: "Frame rate".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut editor = HudEditor::new(&preview).unwrap();
        assert_eq!(editor.editor_label(), "Select a widget");
        editor.selected = Some(0);
        assert_eq!(editor.editor_label(), "Frame rate");
        let catalog = template::catalog(&editor.draft, [400., 250.], editor.toolbar_scale).unwrap();
        let root = json_ui::resolve(&catalog, SCREEN, &Context::default())
            .control
            .unwrap();
        let bound = json_ui::bind(&root, &editor.data(), &json_ui::EmptyLibrary);
        assert!(
            has_text(&bound, "Frame rate"),
            "selection caption must reach the painted text"
        );
        editor.draft.cards[0].editor_label.clear();
        assert_eq!(editor.editor_label(), "fps");
        editor.selected = Some(1);
        assert_eq!(editor.editor_label(), "Select a widget");
    }
}
