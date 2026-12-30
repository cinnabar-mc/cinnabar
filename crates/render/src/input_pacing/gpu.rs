//! Predicts GPU queue completion from nonblocking frame markers, keeping input ahead of work.

use super::{HISTORY, History, MARGIN, MAX_DELAY, MEDIAN, PacingModel};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[derive(Debug)]
struct Submission {
    id: u64,
    frame: u64,
    at: Instant,
}

/// A bounded queue model; measured completion reanchors predictions instead of accumulating drift.
#[derive(Debug, Default)]
pub(super) struct GpuPacing {
    execution: History,
    pending: VecDeque<Submission>,
    next: u64,
    completed: Option<Instant>,
    /// The newest render frame known to have left the GPU.
    settled: u64,
    display_sync: bool,
}

impl GpuPacing {
    /// Records whether the display owns frame admission and drawable backpressure.
    pub(super) fn set_display_sync(&mut self, display_sync: bool) {
        if self.display_sync != display_sync {
            self.reset_feedback();
        }
        self.display_sync = display_sync;
    }

    /// Drops predictions from a previous clock while keeping submission IDs unique.
    pub(super) fn reset_feedback(&mut self) {
        self.execution = History::default();
        self.pending.clear();
        self.completed = None;
    }

    /// Records submission order with bounded storage even if completion feedback stops.
    pub(super) fn submit(&mut self, frame: u64, at: Instant) -> u64 {
        self.next += 1;
        if self.pending.len() == HISTORY {
            self.pending.pop_front();
        }
        self.pending.push_back(Submission {
            id: self.next,
            frame,
            at,
        });
        self.next
    }

