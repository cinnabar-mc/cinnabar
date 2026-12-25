//! NPC dialogue and server settings, both carried through the server-form
//! lifecycle. An NPC dialogue opens as a form under a reserved id whose buttons
//! are the action list's button-mode entries (keeping their action indexes) and
//! answers with `NpcRequest`; a server settings response is a custom form marked
//! [`FormKind::ServerSettings`], answered like any form.

use std::sync::Arc;

use bedrock_protocol_1_26_70::enums::{NpcDialogueActionType, RequestType};
use bedrock_protocol_1_26_70::packets::{
    ModalFormRequest, NpcDialogue, NpcRequest, ServerSettingsRequest, ServerSettingsResponse,
};
use bedrock_protocol_1_26_70::types::ActorRuntimeID;
use bedrock_protocol_1_26_70::wire;
use serde_json::Value;

use super::{
    FormKind, FormRequestEvent, FormText, ServerFormModel, UnsupportedForm, normalize_form,
};
use crate::ui::{MAX_FORM_JSON_BYTES, MAX_UI_TEXT_BYTES, UiEvent, UiPacketError};

/// The form id NPC dialogues occupy; server forms never answer to it.
pub const NPC_DIALOGUE_FORM_ID: u32 = u32::MAX;
/// NPC action entries whose `mode` makes them a clickable button.
const BUTTON_MODE: u64 = 0;
const URL_ACTION_TYPE: u64 = 0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpcDialogueForm {
    /// Persistent ID from the dialogue; replies resolve its live actor.
    pub npc_unique_id: i64,
    pub scene_name: Arc<str>,
    pub npc_name: FormText,
    pub dialogue: FormText,
    pub buttons: Arc<[NpcButton]>,
    /// `false` for the server closing the dialogue.
    pub open: bool,
}

