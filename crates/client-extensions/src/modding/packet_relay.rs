//! The selected trusted packet mod: compiled off the frame thread, then run for each session on a
//! thread of its own that serves the session's packet relay.

use mod_host::{
    ModGrants,
    packet_mod::{CompiledPacketMod, Direction, PacketLink, PacketMod, SessionIdentity},
};
use protocol::{PacketRelay, RelayOutput, RelayPack};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
    },
    thread,
    time::Duration,
};

mod native_frame;

pub use native_frame::FrameOutput;
use native_frame::{FrameLink, NativeFrames};

/// How long a starting session waits for the selected packet mod to finish compiling before
/// it continues without it.
pub const PACKET_MOD_READY_WAIT: Duration = mod_host::packet_mod::PACKET_MOD_LOAD_DEADLINE;

/// Where the packet mod comes from and the authority it runs with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketModSelection {
    pub path: PathBuf,
    pub grants: ModGrants,
}

/// Compiles the selected packet mod in the background and hands each session a relay.
#[derive(Clone, Default)]
pub struct PacketModLoader {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    state: Mutex<LoaderState>,
    ready: Condvar,
    native_frame: Mutex<std::sync::Weak<FrameLink>>,
    panel_state: Mutex<std::sync::Weak<Mutex<Option<mod_host::packet_mod::panel::PanelHandle>>>>,
}

#[derive(Default)]
struct LoaderState {
    selection: Option<PacketModSelection>,
    compiled: Option<Result<Arc<CompiledPacketMod>, String>>,
    generation: u64,
    /// Identifies the latest program request, so a superseded compilation is discarded.
    compilation: u64,
    authority: Arc<AtomicBool>,
    outgoing: Option<Outgoing>,
}

/// A replaced program that the sessions already started keep running until the next join.
struct Outgoing {
    selection: PacketModSelection,
    id: Option<Arc<str>>,
}

impl LoaderState {
    /// Stops the sessions already handed a relay; later ones start under a fresh authority.
    fn revoke(&mut self) {
        self.outgoing = None;
        self.authority.store(false, Ordering::Release);
        self.authority = Arc::new(AtomicBool::new(self.selection.is_some()));
    }

    /// Changes what the next session runs while the started sessions keep their program.
    fn hand_over(
        &mut self,
        selection: Option<PacketModSelection>,
        compiled: Option<Arc<CompiledPacketMod>>,
    ) -> Option<Arc<CompiledPacketMod>> {
        self.compilation += 1;
        let replaced = std::mem::replace(&mut self.selection, selection);
        let retired = std::mem::replace(&mut self.compiled, compiled.map(Ok)).and_then(Result::ok);
        if self.outgoing.is_none() {
            self.outgoing = replaced.map(|selection| Outgoing {
                selection,
                id: retired
                    .as_ref()
                    .and_then(|program| program.id())
                    .map(Arc::from),
            });
        }
        if self.outgoing.is_none() {
            // No session runs, and the authority may still be the one an empty selection denied.
            self.revoke();
        }
        retired
    }
}

impl PacketModLoader {
    /// Captures the selected source's grants without waiting for compilation.
    pub fn selected_grants(&self) -> Option<ModGrants> {
        self.state()
            .selection
            .as_ref()
            .map(|selection| selection.grants.clone())
    }

    /// Selects the packet mod later sessions use and compiles it on a background thread; `None`
    /// clears it. Selecting the current source again keeps its compiled code.
    /// Returns the displaced executable owner for off-thread retirement.
    pub fn select(&self, selection: Option<PacketModSelection>) -> Option<Arc<CompiledPacketMod>> {
        let mut state = self.state();
        if state.selection == selection {
            return None;
        }
        state.selection.clone_from(&selection);
        state.revoke();
        state.generation += 1;
        state.compilation += 1;
        let retired = state.compiled.take().and_then(Result::ok);
        self.inner.ready.notify_all();
        let Some(selection) = selection else {
            return retired;
        };
        let compilation = state.compilation;
        drop(state);
        self.compile(selection, compilation);
        retired
    }

    /// Compiles `selection` on a background thread and keeps the result unless superseded.
    fn compile(&self, selection: PacketModSelection, compilation: u64) {
        let loader = self.clone();
        let compile = move || {
            let result = CompiledPacketMod::load(&selection.path, &selection.grants)
                .map(Arc::new)
                .map_err(|error| format!("{error:#}"));
            if let Err(error) = &result {
                tracing::warn!(
                    path = %selection.path.display(),
                    error,
                    "packet mod disabled"
                );
            }
            let mut state = loader.state();
            if state.compilation == compilation {
                state.compiled = Some(result);
                loader.inner.ready.notify_all();
            }
        };
        if let Err(error) = thread::Builder::new()
            .name("packet-mod-compile".into())
            .spawn(compile)
        {
            tracing::warn!(%error, "packet mod compile thread unavailable");
        }
    }

