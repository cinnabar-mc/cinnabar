//! Offline evidence contracts and comparisons. No client or server is launched here.

#![forbid(unsafe_code)]

#[cfg(feature = "compare")]
pub mod packets;
pub mod probes;
#[cfg(feature = "compare")]
pub mod rects;
pub mod scenario;
pub mod witness;

#[cfg(all(test, feature = "compare"))]
mod tests;