impl NpcDialogueForm {
    /// Returns a copy whose display text is literal, resolved by `resolve`.
    #[must_use]
    pub fn resolved(&self, resolve: &dyn Fn(&FormText) -> String) -> Self {
        let text = |text: &FormText| FormText::Literal(Arc::from(resolve(text)));
        Self {
            npc_unique_id: self.npc_unique_id,
            scene_name: Arc::clone(&self.scene_name),
            npc_name: text(&self.npc_name),
            dialogue: text(&self.dialogue),
            buttons: self
                .buttons
                .iter()
                .map(|button| NpcButton {
                    text: text(&button.text),
                    is_url: button.is_url,
                    action_index: button.action_index,
                })
                .collect(),
            open: self.open,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NpcButton {
    pub text: FormText,
    /// Selects the URL label style rather than the command label style.
    pub is_url: bool,
    /// Index into the full action list, echoed back in the request.
    pub action_index: u8,
}

/// What an NPC request asks the server to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NpcRequestKind {
    ExecuteAction(u8),
    ExecuteOpeningCommands,
    ExecuteClosingCommands,
}

pub(crate) fn normalize_npc_dialogue(packet: NpcDialogue) -> Result<UiEvent, UiPacketError> {
    let open = !matches!(
        packet.npc_dialogue_action_type,
        NpcDialogueActionType::Close
    );
    let action_json = packet.action_json.to_string_lossy();
    if action_json.len() > MAX_FORM_JSON_BYTES {
        return Err(UiPacketError::FormTooLarge {
            bytes: action_json.len(),
            max: MAX_FORM_JSON_BYTES,
        });
    }
    let dialogue = packet.dialogue.to_string_lossy();
    let npc_name = packet.npc_name.to_string_lossy();
    let scene_name = packet.scene_name.to_string_lossy();
    let model = if scene_name.len() > MAX_UI_TEXT_BYTES {
        ServerFormModel::Unsupported(UnsupportedForm::Limit)
    } else {
        match (
            npc_text(&dialogue),
            npc_text(&npc_name),
            buttons(&action_json),
        ) {
            (Ok(dialogue), Ok(npc_name), Ok(buttons)) => {
                ServerFormModel::NpcDialogue(NpcDialogueForm {
                    npc_unique_id: packet.npc_id_raw_id.0 as i64,
                    scene_name: Arc::from(&*scene_name),
                    npc_name,
                    dialogue,
                    buttons: buttons.into(),
                    open,
                })
            }
            (Err(reason), _, _) | (_, Err(reason), _) | (_, _, Err(reason)) => {
                ServerFormModel::Unsupported(reason)
            }
        }
    };
    let title = match &model {
        ServerFormModel::NpcDialogue(npc) => Some(Arc::from(npc.npc_name.as_ref())),
        _ => None,
    };
    Ok(UiEvent::Form(FormRequestEvent {
        form_id: NPC_DIALOGUE_FORM_ID,
        kind: FormKind::NpcDialogue,
        title,
        json: Arc::from(&*action_json),
        model,
    }))
}

/// The NPC actor's synced dialogue data: its name tag, `InteractText` and
/// `Actions` list. Vanilla servers keep an NPC's dialogue there and open the
/// screen with an `NpcDialogue` packet that names no scene.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NpcActorDialogue<'a> {
    pub name: Option<&'a str>,
    pub interact_text: Option<&'a str>,
    pub actions_json: Option<&'a str>,
}

/// How a dialogue places its NPC's portrait, from the `portrait_offsets` of the actor's synced
/// `NPCData`: GUI units, degrees and a scale per axis.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NpcPortraitOffsets {
    pub translate: [f32; 3],
    pub rotate: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for NpcPortraitOffsets {
    fn default() -> Self {
        Self {
            translate: [0.0; 3],
            rotate: [0.0; 3],
            scale: [1.0; 3],
        }
    }
}

impl NpcPortraitOffsets {
    /// Reads `npc_data`, keeping the default of anything absent or malformed as vanilla does.
    #[must_use]
    pub fn from_npc_data(npc_data: &str) -> Self {
        let data: Value = serde_json::from_str(npc_data).unwrap_or_default();
        let vector = |name: &str, default: [f32; 3]| -> [f32; 3] {
            let value = &data["portrait_offsets"][name];
            std::array::from_fn(|axis| {
                let entry = match value {
                    Value::Array(entries) => entries.get(axis),
                    _ => value.get(["x", "y", "z"][axis]),
                };
                entry
                    .and_then(Value::as_f64)
                    .map(|number| number as f32)
                    .filter(|number| number.is_finite())
                    .unwrap_or(default[axis])
            })
        };
        let default = Self::default();
        Self {
            translate: vector("translate", default.translate),
            rotate: vector("rotate", default.rotate),
            scale: vector("scale", default.scale),
        }
    }
}

impl FormRequestEvent {
    /// Chooses an opening NPC dialogue's source as the vanilla client does: with
    /// an empty scene name the name, text and action list all come from `actor`
    /// and the packet's own fields are ignored; with a scene name the packet's
    /// fields stay. Oversized actor text leaves that field empty, and an
    /// oversized or malformed action list leaves no buttons.
    pub fn use_npc_actor_dialogue(&mut self, actor: NpcActorDialogue<'_>) {
        let ServerFormModel::NpcDialogue(npc) = &mut self.model else {
            return;
        };
        if !npc.open || !npc.scene_name.is_empty() {
            return;
        }
        let text = |value: Option<&str>| {
            value
                .and_then(|text| npc_text(text).ok())
                .unwrap_or_else(|| FormText::from(""))
        };
        npc.npc_name = text(actor.name);
        self.title = Some(Arc::from(npc.npc_name.as_ref()));
        npc.dialogue = text(actor.interact_text);
        let json = actor
            .actions_json
            .filter(|json| json.len() <= MAX_FORM_JSON_BYTES)
            .unwrap_or("");
        let (json, buttons) = match buttons(json) {
            Ok(buttons) => (json, buttons),
            Err(_) => ("", Vec::new()),
        };
        npc.buttons = buttons.into();
        self.json = Arc::from(json);
    }
}

/// Reads an NPC display string, which servers may send as rawtext JSON.
fn npc_text(value: &str) -> Result<FormText, UnsupportedForm> {
    if value.len() > MAX_UI_TEXT_BYTES {
        return Err(UnsupportedForm::Limit);
    }
    match crate::raw_text::parse_npc_raw_text_envelope(value) {
        Ok(Some(document)) => Ok(FormText::Raw(document)),
        Ok(None) => Ok(FormText::from(value)),
        Err(UiPacketError::InvalidRawText) => Ok(FormText::from("")),
        Err(_) => Err(UnsupportedForm::Limit),
    }
}

/// Button-mode actions from the action list; an empty list is no buttons.
fn buttons(json: &str) -> Result<Vec<NpcButton>, UnsupportedForm> {
    if json.trim().is_empty() {
        return Ok(Vec::new());
    }
    let value: Value = serde_json::from_str(json).map_err(|_| UnsupportedForm::Controls)?;
    let actions = value.as_array().ok_or(UnsupportedForm::Controls)?;
    if actions.len() > usize::from(u8::MAX) + 1 {
        return Err(UnsupportedForm::Limit);
    }
    let mut buttons = Vec::new();
    for (index, action) in actions.iter().enumerate() {
        let Some(action) = action.as_object() else {
            continue;
        };
        // A missing mode is a button, as the vanilla editor writes them.
        if action
            .get("mode")
            .and_then(Value::as_u64)
            .unwrap_or(BUTTON_MODE)
            != BUTTON_MODE
        {
            continue;
        }
        let text = action
            .get("button_name")
            .and_then(Value::as_str)
            .unwrap_or("");
        buttons.push(NpcButton {
            text: npc_text(text)?,
            is_url: action.get("type").and_then(Value::as_u64) == Some(URL_ACTION_TYPE),
            action_index: index as u8,
        });
    }
    Ok(buttons)
}

/// Encodes an NPC request for `npc_runtime_id` in `scene_name`.
pub fn npc_request_packet(
    npc_runtime_id: u64,
    scene_name: &str,
    kind: NpcRequestKind,
) -> crate::Packet {
    let (request_type, action_index) = match kind {
        NpcRequestKind::ExecuteAction(index) => (RequestType::ExecuteAction, index),
        NpcRequestKind::ExecuteOpeningCommands => (RequestType::ExecuteOpeningCommands, 0),
        NpcRequestKind::ExecuteClosingCommands => (RequestType::ExecuteClosingCommands, 0),
    };
    crate::Packet::new(NpcRequest {
        npc_runtime_id: ActorRuntimeID(npc_runtime_id),
        request_type,
        actions: wire::Str::default(),
        action_index: wire::U8(action_index),
        scene_name: scene_name.into(),
    })
}

pub(crate) fn normalize_server_settings(
    packet: ServerSettingsResponse,
) -> Result<UiEvent, UiPacketError> {
    let mut event = normalize_form(ModalFormRequest {
        form_id: packet.form_id,
        form_ui_json: packet.form_ui_json,
    })?;
    if let UiEvent::Form(form) = &mut event {
        form.kind = FormKind::ServerSettings;
    }
    Ok(event)
}

/// Asks the server for its settings form (sent when the settings screen opens).
pub fn server_settings_request_packet() -> crate::Packet {
    crate::Packet::new(ServerSettingsRequest {})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(packet: NpcDialogue) -> FormRequestEvent {
        match normalize_npc_dialogue(packet).unwrap() {
            UiEvent::Form(form) => form,
            other => panic!("expected a form, got {other:?}"),
        }
    }

    fn npc(form: &FormRequestEvent) -> &NpcDialogueForm {
        match &form.model {
            ServerFormModel::NpcDialogue(npc) => npc,
            other => panic!("expected an NPC dialogue, got {other:?}"),
        }
    }

    const ACTOR: NpcActorDialogue<'static> = NpcActorDialogue {
        name: Some("NPC"),
        interact_text: Some("Welcome!"),
        actions_json: Some(r#"[{"button_name":"Shop","mode":0,"type":1}]"#),
    };

    #[test]
    fn sceneless_dialogue_shows_actor_data() {
        // BDS and Realms open a talked-to NPC with every text field empty.
        let mut form = opened(NpcDialogue::default());
        form.use_npc_actor_dialogue(ACTOR);
        let npc = npc(&form);
        assert_eq!(npc.npc_name.as_ref(), "NPC");
        assert_eq!(form.title.as_deref(), Some("NPC"));
        assert_eq!(npc.dialogue.as_ref(), "Welcome!");
        assert_eq!(npc.buttons.len(), 1);
        assert_eq!(npc.buttons[0].text.as_ref(), "Shop");
        assert_eq!(npc.buttons[0].action_index, 0);
        assert_eq!(Some(form.json.as_ref()), ACTOR.actions_json);
    }

    #[test]
    fn sceneless_dialogue_replaces_packet_fields_with_actor_data() {
        let mut form = opened(NpcDialogue {
            npc_name: "Guide".into(),
            dialogue: "Packet text".into(),
            action_json: r#"[{"button_name":"Quest"},{"button_name":"Trade"}]"#.into(),
            ..NpcDialogue::default()
        });
        form.use_npc_actor_dialogue(NpcActorDialogue {
            interact_text: None,
            ..ACTOR
        });
        let npc = npc(&form);
        assert_eq!(npc.npc_name.as_ref(), "NPC");
        assert!(npc.dialogue.is_empty());
        assert_eq!(npc.buttons.len(), 1);
        assert_eq!(npc.buttons[0].text.as_ref(), "Shop");
    }

    #[test]
    fn scene_dialogue_keeps_packet_fields() {
        let mut form = opened(NpcDialogue {
            scene_name: "intro".into(),
            npc_name: "Guide".into(),
            dialogue: "Packet text".into(),
            action_json: r#"[{"button_name":"Quest"}]"#.into(),
            ..NpcDialogue::default()
        });
        form.use_npc_actor_dialogue(ACTOR);
        let npc = npc(&form);
        assert_eq!(npc.npc_name.as_ref(), "Guide");
        assert_eq!(npc.dialogue.as_ref(), "Packet text");
        assert_eq!(npc.buttons[0].text.as_ref(), "Quest");
    }

    #[test]
    fn scene_dialogue_with_empty_fields_ignores_actor_data() {
        let mut form = opened(NpcDialogue {
            scene_name: "intro".into(),
            ..NpcDialogue::default()
        });
        form.use_npc_actor_dialogue(ACTOR);
        let npc = npc(&form);
        assert!(npc.npc_name.is_empty());
        assert!(npc.dialogue.is_empty());
        assert!(npc.buttons.is_empty());
    }

    #[test]
    fn malformed_actor_actions_leave_the_dialogue_without_buttons() {
        let mut form = opened(NpcDialogue::default());
        form.use_npc_actor_dialogue(NpcActorDialogue {
            actions_json: Some("{}"),
            ..ACTOR
        });
        assert!(npc(&form).buttons.is_empty());
        assert!(form.json.is_empty());
        assert_eq!(npc(&form).dialogue.as_ref(), "Welcome!");
    }

    #[test]
    fn closing_dialogue_ignores_actor_data() {
        let mut form = opened(NpcDialogue {
            npc_dialogue_action_type: NpcDialogueActionType::Close,
            ..NpcDialogue::default()
        });
        form.use_npc_actor_dialogue(ACTOR);
        assert!(npc(&form).dialogue.is_empty());
    }

    #[test]
    fn action_buttons_preserve_their_label_kind() {
        let parsed = buttons(r#"[{"button_name":"Command","type":1,"mode":0},{"button_name":"Website","type":0,"mode":0},{"button_name":"Default"}]"#).unwrap();
        assert!(!parsed[0].is_url);
        assert!(parsed[1].is_url);
        assert!(!parsed[2].is_url);
    }

    #[test]
    fn portrait_offsets_read_the_synced_npc_data() {
        let data = r#"{"picker_offsets":{"scale":[1.7,1.7,1.7],"translate":[0,20,0]},
            "portrait_offsets":{"scale":[1.75,1.75,1.75],"translate":[-7,50,0]},
            "skin_list":[{"variant":0}]}"#;
        assert_eq!(
            NpcPortraitOffsets::from_npc_data(data),
            NpcPortraitOffsets {
                translate: [-7.0, 50.0, 0.0],
                rotate: [0.0; 3],
                scale: [1.75; 3],
            }
        );
    }

    #[test]
    fn partial_portrait_offsets_keep_their_defaults() {
        let data = r#"{"portrait_offsets":{"translate":[3],"rotate":{"y":45},"scale":"big"}}"#;
        assert_eq!(
            NpcPortraitOffsets::from_npc_data(data),
            NpcPortraitOffsets {
                translate: [3.0, 0.0, 0.0],
                rotate: [0.0, 45.0, 0.0],
                scale: [1.0; 3],
            }
        );
        for data in ["", "[]", "{", "{}"] {
            assert_eq!(
                NpcPortraitOffsets::from_npc_data(data),
                NpcPortraitOffsets::default()
            );
        }
    }

    #[test]
    fn button_mode_actions_keep_their_action_indexes() {
        let json = r#"[{"button_name":"Shop","mode":0},{"button_name":"","mode":1},{"button_name":"Quest"}]"#;
        let parsed = buttons(json).unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1].text.as_ref(), "Quest");
        assert_eq!(parsed[1].action_index, 2);
        assert!(buttons("").unwrap().is_empty());
        assert_eq!(buttons("{}"), Err(UnsupportedForm::Controls));
    }

    #[test]
    fn rawtext_dialogue_fields_become_documents() {
        // Servers send rawtext JSON inside the string fields; the trailing newline
        // is part of the wire string and must not leak into the display text.
        let form = opened(NpcDialogue {
            scene_name: "hl_sgd:scene_addon_book_home".into(),
            npc_name:
                "{\"rawtext\":[{\"translate\":\"hl_sgd.dialogue.addon_book.scene.home.title\"}]}\n"
                    .into(),
            dialogue: concat!(
                r#"{"rawtext":[{"translate":"hl_sgd.dialogue.addon_book.scene.home.body.p1"},"#,
                r#"{"text":"\n\n"},"#,
                r#"{"translate":"hl_sgd.dialogue.addon_book.scene.home.body.p2"}]}"#
            )
            .into(),
            action_json: serde_json::json!([{
                "button_name": "{\"rawtext\":[{\"translate\":\"hl_sgd.dialogue.addon_book.action.games\"}]}\n",
                "mode": 0,
            }])
            .to_string()
            .into(),
            ..NpcDialogue::default()
        });
        let npc = npc(&form);
        assert!(matches!(npc.npc_name, FormText::Raw(_)));
        assert!(matches!(npc.dialogue, FormText::Raw(_)));
        assert!(matches!(npc.buttons[0].text, FormText::Raw(_)));
        assert_eq!(npc.dialogue.as_ref(), "\n\n");
        assert_eq!(npc.buttons[0].text.as_ref(), "");
    }

    #[test]
    fn plain_dialogue_fields_stay_literal() {
        let form = opened(NpcDialogue {
            npc_name: "Guide".into(),
            dialogue: "Welcome!".into(),
            ..NpcDialogue::default()
        });
        let npc = npc(&form);
        assert_eq!(npc.npc_name, FormText::from("Guide"));
        assert_eq!(npc.dialogue, FormText::from("Welcome!"));
    }

    #[test]
    fn actor_dialogue_rawtext_becomes_documents() {
        let mut form = opened(NpcDialogue::default());
        form.use_npc_actor_dialogue(NpcActorDialogue {
            name: Some("{\"rawtext\":[{\"translate\":\"npc.name\"}]}"),
            interact_text: Some("{\"rawtext\":[{\"text\":\"Hello \"},{\"selector\":\"@s\"}]}"),
            actions_json: Some(
                r#"[{"button_name":"{\"rawtext\":[{\"translate\":\"npc.action\"}]}","mode":0}]"#,
            ),
        });
        let npc = npc(&form);
        assert!(matches!(npc.npc_name, FormText::Raw(_)));
        assert!(matches!(npc.dialogue, FormText::Raw(_)));
        assert!(matches!(npc.buttons[0].text, FormText::Raw(_)));
    }

    #[test]
    fn malformed_rawtext_dialogue_fields_display_nothing() {
        let form = opened(NpcDialogue {
            dialogue: r#"{"rawtext":[{"translate":1}]}"#.into(),
            ..NpcDialogue::default()
        });
        let npc = npc(&form);
        assert_eq!(npc.dialogue, FormText::from(""));
    }

    #[test]
    fn rawtext_beyond_the_form_component_budget_keeps_the_dialogue() {
        // The 16 KiB field bound, not the form component budget, limits NPC text.
        let parts = (0..400)
            .map(|_| serde_json::json!({"text":"a"}))
            .collect::<Vec<_>>();
        let dialogue = serde_json::json!({"rawtext": parts}).to_string();
        assert!(dialogue.len() < MAX_UI_TEXT_BYTES);
        let form = opened(NpcDialogue {
            dialogue: dialogue.into(),
            ..NpcDialogue::default()
        });
        let npc = npc(&form);
        let FormText::Raw(document) = &npc.dialogue else {
            panic!("expected a rawtext document");
        };
        assert_eq!(document.literal_text(), "a".repeat(400));
    }
}
