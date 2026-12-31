//! The render world's device poll, after submission or a batch of swapchain-paced replays.
//!
//! A poll takes the device's fence and lifetime locks that submits and buffer writes also need,
//! so owners never poll themselves: completion and map callbacks fire here, and readers consume
//! what arrived by the previous frame's poll. With a render thread, the poll runs in the render
//! frame tail, after the render app is handed back and before the next render frame.
//!
//! The poll also bounds how far the CPU runs ahead of the GPU. Every queued frame keeps its
//! command lists, queue-write staging and indirect-validation buffers until the GPU finishes it.
//! A presented window waits on its swap chain, but hidden clients render with none, so without
//! this bound a join or another GPU-heavy process lets frames queue until the driver runs out of
//! memory.

use bevy::{
    ecs::system::SystemParam,
    prelude::{IntoScheduleConfigs, Res, ResMut, Resource, SubApp, SystemSet, warn},
    render::{
        Render, RenderSystems,
        render_resource::PollType,
        renderer::{
            FrameSubmission, FrameTailOnRenderThread, PendingCommandBuffers, RenderDevice,
            RenderFrameTail, RenderQueue, SubmitInFrameTail, render_system,
        },
    },
};
#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, PoisonError},
};

#[cfg(test)]
#[path = "device_poll_tests.rs"]
mod tests;
#[path = "device_poll/worker_gate.rs"]
pub(crate) mod worker_gate;
pub(crate) use worker_gate::WorkerSubmitGate;

/// Frames of GPU work that may still be queued or executing once a frame's poll returns. It is
/// above the two frames a swap chain queues, so presented windows never wait here.
pub(crate) const MAX_FRAMES_IN_FLIGHT: usize = 3;

/// Direct frames have no readbacks and are already paced by acquisition.
pub(crate) const DIRECT_POLL_BATCH: usize = MAX_FRAMES_IN_FLIGHT * 2;

/// Submission indices of the frames that may still be on the GPU, oldest first. Shared, so the poll
/// can run in the render frame tail after the render app is handed back.
#[derive(Resource, Default, Clone)]
pub(crate) struct FramesInFlight(pub(crate) Arc<Mutex<VecDeque<wgpu::SubmissionIndex>>>);

impl FramesInFlight {
    /// Records `submission`, the frame's last submission, and polls the device once: without
    /// blocking while at most [`MAX_FRAMES_IN_FLIGHT`] frames are outstanding, otherwise until
    /// the oldest one completes. Callbacks of every finished submission fire before it returns.
    ///
    /// Waiting on a frame the GPU already finished costs one fence read. Tracking completions to
    /// avoid it costs more: each callback reserves a submission index and flushes staged writes.
    pub(crate) fn finish_frame(
        &self,
        device: &wgpu::Device,
        submission: Option<wgpu::SubmissionIndex>,
    ) -> Result<wgpu::PollStatus, wgpu::PollError> {
        self.finish(device, submission, false)
            .map(|status| status.expect("scheduled frames always poll"))
    }

    /// Leave a short queue between polls, waiting only for the end of the oldest batch.
    #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
    fn finish_direct_frame(
        &self,
        device: &wgpu::Device,
        submission: Option<wgpu::SubmissionIndex>,
    ) -> Result<Option<wgpu::PollStatus>, wgpu::PollError> {
        self.finish(device, submission, true)
    }

    /// One wait covers a whole prefix, including when a scheduled frame interrupts a batch.
    fn finish(
        &self,
        device: &wgpu::Device,
        submission: Option<wgpu::SubmissionIndex>,
        direct: bool,
    ) -> Result<Option<wgpu::PollStatus>, wgpu::PollError> {
        let poll = {
            let mut frames = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(index) = submission {
                frames.push_back(index);
                if direct && frames.len() < DIRECT_POLL_BATCH {
                    return Ok(None);
                }
            }
            #[cfg(feature = "tracy")]
            if let Some(client) = tracy_client::Client::running() {
                use tracy_client::plot_name;
                client.plot(
                    plot_name!("render.tracked_submissions"),
                    frames.len() as f64,
                );
            }
            if frames.len() > MAX_FRAMES_IN_FLIGHT {
                let excess = frames.len() - MAX_FRAMES_IN_FLIGHT;
                PollType::Wait {
                    submission_index: frames.drain(..excess).next_back(),
                    timeout: None,
                }
            } else {
                PollType::Poll
            }
        };
        device.poll(poll).map(Some)
    }
}

/// Owners whose systems register completion callbacks or request readbacks after the graph.
///
/// Work these systems submit must go through [`PendingCommandBuffers::submit`], so the frame's
/// bound covers it.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FrameSubmissions;

/// Hooks run once each frame's last submission is made, before its poll may wait on the GPU.
#[derive(Resource, Default, Clone)]
pub(crate) struct FrameSubmitted(Option<Arc<Vec<SubmittedHook>>>);

type SubmittedHook = Arc<dyn Fn() + Send + Sync>;

