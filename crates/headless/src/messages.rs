//! Recent server text: chat, titles and the latest form.

use protocol::{FormRequestEvent, TextEvent, TextKind, TitleAction, TitleEvent, UiEvent};
use serde_json::{Value, json};
use std::collections::VecDeque;

const MAX_MESSAGES: usize = 16;
const MAX_CHARS: usize = 1024;

struct Form {
    id: u32,
    kind: String,
    title: Option<String>,
    json: String,
}

#[derive(Default)]
pub struct Messages {
    chat: VecDeque<String>,
    /// Messages received this session, so a caller can tell new ones from retained ones.
    received: u64,
    title: Option<String>,
    subtitle: Option<String>,
    action_bar: Option<String>,
    popup: Option<String>,
    tip: Option<String>,
    form: Option<Form>,
}

fn bounded(text: &str) -> String {
    text.chars().take(MAX_CHARS).collect()
}

impl Messages {
    /// Retains a text, title or form event, returning whether it was one.
    pub fn receive(&mut self, event: &UiEvent) -> bool {
        match event {
            UiEvent::Text(text) => self.text(text),
            UiEvent::RawText(raw) => self.text(&raw.text),
            UiEvent::CommandOutput(output) => {
                for message in output.messages.iter() {
                    self.push(&message.message_id);
                }
            }
            UiEvent::Title(title) => self.title(title),
            UiEvent::Form(form) => self.form(form),
            _ => return false,
        }
        true
    }

    fn push(&mut self, text: &str) {
        if self.chat.len() == MAX_MESSAGES {
            self.chat.pop_front();
        }
        self.chat.push_back(bounded(text));
        self.received += 1;
    }

    fn text(&mut self, text: &TextEvent) {
        match text.kind {
            TextKind::Popup | TextKind::JukeboxPopup => self.popup = Some(bounded(&text.message)),
            TextKind::Tip => self.tip = Some(bounded(&text.message)),
            _ => self.push(&text.message),
        }
    }

    /// Titles stay until replaced or cleared; their fade timing is presentation.
    fn title(&mut self, title: &TitleEvent) {
        let slot = match title.action {
            TitleAction::SetTitle | TitleAction::SetTitleJson => &mut self.title,
            TitleAction::SetSubtitle | TitleAction::SetSubtitleJson => &mut self.subtitle,
            TitleAction::ActionBar | TitleAction::ActionBarJson => &mut self.action_bar,
            TitleAction::Clear | TitleAction::Reset => {
                self.title = None;
                self.subtitle = None;
                self.action_bar = None;
                self.tip = None;
                return;
            }
            TitleAction::SetDurations => return,
        };
        *slot = Some(bounded(&title.text));
    }

    fn form(&mut self, form: &FormRequestEvent) {
        self.form = Some(Form {
            id: form.form_id,
            kind: format!("{:?}", form.kind),
            title: form.title.as_deref().map(bounded),
            json: form.json.to_string(),
        });
    }

    /// The first retained message numbered above `after` that contains `matches`.
    pub fn find_chat(&self, matches: &str, after: u64) -> Option<&str> {
        let first = self.received - self.chat.len() as u64 + 1;
        (first..)
            .zip(&self.chat)
            .find(|(number, text)| *number > after && text.contains(matches))
            .map(|(_, text)| text.as_str())
    }

    /// The latest form when its title or JSON contains `matches`.
    pub fn find_form(&self, matches: &str) -> Option<Value> {
        self.form
            .as_ref()
            .filter(|form| {
                form.json.contains(matches)
                    || form.title.as_deref().is_some_and(|t| t.contains(matches))
            })
            .map(Form::report)
    }

    /// Adds the retained text to a state snapshot.
    pub fn report(&self, state: &mut Value) {
        state["chat"] = json!(self.chat);
        state["chat_received"] = json!(self.received);
        state["hud"] = json!({
            "title": self.title,
            "subtitle": self.subtitle,
            "action_bar": self.action_bar,
            "popup": self.popup,
            "tip": self.tip,
        });
        state["form"] = json!(self.form.as_ref().map(Form::report));
    }
}

impl Form {
    fn report(&self) -> Value {
        json!({
            "id": self.id,
            "kind": self.kind,
            "title": self.title,
            "content": bounded(&self.json),
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use protocol::TextCategory;

    pub(crate) fn text(kind: TextKind, message: &str) -> UiEvent {
        UiEvent::Text(TextEvent {
            category: TextCategory::MessageOnly,
            kind,
            needs_translation: false,
            source: None,
            message: message.into(),
            parameters: [].into(),
            xuid: "".into(),
            platform_chat_id: "".into(),
            filtered_message: None,
        })
    }

    fn title(action: TitleAction, text: &str) -> UiEvent {
        UiEvent::Title(TitleEvent {
            action,
            text: text.into(),
            document: None,
            fade_in_ticks: 0,
            stay_ticks: 0,
            fade_out_ticks: 0,
            xuid: "".into(),
            platform_online_id: "".into(),
            filtered_message: "".into(),
        })
    }

    /// A caller's `after` must exclude a matching message it already saw, even once old ones go.
    #[test]
    fn chat_matches_only_messages_after_the_callers_number() {
        let mut messages = Messages::default();
        for number in 1..=20 {
            assert!(messages.receive(&text(TextKind::System, &format!("line {number}"))));
        }
        assert_eq!(messages.find_chat("line 4", 0), None, "dropped");
        assert_eq!(messages.find_chat("line", 0), Some("line 5"));
        assert_eq!(messages.find_chat("line", 19), Some("line 20"));
        assert_eq!(messages.find_chat("line", 20), None);
        let mut state = json!({});
        messages.report(&mut state);
        assert_eq!(state["chat"].as_array().map(Vec::len), Some(MAX_MESSAGES));
        assert_eq!(state["chat_received"], 20);
    }

    #[test]
    fn titles_and_popups_stay_out_of_chat_until_cleared() {
        let mut messages = Messages::default();
        for event in [
            title(TitleAction::SetTitle, "Round 1"),
            title(TitleAction::ActionBar, "3 left"),
            text(TextKind::Popup, "+1 coin"),
        ] {
            assert!(messages.receive(&event));
        }
        let mut state = json!({});
        messages.report(&mut state);
        assert_eq!(state["hud"]["title"], "Round 1");
        assert_eq!(state["hud"]["action_bar"], "3 left");
        assert_eq!(state["hud"]["popup"], "+1 coin");
        assert_eq!(state["chat"], json!([]));
        messages.receive(&title(TitleAction::Clear, ""));
        messages.report(&mut state);
        assert_eq!(state["hud"]["title"], Value::Null);
        assert_eq!(state["hud"]["action_bar"], Value::Null);
    }

    #[test]
    fn the_latest_form_is_found_by_title_or_content() {
        let mut messages = Messages::default();
        assert_eq!(messages.find_form(""), None);
        assert!(messages.receive(&UiEvent::Form(FormRequestEvent {
            form_id: 7,
            kind: protocol::FormKind::Menu,
            title: Some("Kits".into()),
            json: r#"{"type":"form","content":"Pick one"}"#.into(),
            model: protocol::ServerFormModel::Unsupported(protocol::UnsupportedForm::Limit),
        })));
        for matches in ["", "Kits", "Pick one"] {
            let form = messages.find_form(matches).expect(matches);
            assert_eq!(form["id"], 7);
        }
        assert_eq!(messages.find_form("Shop"), None);
    }
}
