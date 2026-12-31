//! The contract between the asset compiler and first-run setup, which never link each other.
//!
//! They exchange [`Selection`] and [`Event`] as JSON when the compiler is its own process, and an
//! update's compiler can run under an older client, so a new field needs a default and existing
//! ones keep their names.

use std::{num::NonZeroUsize, path::PathBuf};

use serde::{Deserialize, Serialize};

use super::Sources;

/// One run's inputs, output directory and limits.
pub struct Options {
    pub sources: Sources,
    /// Holds the unpacked sample pack, the Java font cache and the extracted music pack.
    pub workspace: PathBuf,
    /// A local installed game's `vanilla_music` pack, when one was found.
    pub music_pack: Option<PathBuf>,
    pub out: PathBuf,
    /// Carriers to build, plus the carriers they read; empty builds every carrier.
    pub only: Vec<String>,
    /// The user accepted the Minecraft EULA, so missing inputs may be downloaded.
    pub accept_eula: bool,
    pub clouds_override: Option<PathBuf>,
    /// Most carriers built at once; `None` means one per core.
    pub jobs: Option<NonZeroUsize>,
}

/// Watches a run. Carriers build on several threads, which all report here.
pub trait Monitor: Sync {
    fn event(&self, _event: &Event) {}
    /// One line about finished work.
    fn note(&self, _line: &str) {}
    /// One line about a problem the run continues past.
    fn warn(&self, _line: &str) {}
    /// Checked before each carrier starts; carriers already building finish first.
    fn cancelled(&self) -> bool {
        false
    }
}

/// Ignores every report and never cancels.
impl Monitor for () {}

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
    /// One line about finished work, for the log.
    Note {
        line: String,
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
        let note = Event::Note {
            line: "compiled".into(),
        };
        assert_eq!(
            serde_json::to_value(&note).unwrap(),
            serde_json::json!({"event": "note", "line": "compiled"})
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
