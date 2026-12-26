//! Candidates are admitted and initialized off the client frame thread.

use super::*;

pub(super) enum Runtime {
    Frame(Box<crate::modding::admission::PreparedMod>),
    Packet(Arc<mod_host::packet_mod::CompiledPacketMod>),
}

pub(super) struct Candidate {
    pub(super) runtime: Runtime,
    /// The packet callbacks of a frame component that the player allows to handle packets.
    pub(super) packet_part: Option<Arc<mod_host::packet_mod::CompiledPacketMod>>,
    pub(super) identity: [u8; 32],
    pub(super) registration: Entry,
    pub(super) drawing: Option<super::super::admission::DrawingContext>,
}

/// Prepares a fixture using its on-disk preferences and the production admission path.
#[cfg(test)]
pub(super) fn build_candidate(snapshot: SourceSnapshot) -> Result<Candidate, String> {
    build_candidate_with_settings(snapshot, None)
}

/// Admits one snapshot using the last accepted instance's current preferences when available.
pub(super) fn build_candidate_with_settings(
    snapshot: SourceSnapshot,
    settings: Option<&SettingsSnapshot>,
) -> Result<Candidate, String> {
    let settings = snapshot.settings_seed(settings)?;
    let SourceSnapshot {
        registration,
        identity,
        component,
        signed_id,
        drawing,
        font: font_bytes,
        ui,
        settings: _,
    } = snapshot;
    let packet_only = mod_host::is_packet_source(&component);
    let handles_packets = mod_host::handles_packets(&component);
    let packets = (packet_only || (handles_packets && registration.grants.packets))
        .then(|| {
            mod_host::packet_mod::CompiledPacketMod::compile(&component, &registration.grants)
                .map(|program| Arc::new(program.with_signed_id(signed_id.clone())))
                .map_err(|error| format!("{error:#}"))
        })
        .transpose()?;
    if packet_only && let Some(program) = packets {
        return Ok(Candidate {
            runtime: Runtime::Packet(program),
            packet_part: None,
            identity,
            registration,
            drawing: None,
        });
    }
    let mut frame_grants = registration.grants.clone();
    frame_grants.retain_applicable(handles_packets);
    let mut prepared = crate::modding::admission::prepare(
        &registration.component,
        &component,
        frame_grants,
        font_bytes.as_deref(),
        ui.as_deref(),
        settings
            .as_ref()
            .map(|settings| (settings.path.as_path(), settings.json.as_str())),
        drawing.clone(),
    )?;
    prepared.host.set_signed_id(signed_id);
    Ok(Candidate {
        runtime: Runtime::Frame(Box::new(prepared)),
        packet_part: packets,
        identity,
        registration,
        drawing,
    })
}

/// A rejected source and fence are retried only when an admission input changes.
struct FailedAdmission {
    source: [u8; 32],
    drawing: Option<mod_api::drawing::DrawingSession>,
    settings: SettingsSeed,
    error: String,
}

/// Retains one failed candidate per enabled component without recompiling it on neighbor changes.
#[derive(Default)]
pub(super) struct Admissions {
    failed: BTreeMap<PathBuf, FailedAdmission>,
}

impl Admissions {
    /// Drops failures for identities that no longer belong to this bounded registration.
    pub(super) fn retain(&mut self, registration: &Registration) {
        self.failed.retain(|path, _| {
            registration
                .mods
                .iter()
                .any(|entry| entry.enabled && &entry.component == path)
        });
    }

    /// Prepares one captured preference input and caches only failures of those exact inputs.
    pub(super) fn prepare(
        &mut self,
        mut snapshot: SourceSnapshot,
        settings: Option<&SettingsSnapshot>,
    ) -> Result<Candidate, String> {
        let source = snapshot.identity;
        let path = snapshot.registration.component.clone();
        let drawing = snapshot.drawing_policy();
        let settings = snapshot.settings_seed(settings);
        snapshot.settings = settings.clone();
        if let Some(failed) = self.failed.get(&path)
            && failed.source == source
            && failed.drawing == drawing
            && failed.settings == settings
        {
            return Err(failed.error.clone());
        }
        let result = match &settings {
            Ok(_) => build_candidate_with_settings(snapshot, None),
            Err(error) => Err(error.clone()),
        };
        match &result {
            Ok(_) => {
                self.failed.remove(&path);
            }
            Err(error) => {
                self.failed.insert(
                    path,
                    FailedAdmission {
                        source,
                        drawing,
                        settings,
                        error: error.clone(),
                    },
                );
            }
        }
        result
    }
}
