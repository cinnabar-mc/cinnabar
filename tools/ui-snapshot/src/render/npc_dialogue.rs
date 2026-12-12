//! An NPC dialogue whose name, body and buttons arrive as rawtext JSON.

use std::path::Path;
use std::sync::Arc;

use client_ui::ui_runtime::UiRuntime;
use protocol::{
    FormKind, FormRequestEvent, FormText, NPC_DIALOGUE_FORM_ID, NpcButton, NpcDialogueForm,
    ServerFormModel,
};

use crate::{carriers::Error, fixtures::State};

/// Captures the production NPC screen after rawtext resolution.
pub(super) fn png(state: &State, dir: &Path) -> Result<Vec<u8>, Error> {
    let entries = [
        ("npc.action.games", "Games"),
        ("npc.action.settings", "Settings"),
        ("npc.body", "Pick a chapter to begin."),
        ("npc.hint", "Choose an action below."),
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
    let document = |value: &str| FormText::Raw(protocol::parse_raw_text(value).unwrap());
    runtime.server_forms_mut().admit(
        FormRequestEvent {
            form_id: NPC_DIALOGUE_FORM_ID,
            kind: FormKind::NpcDialogue,
            title: Some("Adventure Book".into()),
            json: "[]".into(),
            model: ServerFormModel::NpcDialogue(NpcDialogueForm {
                npc_unique_id: 1,
                scene_name: "hl_sgd:scene_addon_book_home".into(),
                npc_name: document(r#"{"rawtext":[{"translate":"npc.title"}]}"#),
                dialogue: document(
                    r#"{"rawtext":[{"translate":"npc.body"},{"text":"\n\n"},{"translate":"npc.hint"}]}"#,
                ),
                buttons: Arc::from([
                    NpcButton {
                        text: document(r#"{"rawtext":[{"translate":"npc.action.games"}]}"#),
                        is_url: false,
                        action_index: 0,
                    },
                    NpcButton {
                        text: document(r#"{"rawtext":[{"translate":"npc.action.settings"}]}"#),
                        is_url: false,
                        action_index: 1,
                    },
                ]),
                open: true,
            }),
        },
        1,
        1,
        false,
    );
    super::form_overlap::png_for(state, dir, &runtime)
}