    /// A relay for one new session, or `None` when no packet mod is selected.
    pub fn session_relay(&self) -> Option<Arc<dyn PacketRelay>> {
        let mut state = self.state();
        if state.outgoing.is_some() {
            self.end_sessions(&mut state);
        }
        state.selection.as_ref()?;
        let relay =
            PacketModRelay::spawn(self.clone(), state.generation, Arc::clone(&state.authority));
        *self
            .inner
            .native_frame
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&relay.native_frame);
        *self
            .inner
            .panel_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(&relay.panel);
        Some(Arc::new(relay))
    }

    /// Publishes an already compiled source snapshot; no file is reopened on the frame thread.
    /// Returns the displaced executable owner for off-thread retirement.
    pub fn select_prepared(
        &self,
        selection: PacketModSelection,
        compiled: Arc<CompiledPacketMod>,
    ) -> Option<Arc<CompiledPacketMod>> {
        let mut state = self.state();
        state.selection = Some(selection);
        state.revoke();
        state.generation += 1;
        state.compilation += 1;
        let retired = state.compiled.replace(Ok(compiled)).and_then(Result::ok);
        self.inner.ready.notify_all();
        retired
    }

    /// Publishes what the next session runs, as [`Self::select_prepared`] does, while the sessions
    /// already started keep the replaced program until they end or [`Self::end_outgoing`] stops
    /// them.
    pub fn replace_prepared(
        &self,
        next: Option<(PacketModSelection, Arc<CompiledPacketMod>)>,
    ) -> Option<Arc<CompiledPacketMod>> {
        let (selection, compiled) = next.unzip();
        let retired = self.state().hand_over(selection, compiled);
        self.inner.ready.notify_all();
        retired
    }

    /// Compiles `selection`'s current file for the next session, as [`Self::select`] does, while
    /// the sessions already started keep the replaced program as in [`Self::replace_prepared`].
    pub fn replace(&self, selection: PacketModSelection) -> Option<Arc<CompiledPacketMod>> {
        let mut state = self.state();
        let retired = state.hand_over(Some(selection.clone()), None);
        let compilation = state.compilation;
        drop(state);
        self.compile(selection, compilation);
        retired
    }

    /// The source and grants of the replaced program that started sessions still run.
    pub fn outgoing(&self) -> Option<PacketModSelection> {
        let state = self.state();
        let outgoing = state.outgoing.as_ref()?;
        Some(outgoing.selection.clone())
    }

    /// Stops the sessions that still run a replaced program.
    pub fn end_outgoing(&self) {
        let mut state = self.state();
        if state.outgoing.is_some() {
            self.end_sessions(&mut state);
        }
    }

    /// Stops the mod in the sessions already handed a relay when `disabled` names its ID; their
    /// packets pass through unchanged from then on. The selection, its grants and its compiled
    /// code stay for the next session. Returns whether those sessions' mod was named.
    pub fn revoke_sessions(&self, disabled: impl FnOnce(&str) -> bool) -> bool {
        let mut state = self.state();
        let id = match (&state.outgoing, &state.compiled) {
            (Some(outgoing), _) => outgoing.id.as_deref(),
            (None, Some(Ok(compiled))) => compiled.id(),
            _ => None,
        };
        if !id.is_some_and(disabled) {
            return false;
        }
        self.end_sessions(&mut state);
        true
    }

    /// Revokes the sessions already started, with their native frames and panel.
    fn end_sessions(&self, state: &mut LoaderState) {
        state.revoke();
        let frames = std::mem::take(
            &mut *self
                .inner
                .native_frame
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if let Some(frames) = frames.upgrade() {
            frames.deactivate();
        }
        let panel = std::mem::take(
            &mut *self
                .inner
                .panel_state
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if let Some(panel) = panel.upgrade() {
            let panel = panel.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(panel) = panel {
                panel.deactivate();
            }
        }
    }

    /// The selected program's exchange with its ordinary guest, if both come from the same bytes
    /// of the component at `path`.
    pub fn link(&self, path: &Path, source: [u8; 32]) -> Option<Arc<PacketLink>> {
        let state = self.state();
        let selected = state
            .selection
            .as_ref()
            .is_some_and(|selection| selection.path == path);
        match &state.compiled {
            Some(Ok(compiled)) if selected && compiled.source_digest() == source => {
                Some(Arc::clone(compiled.link()))
            }
            _ => None,
        }
    }

    /// Waits up to `wait` for the selected packet mod's compiled code.
    fn compiled(&self, wait: Duration, generation: u64) -> Option<Arc<CompiledPacketMod>> {
        let state = self.state();
        let (mut state, _) = self
            .inner
            .ready
            .wait_timeout_while(state, wait, |state| {
                state.generation == generation
                    && state.selection.is_some()
                    && state.compiled.is_none()
            })
            .unwrap_or_else(PoisonError::into_inner);
        if state.generation != generation {
            return None;
        }
        let compiled = match &state.compiled {
            Some(Ok(compiled)) => Arc::clone(compiled),
            _ => return None,
        };
        state.outgoing = None;
        Some(compiled)
    }

    fn state(&self) -> std::sync::MutexGuard<'_, LoaderState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces obsolete native input and consumes a recent result without waiting for WASI.
    pub fn native_frame(&self, frame: Option<mod_host::NativeFrame>) -> Option<FrameOutput> {
        self.inner
            .native_frame
            .try_lock()
            .ok()?
            .upgrade()?
            .exchange(frame)
    }

    /// Avoids building player observations when no capable live packet session exists.
    pub fn native_frame_available(&self) -> bool {
        self.inner
            .native_frame
            .try_lock()
            .ok()
            .and_then(|link| link.upgrade())
            .is_some_and(|link| link.available())
    }
    /// Shares a live packet owner's grant-gated panel and raw-input mailbox.
    pub fn panel(&self) -> Option<mod_host::packet_mod::panel::PanelHandle> {
        let state = self.state();
        if !state.authority.load(Ordering::Acquire) {
            return None;
        }
        let panel = self
            .inner
            .panel_state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .upgrade()?;
        let handle = panel.lock().unwrap_or_else(PoisonError::into_inner).clone();
        handle.filter(|handle| handle.enabled())
    }
}

/// One call the session makes, answered by the packet mod's thread.
enum Request {
    Start {
        identity: SessionIdentity,
        client_data: String,
        startup: Vec<u8>,
        reply: SyncSender<Vec<RelayPack>>,
    },
    Batch {
        direction: Direction,
        startup: bool,
        body: Vec<u8>,
        reply: SyncSender<Option<Vec<u8>>>,
    },
    Tick {
        reply: SyncSender<RelayOutput>,
    },
    Stop,
    NativeFrame,
}

/// A session's relay. The instance lives on its own thread, so WASI never runs on the session's
/// async runtime and every call is serialized; a failed instance passes everything through.
struct PacketModRelay {
    requests: Sender<Request>,
    native_frame: Arc<FrameLink>,
    panel: Arc<Mutex<Option<mod_host::packet_mod::panel::PanelHandle>>>,
}

impl PacketModRelay {
    /// Starts the instance thread; it instantiates the packet mod when the session starts.
    fn spawn(loader: PacketModLoader, generation: u64, authority: Arc<AtomicBool>) -> Self {
        let (requests, receive) = mpsc::channel();
        let frames = Arc::new(NativeFrames::new(Arc::clone(&authority)));
        let native_frame = Arc::new(FrameLink::new(requests.clone(), Arc::clone(&frames)));
        let panel = Arc::new(Mutex::new(None));
        let worker_panel = Arc::clone(&panel);
        if let Err(error) = thread::Builder::new()
            .name("packet-mod".into())
            .spawn(move || {
                serve(
                    &loader,
                    receive,
                    generation,
                    &authority,
                    &frames,
                    &worker_panel,
                )
            })
        {
            tracing::warn!(%error, "packet mod thread unavailable; packets pass through");
        }
        Self {
            requests,
            native_frame,
            panel,
        }
    }

    /// Sends one request and waits for its answer; a stopped thread answers with `fallback`.
    fn ask<T>(&self, request: impl FnOnce(SyncSender<T>) -> Request, fallback: T) -> T {
        let (reply, answer) = mpsc::sync_channel(1);
        if self.requests.send(request(reply)).is_err() {
            return fallback;
        }
        answer.recv().unwrap_or(fallback)
    }

    fn batch(&self, direction: Direction, body: &[u8], startup: bool) -> Option<Vec<u8>> {
        let body = body.to_vec();
        self.ask(
            |reply| Request::Batch {
                direction,
                startup,
                body,
                reply,
            },
            None,
        )
    }
}

impl PacketRelay for PacketModRelay {
    fn start(
        &self,
        identity: &protocol::session_wire::SessionIdentity,
        client_data: &str,
        startup: &[u8],
    ) -> Vec<RelayPack> {
        let identity = SessionIdentity {
            display_name: identity.display_name.clone(),
            xuid: identity.xuid.clone(),
            uuid: identity.uuid.clone(),
        };
        let (client_data, startup) = (client_data.to_owned(), startup.to_vec());
        self.ask(
            |reply| Request::Start {
                identity,
                client_data,
                startup,
                reply,
            },
            Vec::new(),
        )
    }

    fn inbound(&self, body: &[u8]) -> Option<Vec<u8>> {
        self.batch(Direction::FromServer, body, false)
    }

    fn inbound_startup(&self, body: &[u8]) -> Option<Vec<u8>> {
        self.batch(Direction::FromServer, body, true)
    }

    fn outbound(&self, body: &[u8]) -> Option<Vec<u8>> {
        self.batch(Direction::FromClient, body, false)
    }

    fn tick(&self) -> RelayOutput {
        self.ask(|reply| Request::Tick { reply }, RelayOutput::default())
    }

    fn stop(&self) {
        self.native_frame.deactivate();
        if let Some(panel) = self
            .panel
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            panel.deactivate();
        }
        let _ = self.requests.send(Request::Stop);
    }
}

