use super::*;

#[test]
fn rawtext_translation_arguments_preserve_unmarked_and_unknown_keys() {
    let entries = [("menu.play", "Play"), ("wrap", "%s")].map(|(key, value)| assets::LangEntry {
        key: key.into(),
        value: value.into(),
    });
    let bytes = assets::encode_lang_catalog([9; 32], [10; 32], &entries).unwrap();
    let mut runtime = UiRuntime::new(1);
    runtime.set_lang_catalog(Arc::new(
        assets::RuntimeLangCatalog::decode(&bytes).unwrap(),
    ));
    for argument in [
        "menu.play",
        "100% literal %menu.play",
        "%missing",
        "%%menu.play",
    ] {
        let document = protocol::parse_raw_text(&format!(
            r#"{{"rawtext":[{{"translate":"wrap","with":["{argument}"]}}]}}"#
        ))
        .unwrap();
        assert_eq!(runtime.resolve_raw_text(&document).text, argument);
    }
}

#[test]
fn npc_dialogue_rawtext_resolves_against_the_language_catalog() {
    let entries = [
        ("npc.action.games", "Games"),
        ("npc.body.p1", "Pick a chapter."),
        ("npc.title", "Adventure Book"),
    ]
    .map(|(key, value)| assets::LangEntry {
        key: key.into(),
        value: value.into(),
    });
    let bytes = assets::encode_lang_catalog([9; 32], [10; 32], &entries).unwrap();
    let mut runtime = UiRuntime::new(1);
    runtime.set_lang_catalog(Arc::new(
        assets::RuntimeLangCatalog::decode(&bytes).unwrap(),
    ));
    let document = |value: &str| protocol::FormText::Raw(protocol::parse_raw_text(value).unwrap());
    let form = protocol::NpcDialogueForm {
        npc_unique_id: 1,
        scene_name: "hl_sgd:scene_addon_book_home".into(),
        npc_name: document(r#"{"rawtext":[{"translate":"npc.title"}]}"#),
        dialogue: document(
            r#"{"rawtext":[{"translate":"npc.body.p1"},{"text":"\n\n"},{"text":"Choose."}]}"#,
        ),
        buttons: Arc::from([protocol::NpcButton {
            text: document(r#"{"rawtext":[{"translate":"npc.action.games"}]}"#),
            is_url: false,
            action_index: 0,
        }]),
        open: true,
    };
    let budget = protocol::FormTextBudget::default();
    let resolved = form.resolved(&|text| runtime.resolve_form_text(text, &budget));
    assert_eq!(resolved.npc_name.as_ref(), "Adventure Book");
    assert_eq!(resolved.dialogue.as_ref(), "Pick a chapter.\n\nChoose.");
    assert_eq!(resolved.buttons[0].text.as_ref(), "Games");
}
