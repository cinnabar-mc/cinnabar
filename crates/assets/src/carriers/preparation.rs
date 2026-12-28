//! What a preparation run reports, written by the asset compiler and read by first-run setup.
//!
//! They exchange it as JSON when the compiler is its own process, and an update's compiler can
//! run under an older client, so a new field needs a default and existing ones keep their names.

use serde::{Deserialize, Serialize};

/// The carriers a run would rebuild and what it needs for them.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Selection {
    /// Names of the carriers whose inputs or compiler changed.
    pub stale: Vec<String>,
    /// A stale carrier reads the sample pack.
    pub needs_pack: bool,
    /// A retry opportunity during foreground setup, never a reason to block launch.
    #[serde(default)]
    pub needs_java_font: bool,
}

impl Selection {
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.stale.is_empty()
    }
}

/// One step of a run.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Plan {
        stale: Vec<String>,
    },
    Start {
        name: String,
        label: String,
    },
    Done {
        name: String,
        #[serde(default)]
        seconds: f64,
    },
    Failed {
        name: String,
        label: String,
        /// Whether the failure also fails the run.
        required: bool,
        error: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compilers and clients from different releases read each other's lines.
    #[test]
    fn reports_keep_their_json_shape() {
        let done = Event::Done {
            name: "world".into(),
            seconds: 1.5,
        };
        assert_eq!(
            serde_json::to_value(&done).unwrap(),
            serde_json::json!({"event": "done", "name": "world", "seconds": 1.5})
        );
        let start: Event = serde_json::from_str(
            r#"{"event":"start","name":"world","label":"Compiling world assets"}"#,
        )
        .unwrap();
        assert_eq!(
            start,
            Event::Start {
                name: "world".into(),
                label: "Compiling world assets".into()
            }
        );
        let check: Selection =
            serde_json::from_str(r#"{"current":false,"stale":["font"],"needs_pack":false}"#)
                .unwrap();
        assert!(!check.is_current() && !check.needs_pack && !check.needs_java_font);
        let fallback: Selection =
            serde_json::from_str(r#"{"stale":[],"needs_pack":false,"needs_java_font":true}"#)
                .unwrap();
        assert!(fallback.is_current() && fallback.needs_java_font);
    }
}
