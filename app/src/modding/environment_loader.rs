//! Environment-selected component reloads prepare guests, fonts and UI together off-frame.

use super::{ModRuntime, RELOAD_INTERVAL, admission, registration::Retired};
use bevy::prelude::*;
use client_extensions::modding::font;
use client_shell::ui_resources::UiPresentationResource;
use crossbeam_channel::{Receiver, Sender, bounded, select};
use mod_host::{ModGrants, ModHost, SettingsSnapshot, packet_mod::CompiledPacketMod};
#[cfg(test)]
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, thread::JoinHandle, time::Instant};

mod inputs;

#[derive(Clone)]
pub(super) struct Source {
    pub(super) owner: mod_ui::PanelUiOwner,
    pub(super) location: mod_host::Source,
    pub(super) grants: ModGrants,
    pub(super) font: Option<PathBuf>,
    pub(super) ui: Option<PathBuf>,
}

impl Source {
    /// Retains loader consent so later component requests can restore authorized capabilities.
    pub(super) fn from_host(owner: mod_ui::PanelUiOwner, host: &ModHost) -> Self {
        Self {
            owner,
            location: host.source().clone(),
            grants: host.authorized_grants().clone(),
            font: None,
            ui: None,
        }
    }
}

struct Request {
    source: Source,
    previous: [u8; 32],
    settings: Option<SettingsSnapshot>,
    drawing: Option<admission::DrawingContext>,
    /// The packet selection's own grants, when it names this component.
    packets: Option<ModGrants>,
}
struct Update {
    drawing: Option<admission::DrawingContext>,
    source: Source,
    previous: [u8; 32],
    result: Result<admission::PreparedMod, String>,
    /// The changed component's packet callbacks, compiled from the same bytes as `result`.
    packets: Option<Arc<CompiledPacketMod>>,
}
/// What an update leaves for the worker to free, whether or not it was applied.
#[derive(Default)]
struct Displaced {
    host: Option<ModHost>,
    packets: Option<Arc<CompiledPacketMod>>,
}
enum Message {
    Updated(Box<Update>),
    Complete,
}

#[derive(Resource)]
pub(super) struct Loader {
    sources: Vec<Source>,
    requests: Option<Sender<Vec<Request>>>,
    results: Receiver<Message>,
    retired: Sender<Retired>,
    pending_retired: Vec<Retired>,
    thread: Option<JoinHandle<()>>,
    pending: bool,
    last_poll: Instant,
}

impl Loader {
    /// Starts one bounded worker for the already accepted environment component identities.
    pub(super) fn start(sources: Vec<Source>) -> Result<Self, String> {
        if sources.len() > mod_api::MAX_LOADED_MODS {
            return Err("environment component list exceeds the host limit".into());
        }
        let (requests, incoming) = bounded::<Vec<Request>>(1);
        // One outstanding batch contains at most MAX_LOADED_MODS results plus its completion.
        let (results, completed) = bounded(mod_api::MAX_LOADED_MODS + 1);
        let (retired, retiring) = bounded::<Retired>(mod_api::MAX_LOADED_MODS * 2);
        let thread = std::thread::Builder::new().name("mod-environment-loader".into())
            .spawn(move || {
                let mut state = WorkerState::default();
                loop {
                    select! {
                        recv(retiring) -> retired => match retired {
                            Ok(retired) => retired.dispose(),
                            Err(_) => break,
                        },
                        recv(incoming) -> batch => match batch {
                            Ok(batch) => {
                                state.retain_sources(&batch);
                                for request in batch {
                                    if let Some(update) = prepare(request, &mut state, Instant::now())
                                        && results.send(Message::Updated(Box::new(update))).is_err() {
                                        return;
                                    }
                                }
                                state.files.retain_observed();
                                if results.send(Message::Complete).is_err() { return; }
                            },
                            Err(_) => break,
                        }
                    }
                }
            }).map_err(|error| error.to_string())?;
        Ok(Self {
            sources,
            requests: Some(requests),
            results: completed,
            retired,
            pending_retired: Vec::new(),
            thread: Some(thread),
            pending: false,
            last_poll: Instant::now(),
        })
    }

    /// Hands retired resources back to the worker without joining their execution/settings lanes.
    fn retire(&mut self, retired: Retired) {
        if let Err(error) = self.retired.try_send(retired) {
            self.pending_retired.push(error.into_inner());
        }
    }
}