    /// Settles in-order work and reanchors remaining predictions to actual GPU completion.
    pub(super) fn complete(&mut self, id: u64, end: Instant, elapsed: Duration) {
        let Some(frame) = self
            .pending
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.frame)
        else {
            return;
        };
        while self.pending.front().is_some_and(|entry| entry.id <= id) {
            self.pending.pop_front();
        }
        self.completed = Some(end);
        self.settled = frame;
        if !elapsed.is_zero() && elapsed <= MAX_DELAY {
            self.execution.record(elapsed);
        }
    }

    /// As [`Self::complete`], for timestamps read back by render frame.
    #[cfg(any(target_os = "windows", test))]
    pub(super) fn complete_frame(&mut self, frame: u64, end: Instant, elapsed: Duration) {
        let last = self.pending.iter().rev().find(|entry| entry.frame == frame);
        if let Some(id) = last.map(|entry| entry.id) {
            self.complete(id, end, elapsed);
        }
    }

    /// Whether completions are measured and the queue, not the display, sets the pace.
    pub(super) fn live(&self) -> bool {
        !self.display_sync && self.completed.is_some()
    }

    /// Whether the GPU finishes frames faster than the main thread makes them, with at most one
    /// queued.
    pub(super) fn keeps_up(&self, cpu: &PacingModel) -> bool {
        let execution = self.execution.quantile(MEDIAN);
        let main = cpu.main.quantile(MEDIAN);
        self.pending.len() <= 1
            && execution
                .zip(main)
                .is_some_and(|(execution, main)| execution < main)
    }

    /// Starts the next update early enough to feed the GPU when the handed frame finishes.
    pub(super) fn deadline(
        &self,
        handed_frame: u64,
        handed: Instant,
        cpu: &PacingModel,
    ) -> Option<Instant> {
        // FIFO markers include display-dependent gaps, not just work that feeds the GPU.
        // Extrapolating those gaps postpones input across additional refreshes.
        if self.display_sync || self.settled >= handed_frame {
            return None;
        }
        let execution = self.execution.quantile(MEDIAN)?;
        let main = cpu.main.quantile(MEDIAN)?;
        let render = cpu.render_work.quantile(MEDIAN)?;
        let completed = self.completed?;
        if handed.saturating_duration_since(completed) > MAX_DELAY {
            return None;
        }
        let mut finish = completed;
        for entry in self
            .pending
            .iter()
            .filter(|entry| entry.frame < handed_frame)
        {
            finish = finish.max(entry.at) + execution;
        }
        // Once the render thread submits this frame, its CPU feeding work is already done.
        let submitted = self
            .pending
            .iter()
            .find(|entry| entry.frame == handed_frame)
            .map_or(handed + render, |entry| entry.at);
        finish = finish.max(submitted) + execution;
        let lead = main + render + MARGIN;
        let deadline = finish.checked_sub(lead)?;
        // Recover at most one extra GPU frame per update. A deep queue then drains over
        // several samples, even if feedback only became available after it filled.
        let recovery = execution + execution.saturating_sub(lead);
        let latest = handed.max(completed) + recovery;
        (deadline > handed).then_some(deadline.min(latest).min(handed + MAX_DELAY))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_poll::MAX_FRAMES_IN_FLIGHT;
    use crate::input_pacing::MIN_SAMPLES;

    /// Seeds both CPU and GPU histories without a wall-clock wait.
    fn model(now: Instant) -> (GpuPacing, PacingModel) {
        let mut gpu = GpuPacing::default();
        let mut cpu = PacingModel::default();
        for frame in 1..=HISTORY as u64 {
            cpu.main.record(Duration::from_millis(1));
            cpu.render.record(Duration::from_millis(1));
            cpu.render_work.record(Duration::from_millis(1));
            let id = gpu.submit(frame, now);
            gpu.complete(id, now, Duration::from_millis(4));
        }
        (gpu, cpu)
    }

    /// The render world returns before submission and the following render reports the poll.
    #[test]
    fn uncapped_input_drains_a_full_queue_without_periodic_stalls() {
        let main = Duration::from_micros(202);
        let render = Duration::from_millis(1);
        let tail = Duration::from_micros(339);
        let slow = Duration::from_micros(3_485);
        let execution = Duration::from_micros(1_968);
        let mut gpu = GpuPacing::default();
        let mut cpu = PacingModel::default();
        let start = Instant::now();
        let mut handed = start;
        let mut polled = handed;
        let mut submitted = handed;
        let mut queued = VecDeque::<(u64, Instant)>::new();
        let mut feeding = None;
        let mut waits = [Duration::ZERO; HISTORY * 3];
        let mut gpu_free = handed;
        for (index, wait) in waits.iter_mut().enumerate() {
            let frame = index as u64 + 1;
            cpu.main.record(main);
            if submitted <= handed
                && let Some(work) = feeding.take()
            {
                cpu.render_work.record(work);
            }
            let sample = gpu.deadline(frame, handed, &cpu).unwrap_or(handed);
            *wait = sample - handed;
            if let Some(work) = feeding {
                cpu.render_work.record(work);
            }
            while let Some(&(id, end)) = queued.front().filter(|(_, end)| *end <= polled) {
                gpu.complete(id, end, execution);
                queued.pop_front();
            }

            // Reproduce the slow preparation seen when a wait spans the entire render.
            let rendering = handed.max(polled);
            let work = if sample >= rendering + slow {
                slow
            } else {
                render
            };
            feeding = Some(work);
            submitted = rendering + work;
            let returned = submitted - tail;
            let id = gpu.submit(frame, returned);
            gpu_free = submitted.max(gpu_free) + execution;
            queued.push_back((id, gpu_free));
            polled = if queued.len() > MAX_FRAMES_IN_FLIGHT {
                submitted.max(queued[0].1)
            } else {
                submitted
            };
            handed = returned.max(sample + main);
        }
        assert!(waits.iter().all(|&wait| wait <= execution), "{waits:?}");
        assert_eq!(&waits[2 * HISTORY..], &[execution - main; HISTORY]);
        assert_eq!(gpu_free, start + render + execution * waits.len() as u32);
        assert_eq!(gpu_free, handed + render + MARGIN);
    }

    #[test]
    fn a_single_feeding_stall_keeps_pacing_but_a_sustained_slowdown_retrains_it() {
        let now = Instant::now();
        let (mut gpu, mut cpu) = model(now);
        gpu.submit(33, now);
        let slow = Duration::from_millis(3);
        cpu.render_work.record(slow);
        assert_eq!(
            gpu.deadline(34, now, &cpu),
            Some(now + Duration::from_millis(5))
        );
        for _ in 1..MIN_SAMPLES {
            cpu.render_work.record(slow);
        }
        assert_eq!(
            gpu.deadline(34, now, &cpu),
            Some(now + Duration::from_millis(3))
        );
    }

    #[test]
    fn a_gpu_speedup_immediately_releases_the_old_deadline() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        let id = gpu.submit(33, now);
        let end = now + Duration::from_millis(1);
        gpu.complete(id, end, end - now);
        assert_eq!(gpu.deadline(34, end, &cpu), None);
    }

    #[test]
    fn cpu_completion_does_not_hide_pending_gpu_work() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        gpu.submit(33, now);
        assert_eq!(
            gpu.deadline(34, now, &cpu),
            Some(now + Duration::from_millis(5))
        );
        // Racing submission of the handed frame must not count it twice.
        gpu.submit(34, now + Duration::from_millis(1));
        assert_eq!(
            gpu.deadline(34, now, &cpu),
            Some(now + Duration::from_millis(5))
        );
    }

    #[test]
    fn submitted_handed_frame_does_not_predict_its_cpu_work_again() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        gpu.submit(33, now + Duration::from_millis(1));
        assert_eq!(
            gpu.deadline(33, now + Duration::from_millis(2), &cpu),
            None,
            "the submitted frame finishes within the next frame's CPU work and margin"
        );
    }

    #[test]
    fn submitted_handed_frame_still_waits_for_earlier_gpu_work() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        gpu.submit(33, now);
        gpu.submit(34, now + Duration::from_millis(1));
        assert_eq!(
            gpu.deadline(34, now + Duration::from_millis(2), &cpu),
            Some(now + Duration::from_millis(5))
        );
    }

    #[test]
    fn submitted_handed_frame_uses_a_later_measured_submission() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        // The main thread may be preempted between handoff and reading the queue model.
        gpu.submit(33, now + Duration::from_millis(3));
        assert_eq!(
            gpu.deadline(33, now + Duration::from_millis(1), &cpu),
            Some(now + Duration::from_millis(4))
        );
    }

    #[test]
    fn measured_completion_reanchors_without_repeated_correction() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        let first = gpu.submit(33, now);
        let second = gpu.submit(34, now + Duration::from_millis(1));
        gpu.complete(
            first,
            now + Duration::from_millis(5),
            Duration::from_millis(4),
        );
        let deadline = gpu.deadline(35, now + Duration::from_millis(2), &cpu);
        gpu.complete(
            second,
            now + Duration::from_millis(9),
            Duration::from_millis(4),
        );
        assert_eq!(
            deadline,
            gpu.deadline(35, now + Duration::from_millis(2), &cpu)
        );
        assert_eq!(deadline, Some(now + Duration::from_millis(10)));
    }

    /// Readbacks can skip frames, so one frame's end settles it and everything queued before it.
    #[test]
    fn a_completed_frame_settles_only_the_queue_up_to_it() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        for frame in 33..=35 {
            gpu.submit(frame, now);
        }
        let end = now + Duration::from_millis(8);
        gpu.complete_frame(34, end, Duration::from_millis(4));
        assert_eq!(gpu.pending.len(), 1);
        let deadline = gpu.deadline(36, end, &cpu);
        assert_eq!(deadline, Some(end + Duration::from_millis(5)));
        gpu.complete_frame(34, end + Duration::from_millis(9), Duration::from_millis(4));
        assert_eq!(gpu.deadline(36, end, &cpu), deadline, "already settled");
    }

    #[test]
    fn stale_or_missing_feedback_never_blocks_input() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        assert_eq!(gpu.deadline(33, now + MAX_DELAY * 2, &cpu), None);
        for frame in 33..333 {
            gpu.submit(frame, now);
        }
        assert_eq!(gpu.pending.len(), HISTORY);
        let empty = GpuPacing::default();
        assert_eq!(empty.deadline(1, now, &cpu), None);
    }

    #[test]
    fn fifo_feedback_never_adds_a_gpu_admission_deadline() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        gpu.set_display_sync(true);
        for frame in 33..65 {
            let id = gpu.submit(frame, now);
            gpu.complete(id, now, Duration::from_millis(20));
        }
        gpu.submit(65, now);
        assert_eq!(gpu.deadline(66, now, &cpu), None);
    }

    #[test]
    fn changing_display_sync_drops_prediction_history_and_stale_feedback() {
        let now = Instant::now();
        let (mut gpu, cpu) = model(now);
        gpu.set_display_sync(true);
        for frame in 33..65 {
            let id = gpu.submit(frame, now);
            gpu.complete(id, now, Duration::from_millis(20));
        }
        let stale = gpu.submit(65, now);
        gpu.set_display_sync(false);
        let fresh = gpu.submit(66, now);
        assert!(
            fresh > stale,
            "old feedback must not alias a new submission"
        );
        gpu.complete(stale, now, Duration::from_millis(20));
        assert_eq!(gpu.pending.len(), 1);
        assert_eq!(gpu.deadline(67, now, &cpu), None);
        for frame in 67..99 {
            let id = gpu.submit(frame, now);
            gpu.complete(id, now, Duration::from_millis(4));
        }
        assert_eq!(
            gpu.deadline(99, now, &cpu),
            Some(now + Duration::from_millis(2))
        );
    }
}
