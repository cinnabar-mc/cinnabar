//! The clips one evaluation samples, before and across controller blends.

/// A clip to sample, its blend weight, and the animation tick its controller state began.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WeightedClip {
    pub(crate) clip: usize,
    pub(crate) weight: f32,
    pub(crate) started_tick: u64,
    pub(crate) clock: crate::clock::Basis,
    /// Assigned once before posing, shared by every geometry this clip animates.
    pub(crate) time: f32,
    /// Loop ends the unwrapped time lies beyond.
    pub(crate) loop_ends: f32,
    pub(crate) blend: Option<ControllerBlend>,
}

/// A clip on one side of a shortest-path controller blend, sampled at full weight.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ControllerBlend {
    /// The blending controller's slot; each controller's sides compose on their own.
    pub(crate) controller: usize,
    pub(crate) incoming: bool,
    /// Progress from the outgoing to the incoming state.
    pub(crate) amount: f32,
}
