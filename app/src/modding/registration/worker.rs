//! Observation stays responsive while a separate worker admits guests or drains saves.

use super::*;
use sha2::{Digest, Sha256};
use std::time::Instant;

/// Distinguishes a complete admission from inputs that changed while retirement was pending.
pub(super) enum LoadResult {
    Ready(Update),
    Reobserve(u64),
}

/// Validates the observed preferences after saves drain, without admitting a different input.
pub(super) fn load_request(
    request: LoadRequest,
    settings: &Mutex<BTreeMap<PathBuf, SettingsSnapshot>>,
    admissions: &mut candidate::Admissions,
) -> LoadResult {
    for (entry, snapshot) in &request.sources {
        let Ok(snapshot) = snapshot else { continue };
        let current = settings
            .lock()
            .expect("mod settings snapshots")
            .get(&entry.component)
            .cloned();
        let actual = crate::modding::admission::settings_seed(
            entry.grants.settings,
            current.as_ref(),
            &entry.component,
        );
        if actual != snapshot.settings {
            return LoadResult::Reobserve(request.generation);
        }
    }
    let changes = request
        .sources
        .into_iter()
        .map(|(entry, snapshot)| Change {
            entry,
            result: snapshot
                .and_then(|snapshot| admissions.prepare(snapshot, None))
                .map(Box::new),
        })
        .collect();
    LoadResult::Ready(Update {
        generation: request.generation,
        registration: request.registration,
        changes,
    })
}

/// Captures one enabled entry's source for admission after capping managed authority.
///
/// A managed entry's grants are capped in place to its signed release before the source is read,
/// so the published selection, frame authority checks and the candidate hold the same grants and
/// never exceed the signed set. `now_ms` is the marketplace authority time.
pub(super) fn capture(
    observer: &mut source::Observer,
    entry: &mut Entry,
    marketplace: &launcher_host::marketplace::Guard,
    fences: &BTreeMap<PathBuf, super::super::admission::DrawingContext>,
    now: Instant,
    now_ms: u64,
) -> Result<SourceSnapshot, String> {
    super::super::marketplace::cap(&entry.component, &mut entry.grants, marketplace, now_ms);
    let mut snapshot = observer.source_snapshot(entry.clone(), now)?;
    if let Some(manifest) = marketplace
        .check(&entry.component, &snapshot.component, now_ms)
        .map_err(|error| error.to_string())?
    {
        let signed = super::super::marketplace::declarations(&snapshot.component, &manifest)?;
        let mut capped = entry.grants.clone();
        capped.cap(&signed);
        if capped != entry.grants {
            return Err("Marketplace authority changed while source bytes were checked.".into());
        }
        snapshot.signed_id = Some(manifest.slug.into());
    }
    snapshot.drawing = fences.get(&entry.component).cloned();
    Ok(snapshot)
}

