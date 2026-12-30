pub(in crate::chunk) mod batching;
pub(crate) mod face_metric;
pub(crate) mod gamma_pass;
pub(in crate::chunk) mod liquid;
pub(crate) mod mixed;
pub(in crate::chunk) mod model;
pub(in crate::chunk) mod planar;
pub(in crate::chunk) mod residents;
pub(in crate::chunk) mod retirement;
pub(in crate::chunk) mod sort;
pub(in crate::chunk) mod visible_order;

/// Longer change histories fall back to rebuilding the transparent lists.
const MAX_LISTED_CHANGES: usize = 4096;