impl FrameSubmitted {
    /// Runs `hook` after every later frame's submission, where the frame's poll runs.
    pub(crate) fn subscribe(&mut self, hook: impl Fn() + Send + Sync + 'static) {
        // A deferred poll keeps its frame's immutable subscriber list.
        Arc::make_mut(self.0.get_or_insert_with(Default::default)).push(Arc::new(hook));
    }

    /// Runs the subscriptions present when this frame was submitted.
    pub(crate) fn notify(&self) {
        if let Some(hooks) = &self.0 {
            for hook in hooks.iter() {
                hook();
            }
        }
    }
}

/// Installation marker. Only tests count polls, to prove there is exactly one per frame.
#[derive(Resource, Default, Debug, Clone)]
pub(crate) struct DevicePolls(#[cfg(test)] Arc<AtomicU64>);

impl DevicePolls {
    #[cfg(test)]
    pub(crate) fn count(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }
}

/// Completion callbacks and buffer maps for [`FrameSubmissions`] systems, which run after the
/// render graph. The graph's command buffers may be submitted later, in the render frame tail, so
/// this work waits for that submission instead of attaching to the previous frame's.
#[derive(SystemParam)]
pub struct FrameCompletion<'w> {
    queue: Res<'w, RenderQueue>,
    submission: Option<Res<'w, FrameSubmission>>,
}

impl FrameCompletion<'_> {
    /// Runs `callback` from a device poll once the GPU finishes this frame's submissions.
    pub fn on_frame_complete(&self, callback: impl FnOnce() + Send + 'static) {
        on_completion(&self.queue, self.submission.as_deref(), callback);
    }

    /// Runs `work`, such as a `map_async` request for a buffer this frame writes, once this
    /// frame's command buffers are submitted.
    pub fn after_submit(&self, work: impl FnOnce() + Send + 'static) {
        after_submission(self.submission.as_deref(), work);
    }

    /// An owned handle for helpers that register this work outside the system.
    pub fn work(&self) -> FrameWork {
        FrameWork {
            queue: self.queue.clone(),
            submission: self.submission.as_deref().cloned(),
        }
    }
}

/// Owned form of [`FrameCompletion`].
#[derive(Clone)]
pub struct FrameWork {
    queue: RenderQueue,
    submission: Option<FrameSubmission>,
}

impl FrameWork {
    /// Work for a render world that submits each frame before registering it.
    #[cfg(test)]
    pub(crate) fn immediate(queue: RenderQueue) -> Self {
        Self {
            queue,
            submission: None,
        }
    }

    /// Runs `callback` from a device poll once the GPU finishes this frame's submissions.
    pub fn on_frame_complete(&self, callback: impl FnOnce() + Send + 'static) {
        on_completion(&self.queue, self.submission.as_ref(), callback);
    }

    /// Runs `work` once this frame's command buffers are submitted.
    pub fn after_submit(&self, work: impl FnOnce() + Send + 'static) {
        after_submission(self.submission.as_ref(), work);
    }
}

/// Borrow the frame state for registration. Only deferred callbacks need to retain the queue.
fn on_completion(
    queue: &RenderQueue,
    submission: Option<&FrameSubmission>,
    callback: impl FnOnce() + Send + 'static,
) {
    if let Some(submission) = submission {
        let queue = queue.clone();
        submission.after_submit(move || {
            queue.on_submitted_work_done(callback);
        });
    } else {
        queue.on_submitted_work_done(callback);
    }
}

/// Register against the current submission without constructing an owned frame handle.
fn after_submission(submission: Option<&FrameSubmission>, work: impl FnOnce() + Send + 'static) {
    match submission {
        Some(submission) => submission.after_submit(work),
        None => work(),
    }
}

/// Keeps the render graph's submission on the render thread before the render app is handed
/// back, for diagnostics that submit their own work after the graph and time it.
#[derive(Resource, Default)]
pub(crate) struct SynchronousFrameSubmission;

/// Makes the render world submit every frame before the render app is handed back.
#[cfg(target_os = "macos")]
pub(crate) fn require_synchronous_submission(render_world: &mut bevy::prelude::World) {
    render_world.init_resource::<SynchronousFrameSubmission>();
    render_world.remove_resource::<SubmitInFrameTail>();
}

/// Idempotent, so every owner that relies on callbacks installs it.
pub(crate) fn install(render_app: &mut SubApp) {
    if render_app.world().contains_resource::<DevicePolls>() {
        return;
    }
    // Every completion callback and map request made after the graph goes through
    // FrameCompletion, so the graph's submission may move into the frame tail.
    if !render_app
        .world()
        .contains_resource::<SynchronousFrameSubmission>()
    {
        render_app.init_resource::<SubmitInFrameTail>();
    }
    crate::swap_chain::install(render_app);
    render_app
        .init_resource::<DevicePolls>()
        .init_resource::<FramesInFlight>()
        .init_resource::<FrameSubmitted>()
        .init_resource::<WorkerSubmitGate>()
        .configure_sets(
            Render,
            FrameSubmissions
                .in_set(RenderSystems::Render)
                .after(render_system),
        )
        .add_systems(
            Render,
            (
                poll_device
                    .in_set(RenderSystems::Render)
                    .after(FrameSubmissions),
                worker_gate::close_worker_submissions
                    .in_set(RenderSystems::Render)
                    .before(render_system),
                worker_gate::open_worker_submissions.in_set(FrameSubmissions),
            ),
        );
}

