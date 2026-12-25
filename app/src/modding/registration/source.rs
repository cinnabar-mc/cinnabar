//! Bounded reads of the registration file and the extension sources it names.

use std::{path::Path, time::Instant};

use client_extensions::modding::font;
use sha2::{Digest, Sha256};

use super::{Entry, MAX_BYTES, MAX_REQUEST_BYTES, Registration, SourceSnapshot};

/// Retains source bytes on the observation worker, independently of admission outcomes.
#[derive(Default)]
pub(super) struct Observer {
    pub(super) files: mod_host::local_files::ObservationCache,
}

pub(super) struct Observation {
    pub(super) fingerprint: [u8; 32],
    pub(super) request_id: Option<String>,
    pub(super) result: Result<Option<Registration>, String>,
}

impl Observer {
    /// Reads a bounded registration and normalizes directory aliases without following leaf links.
    pub(super) fn observe(&mut self, path: &Path, now: Instant) -> Observation {
        let bytes = (|| {
            let bytes = match self.files.read(path, MAX_BYTES, now) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error.to_string()),
            };
            Ok(Some(bytes))
        })();
        match bytes {
            Ok(None) => Observation {
                fingerprint: [0; 32],
                request_id: None,
                result: Ok(None),
            },
            Err(error) => Observation {
                fingerprint: Sha256::digest(error.as_bytes()).into(),
                request_id: None,
                result: Err(format!("registration could not be read: {error}")),
            },
            Ok(Some(snapshot)) => {
                let bytes = snapshot.bytes;
                let request_id = serde_json::from_slice::<serde_json::Value>(&bytes)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("request_id")
                            .and_then(|id| id.as_str())
                            .map(str::to_owned)
                    })
                    .filter(|id| {
                        id.len() <= MAX_REQUEST_BYTES && !id.chars().any(char::is_control)
                    });
                let result = if bytes.len() > MAX_BYTES {
                    Err("local extension registration exceeds byte limit".into())
                } else {
                    Registration::decode(&bytes)
                        .map_err(|error| format!("invalid local extension registration: {error}"))
                        .map(|mut registration| {
                            for entry in &mut registration.mods {
                                entry.component =
                                    launcher_host::mod_library::paths::resolved_component(
                                        &entry.component,
                                    );
                            }
                            Some(registration)
                        })
                };
                Observation {
                    fingerprint: snapshot.digest,
                    request_id,
                    result,
                }
            }
        }
    }

    /// Captures immutable guest and presentation bytes together with a bounded settings observation.
    pub(super) fn source_snapshot(
        &mut self,
        registration: Entry,
        now: Instant,
    ) -> Result<SourceSnapshot, String> {
        let mut digest = Sha256::new();
        digest.update(serde_json::to_vec(&registration).map_err(|error| error.to_string())?);
        let component = self
            .files
            .source(&registration.component, now)
            .map_err(|error| format!("Mod could not be read: {error}"))?;
        digest.update(component.digest);
        let font = if registration.grants.controls {
            registration
                .font
                .as_deref()
                .map(|path| self.read_bounded_source(path, font::MAX_SOURCE_BYTES, now))
                .transpose()?
        } else {
            None
        };
        if let Some(font) = &font {
            digest.update(font.digest);
        }
        let ui = if registration.grants.controls {
            registration
                .ui
                .as_deref()
                .map(|path| {
                    self.read_bounded_source(path, ui::mod_panel::MAX_PANEL_BUNDLE_BYTES, now)
                })
                .transpose()?
        } else {
            None
        };
        if let Some(ui) = &ui {
            digest.update(ui.digest);
        }
        let settings = crate::modding::admission::settings_seed(
            registration.grants.settings,
            None,
            &registration.component,
        );
        Ok(SourceSnapshot {
            registration,
            drawing: None,
            identity: digest.finalize().into(),
            component: component.bytes,
            signed_id: None,
            font: font.map(|snapshot| snapshot.bytes),
            ui: ui.map(|snapshot| snapshot.bytes),
            settings,
        })
    }

    /// Uses the same regular-file and byte-limit admission as component imports.
    fn read_bounded_source(
        &mut self,
        path: &Path,
        max: usize,
        now: Instant,
    ) -> Result<mod_host::local_files::Snapshot, String> {
        self.files.read(path, max, now).map_err(|error| {
            format!(
                "extension source {} could not be read: {error}",
                path.display()
            )
        })
    }
}

#[cfg(test)]
mod tests;