/// Runs one coordinator and one bounded loader, sharing no guest instances with the frame.
#[allow(
    clippy::too_many_arguments,
    reason = "worker owns the bounded channels and shared authority"
)]
pub(super) fn run(
    directory: PathBuf,
    messages: Receiver<Message>,
    updates: Sender<Update>,
    retired: Receiver<Retired>,
    latest: Arc<AtomicU64>,
    desired: Arc<Mutex<Desired>>,
    settings: Arc<Mutex<BTreeMap<PathBuf, SettingsSnapshot>>>,
    drawing: Arc<Mutex<BTreeMap<PathBuf, super::super::admission::DrawingContext>>>,
    marketplace: Arc<launcher_host::marketplace::Guard>,
    poll_interval: std::time::Duration,
) {
    let (loads, receive_loads) = bounded::<LoadRequest>(1);
    let (results, receive_results) = bounded(1);
    let (fences, receive_fences) = crossbeam_channel::unbounded();
    let generation = latest.clone();
    let root = directory.clone();
    let current_settings = settings.clone();
    let loader=thread::Builder::new().name("local-mod-loader".into()).spawn(move || {
        let mut admissions = candidate::Admissions::default();
        loop {
            crossbeam_channel::select! {
                recv(receive_loads) -> request => {
                    let Ok(request)=request else {break};
                    if request.generation!=generation.load(Ordering::Acquire){continue;}
                    admissions.retain(&request.registration);
                    let requested = request.generation;
                    let result=after_retirement(&retired,||load_request(request,&settings,&mut admissions));
                    if requested==generation.load(Ordering::Acquire) {
                        let _=results.send(result);
                    }
                }
                recv(retired) -> host => {let Ok(host)=host else {break};host.dispose();}
                recv(receive_fences) -> fence => {let Ok(fence)=fence else {break};removal::finish(&retired,fence,&root,&generation);}
            }
        }
    });
    let Ok(loader) = loader else { return };
    let mut fingerprint = None;
    let mut installed = BTreeMap::new();
    let mut statuses: Vec<Status> = Vec::new();
    let mut request_id = String::new();
    let mut pending_load = None;
    let mut pending_update = None;
    let mut next_poll = Instant::now();
    let mut observer = source::Observer::default();
    let mut removal = removal::Pending::default();
    loop {
        let now = Instant::now();
        if now >= next_poll {
            next_poll = now + poll_interval;
            let observed = observer.observe(&directory.join(REGISTRATION_FILE), now);
            removal.observe(observed.request_id.as_deref());
            let mut registration = observed
                .result
                .unwrap_or_default()
                .unwrap_or_else(Registration::empty);
            registration.fence_admission();
            let mut digest = Sha256::new();
            digest.update(observed.fingerprint);
            let mut sources = Vec::new();
            let mut settings_inputs = BTreeMap::new();
            let fences = drawing.lock().expect("mod drawing fences").clone();
            for entry in registration.mods.iter_mut().filter(|entry| entry.enabled) {
                let mut snapshot = capture(
                    &mut observer,
                    entry,
                    &marketplace,
                    &fences,
                    now,
                    launcher_host::marketplace::now_ms(),
                );
                // Decoding read the file before this snapshot did, so its answer counts separately.
                digest.update([u8::from(entry.ordinary_only)]);
                match &snapshot {
                    Ok(snapshot) => digest.update(snapshot.identity),
                    Err(error) => digest.update(error.as_bytes()),
                }
                if snapshot.as_ref().map_or(true, |snapshot| {
                    snapshot.needs_admission(installed.get(&entry.component))
                }) {
                    if let Ok(snapshot) = &mut snapshot
                        && entry.grants.settings
                    {
                        let current = current_settings
                            .lock()
                            .expect("mod settings snapshots")
                            .get(&entry.component)
                            .cloned();
                        snapshot.settings = snapshot.settings_seed(current.as_ref());
                        settings_inputs.insert(entry.component.clone(), snapshot.settings.clone());
                    }
                    sources.push((entry.clone(), snapshot));
                }
            }
            observer.files.retain_observed();
            let current = (<[u8; 32]>::from(digest.finalize()), fences, settings_inputs);
            if fingerprint.as_ref() != Some(&current) {
                fingerprint = Some(current);
                let mut selection = desired.lock().expect("mod desired list");
                let generation = latest.fetch_add(1, Ordering::AcqRel) + 1;
                *selection = Desired {
                    generation,
                    registration: Some(registration.clone()),
                };
                drop(selection);
                request_id = registration.request_id.clone();
                pending_load = None;
                pending_update = None;
                if sources.is_empty() {
                    pending_update = Some(Update {
                        generation,
                        registration,
                        changes: Vec::new(),
                    });
                } else {
                    pending_load = Some(LoadRequest {
                        generation,
                        registration,
                        sources,
                    });
                }
            }
        }
        if let Some(request) = pending_load.take()
            && let Err(TrySendError::Full(request)) = loads.try_send(request)
        {
            pending_load = Some(request);
        }
        if let Some(update) = pending_update.take()
            && let Err(TrySendError::Full(update)) = updates.try_send(update)
        {
            pending_update = Some(update);
        }
        let message = crossbeam_channel::select! {
            recv(receive_results) -> result => {
                match result {
                    Ok(LoadResult::Ready(update))
                        if update.generation == latest.load(Ordering::Acquire) => {
                            pending_update = Some(update);
                        }
                    Ok(LoadResult::Reobserve(generation))
                        if generation == latest.load(Ordering::Acquire) => {
                            fingerprint = None;
                            pending_update = None;
                            next_poll = Instant::now();
                        }
                    Ok(_) => {}
                    Err(_) => break,
                }
                continue;
            }
            recv(messages) -> message => message,
            default(next_poll.saturating_duration_since(Instant::now())) => continue,
        };
        match message {
            Ok(Message::DrawingChanged) => next_poll = Instant::now(),
            Ok(Message::Acknowledge {
                generation,
                request_id: id,
                installed: accepted,
                statuses: changed,
            }) => {
                if generation != latest.load(Ordering::Acquire) {
                    continue;
                }
                installed = accepted;
                let current = desired.lock().expect("mod desired list");
                statuses.retain(|status| {
                    current.registration.as_ref().is_some_and(|registration| {
                        registration
                            .mods
                            .iter()
                            .any(|entry| entry.enabled && entry.component == status.component)
                    })
                });
                drop(current);
                for status in changed {
                    statuses.retain(|old| old.component != status.component);
                    statuses.push(status);
                }
                removal.applied(generation, id.clone(), &fences);
                let _ = status::write_json(
                    &directory.join(STATUS_FILE),
                    &StatusList::new(id, statuses.clone()),
                );
            }
            Ok(Message::Failed {
                component,
                error,
                reload,
            }) => {
                status::record_trap(&mut statuses, component, error, reload);
                let _ = status::write_json(
                    &directory.join(STATUS_FILE),
                    &StatusList::new(request_id.clone(), statuses.clone()),
                );
            }
            Ok(Message::Retry {
                generation,
                inactive,
            }) => {
                if generation != latest.load(Ordering::Acquire) {
                    continue;
                }
                for component in inactive {
                    installed.remove(&component);
                }
                fingerprint = None;
                next_poll = Instant::now();
            }
            Ok(Message::AwaitRetirement {
                selection,
                complete,
            }) => {
                removal.wait(latest.load(Ordering::Acquire), selection, complete, &fences);
                next_poll = Instant::now();
            }
            Ok(Message::Stop) | Err(_) => break,
        }
    }
    latest.fetch_add(1, Ordering::AcqRel);
    drop(receive_results);
    drop(loads);
    drop(fences);
    let _ = loader.join();
}