/// Answers the session's requests in order until it stops or goes away.
fn serve(
    loader: &PacketModLoader,
    requests: Receiver<Request>,
    generation: u64,
    authority: &AtomicBool,
    frames: &NativeFrames,
    panel: &Mutex<Option<mod_host::packet_mod::panel::PanelHandle>>,
) {
    let mut instance: Option<PacketMod> = None;
    let mut frame_epoch = None;
    for request in requests {
        if !authority.load(Ordering::Acquire)
            && let Some(mut old) = instance.take()
        {
            frames.deactivate();

            old.stop();
        }
        match request {
            Request::Start {
                identity,
                client_data,
                startup,
                reply,
            } => {
                instance = authority
                    .load(Ordering::Acquire)
                    .then(|| start(loader, generation))
                    .flatten();
                let packs = instance.as_mut().map_or_else(Vec::new, |instance| {
                    instance
                        .start(&identity, &client_data, &startup)
                        .unwrap_or_default()
                });
                frames.activate(instance.as_ref().is_some_and(PacketMod::has_native_frame));
                *panel.lock().unwrap_or_else(PoisonError::into_inner) =
                    instance.as_ref().and_then(PacketMod::panel);
                let packs = packs
                    .into_iter()
                    .filter(|_| authority.load(Ordering::Acquire))
                    .map(|pack| RelayPack {
                        archive: pack.archive,
                        above_server: pack.above_server,
                    })
                    .collect();
                let _ = reply.send(packs);
            }
            Request::Batch {
                direction,
                startup,
                body,
                reply,
            } => {
                frames.fence_guest_state();
                let replaced = instance.as_mut().and_then(|instance| {
                    if startup {
                        instance.on_startup_batch(&body)
                    } else {
                        instance.on_batch(direction, &body)
                    }
                    .ok()
                    .flatten()
                });
                if instance
                    .as_ref()
                    .is_some_and(|instance| !instance.is_active())
                {
                    frames.deactivate();
                }
                let _ = reply.send(replaced.filter(|_| authority.load(Ordering::Acquire)));
            }
            Request::Tick { reply } => {
                frames.fence_guest_state();
                let output = instance
                    .as_mut()
                    .and_then(|instance| instance.tick().ok())
                    .map_or_else(RelayOutput::default, |outbound| RelayOutput {
                        to_client: outbound.to_client,
                        to_server: outbound.to_server,
                    });
                if instance
                    .as_ref()
                    .is_some_and(|instance| !instance.is_active())
                {
                    frames.deactivate();
                }
                let _ = reply.send(if authority.load(Ordering::Acquire) {
                    output
                } else {
                    RelayOutput::default()
                });
            }
            Request::Stop => break,
            Request::NativeFrame => {
                if let Some(input) = frames.take_input()
                    && let Some(instance) = instance.as_mut()
                {
                    let output = input
                        .dispatch(&mut frame_epoch, |frame| {
                            let camera = instance.frame(frame)?;
                            let drawing = instance.render_frame(frame)?;
                            Ok::<_, anyhow::Error>((camera, drawing))
                        })
                        .ok()
                        .unwrap_or_default();
                    if instance.is_active() {
                        frames.complete_drawing(&input, output.1);
                        frames.complete(input, output.0);
                    } else {
                        frames.deactivate();
                    }
                }
            }
        }
    }
    frames.deactivate();

    if let Some(instance) = instance.as_mut() {
        instance.stop();
    }
}

/// Instantiates the selected packet mod for this session, or explains why the session runs
/// without it.
fn start(loader: &PacketModLoader, generation: u64) -> Option<PacketMod> {
    let Some(compiled) = loader.compiled(PACKET_MOD_READY_WAIT, generation) else {
        tracing::warn!("packet mod not ready; this session runs without it");
        return None;
    };
    compiled
        .instantiate()
        .inspect_err(|error| tracing::warn!(error = format!("{error:#}"), "packet mod disabled"))
        .ok()
}

#[cfg(test)]
mod tests;