/// Runs callback from a device poll after all submissions made so far complete. Call it while
/// preparing the frame, before the render graph, to retire storage this frame no longer uses.
/// [`FrameSubmissions`] systems use [`FrameCompletion`] instead, which also waits for this frame's
/// submission.
pub(crate) fn on_frame_complete(queue: &RenderQueue, callback: impl FnOnce() + Send + 'static) {
    queue.on_submitted_work_done(callback);
}

/// Reads a reserved queue index with an empty submit; callback registration may reserve one too.
#[cfg(test)]
pub(crate) fn submission_marker(queue: &RenderQueue) -> u64 {
    let index = format!("{:?}", queue.submit([]).expect("native submission index"));
    index
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .expect("submission index")
}

/// Takes the frame's submission index here, where every submission of the frame is known, and
/// polls in the render frame tail when the render thread runs one: the poll and the callbacks it
/// fires need no render world, so the next extraction overlaps them. They still run before the
/// next render frame, so readers keep seeing what arrived by the previous frame's poll.
#[allow(clippy::too_many_arguments)]
pub(crate) fn poll_device(
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    pending: Option<ResMut<PendingCommandBuffers>>,
    frames: Res<FramesInFlight>,
    #[cfg(test)] polls: Res<DevicePolls>,
    tail: Option<Res<RenderFrameTail>>,
    on_render_thread: Option<Res<FrameTailOnRenderThread>>,
    tail_submission: Option<Res<FrameSubmission>>,
    submitted_hooks: Res<FrameSubmitted>,
) {
    let tail = tail.filter(|_| on_render_thread.is_some());
    // A graph submitted in the frame tail reports its index there, before this poll runs.
    let submitted = pending
        .map(ResMut::into_inner)
        .and_then(PendingCommandBuffers::take_submission);
    // Flush staged writes once if the graph supplied no index. Defer the flush with the graph.
    let deferred = tail_submission.filter(|_| tail.is_some() && submitted.is_none());
    let (submission, deferred) = match deferred {
        Some(state) => (None, Some((state.clone(), queue.clone()))),
        None => (submitted.or_else(|| queue.submit([])), None),
    };
    let Some(tail) = tail else {
        finish_submission(
            device.wgpu_device(),
            &frames,
            &submitted_hooks,
            submission,
            #[cfg(test)]
            &polls,
        );
        return;
    };
    let (device, frames) = (device.wgpu_device().clone(), frames.clone());
    #[cfg(test)]
    let polls = polls.clone();
    let submitted_hooks = submitted_hooks.clone();
    tail.defer(move || {
        let submission = match deferred {
            Some((state, queue)) => state.take_index().or_else(|| queue.submit([])),
            None => submission,
        };
        finish_submission(
            &device,
            &frames,
            &submitted_hooks,
            submission,
            #[cfg(test)]
            &polls,
        );
    });
}

/// Inline frames borrow their owners. Only the deferred tail needs owned handles.
fn finish_submission(
    device: &wgpu::Device,
    frames: &FramesInFlight,
    hooks: &FrameSubmitted,
    submission: Option<wgpu::SubmissionIndex>,
    #[cfg(test)] polls: &DevicePolls,
) {
    #[cfg(feature = "tracy")]
    let _span = bevy::log::info_span!("render.device_poll").entered();
    hooks.notify();
    if let Err(error) = frames.finish_frame(device, submission) {
        warn!(?error, "could not poll the render device");
    }
    #[cfg(test)]
    polls.0.fetch_add(1, Ordering::Relaxed);
}

/// Hold worker submissions behind the direct frame, then poll after its presentation.
#[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
pub(crate) fn defer_direct_poll(
    world: &bevy::prelude::World,
    tail: &RenderFrameTail,
    submission: FrameSubmission,
    (gate, completion): (Res<WorkerSubmitGate>, FrameCompletion),
    enqueue: impl FnOnce(),
    after_poll: impl FnOnce(web_time::Instant) + Send + 'static,
) {
    let queue = completion.queue.clone();
    worker_gate::close_worker_submissions(Res::clone(&gate));
    enqueue();
    worker_gate::open_worker_submissions(gate, completion);
    let device = world.resource::<RenderDevice>().wgpu_device().clone();
    let frames = world.resource::<FramesInFlight>().clone();
    let hooks = world.resource::<FrameSubmitted>().clone();
    #[cfg(test)]
    let polls = world.resource::<DevicePolls>().clone();
    tail.defer(move || {
        let index = submission.take_index().or_else(|| queue.submit([]));
        let started = web_time::Instant::now();
        hooks.notify();
        let result = frames.finish_direct_frame(&device, index);
        #[cfg(test)]
        if !matches!(result, Ok(None)) {
            polls.0.fetch_add(1, Ordering::Relaxed);
        }
        if let Err(error) = result {
            warn!(?error, "could not poll the render device");
        }
        after_poll(started);
    });
}