impl Drop for Loader {
    /// Joins the worker during client shutdown, after closing its bounded request lane.
    fn drop(&mut self) {
        self.requests.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The complete immutable inputs retained only when an admission is rejected.
#[derive(PartialEq, Eq)]
struct AttemptIdentity {
    source: [u8; 32],
    drawing: Option<admission::DrawingContext>,
    settings: admission::SettingsSeed,
}

type Attempts = BTreeMap<(mod_ui::PanelUiOwner, mod_host::Source), AttemptIdentity>;

/// Retains observations independently from rejected admission identities.
#[derive(Default)]
struct WorkerState {
    attempted: Attempts,
    files: mod_host::local_files::ObservationCache,
    packages: BTreeMap<std::path::PathBuf, mod_host::package::Observation>,
}

impl WorkerState {
    /// Drops package snapshots and failed attempts absent from this bounded request batch.
    fn retain_sources(&mut self, requests: &[Request]) {
        self.packages.retain(|path, _| requests.iter().any(|request| {
            matches!(&request.source.location, mod_host::Source::Package(current) if current == path)
        }));
        self.attempted.retain(|(owner, location), _| {
            requests.iter().any(|request| {
                request.source.owner == *owner && request.source.location == *location
            })
        });
    }
}

/// Captures one changed component and all explicit overrides before initializing its candidate.
fn prepare(request: Request, state: &mut WorkerState, now: Instant) -> Option<Update> {
    let key = (request.source.owner, request.source.location.clone());
    let mut candidate_identity = None;
    let mut packets = None;
    let result = (|| {
        let (bytes, hash, package) = match &request.source.location {
            mod_host::Source::Component(path) => {
                let snapshot = state
                    .files
                    .read(path, mod_host::MAX_COMPONENT_SOURCE_BYTES, now)
                    .map_err(|error| error.to_string())?;
                (snapshot.bytes, snapshot.digest, None)
            }
            mod_host::Source::Package(path) => {
                let package = state
                    .packages
                    .entry(path.clone())
                    .or_default()
                    .read(path, now)
                    .map_err(|error| format!("{error:#}"))?;
                (Arc::from([]), package.digest, Some(package))
            }
        };
        if hash == request.previous
            && !request
                .drawing
                .as_ref()
                .is_some_and(admission::DrawingContext::needs_restart)
        {
            return Ok(None);
        }
        let inputs = inputs::Inputs::read(&request, &mut state.files, now);
        let fingerprint = AttemptIdentity {
            source: inputs.fingerprint(&request, hash)?,
            drawing: request.drawing.clone(),
            settings: inputs.settings.clone(),
        };
        if state.attempted.get(&key) == Some(&fingerprint) {
            return Ok(None);
        }
        candidate_identity = Some(fingerprint);
        let font = inputs.font?.map(|snapshot| snapshot.bytes);
        let ui = inputs.ui?.map(|snapshot| snapshot.bytes);
        let settings = inputs.settings?;
        let settings = settings
            .as_ref()
            .map(|seed| (seed.path.as_path(), seed.json.as_str()));
        if hash != request.previous
            && let Some(grants) = &request.packets
            && mod_host::handles_packets(&bytes)
        {
            let program =
                CompiledPacketMod::compile(&bytes, grants).map_err(|error| format!("{error:#}"))?;
            packets = Some(Arc::new(program));
        }
        let prepared = match &request.source.location {
            mod_host::Source::Component(path) => admission::prepare(
                path,
                &bytes,
                request.source.grants.clone(),
                font.as_deref(),
                ui.as_deref(),
                settings,
                request.drawing.clone(),
            ),
            mod_host::Source::Package(path) => admission::prepare_package(
                path,
                package.expect("verified package snapshot").as_ref().clone(),
                request.source.grants.clone(),
                font.as_deref(),
                ui.as_deref(),
                settings,
                request.drawing.clone(),
            ),
        }?;
        Ok(Some(prepared))
    })();
    match result {
        Ok(None) => None,
        Ok(Some(prepared)) => Some(Update {
            drawing: request.drawing,
            source: request.source,
            previous: request.previous,
            result: Ok(prepared),
            packets,
        }),
        Err(error) => {
            if let Some(identity) = candidate_identity {
                state.attempted.insert(key, identity);
            }
            Some(Update {
                drawing: request.drawing,
                source: request.source,
                previous: request.previous,
                result: Err(error),
                packets: None,
            })
        }
    }
}

/// Publishes an accepted guest and both resources together before native input sampling.
fn apply(world: &mut World, update: Update) -> Displaced {
    let index = world.get_resource::<ModRuntime>().and_then(|runtime| {
        runtime
            .metadata
            .iter()
            .enumerate()
            .find_map(|(index, metadata)| {
                let host = runtime.hosts.host(index);
                (metadata.owner == update.source.owner
                    && metadata.registration.is_none()
                    && host.source() == &update.source.location
                    && host.source_digest() == update.previous
                    && admission::DrawingContext::capture(host) == update.drawing
                    && (!host.is_revoked() || host.needs_drawing_restart()))
                .then_some(index)
            })
    });
    let Some(index) = index else {
        return Displaced {
            host: update.result.ok().map(|prepared| prepared.host),
            packets: update.packets,
        };
    };
    let prepared = match update.result {
        Ok(prepared) => prepared,
        Err(error) => {
            warn!(
                "Cinnabar environment component reload rejected; previous guest retained: {error}"
            );
            return Displaced::default();
        }
    };
    let old = world.resource::<ModRuntime>().hosts.host(index);
    if prepared.host.settings_path().is_some()
        && prepared.host.settings_path() == old.settings_path()
        && prepared.host.settings_seed() != old.settings_snapshot()
    {
        // Successful preparation is never cached as a failed attempt, so the next
        // bounded poll retries this source with the current committed preferences.
        return Displaced {
            host: Some(prepared.host),
            packets: update.packets,
        };
    }
    let replaced_source = prepared.host.source_digest() != update.previous;
    let Some(mut presentation) = world.remove_resource::<UiPresentationResource>() else {
        return Displaced {
            host: Some(prepared.host),
            packets: update.packets,
        };
    };
    let retired = {
        let mut runtime = world.resource_mut::<ModRuntime>();
        runtime.replace_host(index, prepared, &mut presentation)
    };
    let mut displaced = Displaced {
        host: Some(retired),
        packets: update.packets,
    };
    world.insert_resource(presentation);
    if replaced_source
        && let mod_host::Source::Component(path) = &update.source.location
        && let Some(mut packets) = world.get_resource_mut::<super::packets::PacketMods>()
    {
        displaced.packets = packets.replace_environment(path, displaced.packets);
    }
    if let Some(mut cues) = world.get_resource_mut::<super::ModCueFeed>() {
        cues.0.clear();
    }
    super::registration::presentation::refresh_presentation(world);
    displaced
}

/// Polls bounded channels each frame; source reads, parsing, compilation and rasterization stay off-frame.
pub(super) fn poll(world: &mut World) {
    let Some(mut loader) = world.remove_resource::<Loader>() else {
        return;
    };
    while let Ok(message) = loader.results.try_recv() {
        match message {
            Message::Updated(update) => {
                let displaced = apply(world, *update);
                if let Some(host) = displaced.host {
                    loader.retire(host.into());
                }
                if let Some(program) = displaced.packets {
                    loader.retire(Retired::Packet(program));
                }
            }
            Message::Complete => loader.pending = false,
        }
    }
    for retired in std::mem::take(&mut loader.pending_retired) {
        loader.retire(retired);
    }
    if !loader.pending
        && loader.pending_retired.is_empty()
        && loader.last_poll.elapsed() >= RELOAD_INTERVAL
    {
        loader.last_poll = Instant::now();
        if let Some(runtime) = world.get_resource::<ModRuntime>() {
            let packets = world.get_resource::<super::packets::PacketMods>();
            let requests = loader
                .sources
                .iter()
                .filter_map(|source| {
                    let index = runtime.metadata.iter().position(|metadata| {
                        metadata.owner == source.owner && metadata.registration.is_none()
                    })?;
                    let host = runtime.hosts.host(index);
                    (host.source() == &source.location
                        && (!host.is_revoked() || host.needs_drawing_restart()))
                    .then(|| Request {
                        drawing: admission::DrawingContext::capture(host),
                        source: source.clone(),
                        previous: host.source_digest(),
                        settings: SettingsSnapshot::capture(host),
                        packets: packets
                            .and_then(|packets| packets.environment_grants(host.source())),
                    })
                })
                .collect();
            if let Some(sender) = &loader.requests
                && sender.try_send(requests).is_ok()
            {
                loader.pending = true;
            }
        }
    }
    world.insert_resource(loader);
}

#[cfg(test)]
mod tests;
