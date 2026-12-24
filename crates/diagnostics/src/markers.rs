use render_model::{VisibilityKeyDelta, VisibilityKeyDigest};

pub const ACCEPTANCE_RUNTIME_METADATA: &str = "CINNABAR_ACCEPTANCE_RUNTIME_METADATA";
pub const AUDIO_WIRE_EVIDENCE: &str = "CINNABAR_AUDIO_WIRE_EVIDENCE";
pub const BUILD_COMMIT: &str = "CINNABAR_BUILD_COMMIT";
pub const ERROR_COUNTERS: &str = "CINNABAR_ERROR_COUNTERS";
pub const FAST_TRANSFER_PACKET_TRACE: &str = "CINNABAR_FAST_TRANSFER_PACKET_TRACE";
/// Log filter spec layered over the defaults and `RUST_LOG`; see `crate::logging`.
pub const LOG: &str = "CINNABAR_LOG";
/// `1` also writes each log event as JSON Lines beside the session log.
pub const LOG_JSON: &str = "CINNABAR_LOG_JSON";
pub const MOVEMENT_TRACE: &str = "CINNABAR_MOVEMENT_TRACE";
pub const MUTATION_COORDINATE: &str = "CINNABAR_MUTATION_COORDINATE";
pub const SHUTDOWN_COMPLETED: &str = "CINNABAR_SHUTDOWN_COMPLETED";
pub const SHUTDOWN_PHASE_MARKER: &str = "CINNABAR_SHUTDOWN_PHASE";
pub const SHUTDOWN_WATCHDOG_ARMED_MARKER: &str = "CINNABAR_SHUTDOWN_WATCHDOG_ARMED";
pub const SHUTDOWN_WATCHDOG_FIRED_MARKER: &str = "CINNABAR_SHUTDOWN_WATCHDOG_FIRED";
pub const TELEPORT_ACK: &str = "CINNABAR_TELEPORT_ACK";
pub const STAGE_PROFILE: &str = "CINNABAR_STAGE_PROFILE";
pub const STAGE_PROFILE_FRAMES: &str = "CINNABAR_STAGE_PROFILE_FRAMES";
pub const TRANSPARENT_SORT_COMMITTED: &str = "CINNABAR_TRANSPARENT_SORT_COMMITTED";
pub const VISIBILITY_SNAPSHOT: &str = "CINNABAR_VISIBILITY_SNAPSHOT";
pub const WORLD_READY: &str = "CINNABAR_WORLD_READY";
/// `0` keeps every world-stream poll on the frame thread, for same-binary comparisons.
pub const WORLD_SERVICE: &str = "CINNABAR_WORLD_SERVICE";

#[cfg(test)]
use client_ui::diagnostic_markers::{
    CRAFT_OBSERVATION, FAST_TRANSFER_ACTION, FORM_SHAPE_PROBE, LOADING_MILESTONE,
    USE_ON_IDENTITY_EVIDENCE,
};

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerContract {
    LogOnlyDiagnostic,
    EnvironmentVariable,
}

#[cfg(test)]
pub const EXPECTATIONS: &[(&str, MarkerContract)] = &[
    (
        ACCEPTANCE_RUNTIME_METADATA,
        MarkerContract::LogOnlyDiagnostic,
    ),
    (
        assets::carriers::startup::markers::ASSETS,
        MarkerContract::EnvironmentVariable,
    ),
    (AUDIO_WIRE_EVIDENCE, MarkerContract::EnvironmentVariable),
    (FORM_SHAPE_PROBE, MarkerContract::EnvironmentVariable),
    (CRAFT_OBSERVATION, MarkerContract::EnvironmentVariable),
    (
        USE_ON_IDENTITY_EVIDENCE,
        MarkerContract::EnvironmentVariable,
    ),
    (ERROR_COUNTERS, MarkerContract::LogOnlyDiagnostic),
    (FAST_TRANSFER_ACTION, MarkerContract::LogOnlyDiagnostic),
    (
        FAST_TRANSFER_PACKET_TRACE,
        MarkerContract::LogOnlyDiagnostic,
    ),
    (LOADING_MILESTONE, MarkerContract::LogOnlyDiagnostic),
    (LOG, MarkerContract::EnvironmentVariable),
    (LOG_JSON, MarkerContract::EnvironmentVariable),
    (MOVEMENT_TRACE, MarkerContract::EnvironmentVariable),
    (MUTATION_COORDINATE, MarkerContract::LogOnlyDiagnostic),
    (SHUTDOWN_COMPLETED, MarkerContract::LogOnlyDiagnostic),
    (SHUTDOWN_PHASE_MARKER, MarkerContract::LogOnlyDiagnostic),
    (
        SHUTDOWN_WATCHDOG_ARMED_MARKER,
        MarkerContract::LogOnlyDiagnostic,
    ),
    (
        SHUTDOWN_WATCHDOG_FIRED_MARKER,
        MarkerContract::LogOnlyDiagnostic,
    ),
    (TELEPORT_ACK, MarkerContract::EnvironmentVariable),
    (STAGE_PROFILE, MarkerContract::EnvironmentVariable),
    (STAGE_PROFILE_FRAMES, MarkerContract::EnvironmentVariable),
    (BUILD_COMMIT, MarkerContract::EnvironmentVariable),
    (
        TRANSPARENT_SORT_COMMITTED,
        MarkerContract::LogOnlyDiagnostic,
    ),
    (VISIBILITY_SNAPSHOT, MarkerContract::LogOnlyDiagnostic),
    (WORLD_READY, MarkerContract::LogOnlyDiagnostic),
    (WORLD_SERVICE, MarkerContract::EnvironmentVariable),
];

pub fn cumulative_counter_delta(current: u64, previous: u64) -> u64 {
    current.checked_sub(previous).unwrap_or(current)
}

pub fn visibility_digest_marker_fields(
    prefix: &str,
    digest: Option<VisibilityKeyDigest>,
) -> String {
    digest.map_or_else(
        || format!("{prefix}_valid=false {prefix}_count=null {prefix}_hash=null"),
        |digest| {
            format!(
                "{prefix}_valid=true {prefix}_count={} {prefix}_hash={:016x}",
                digest.count, digest.hash
            )
        },
    )
}

pub fn acceptance_runtime_metadata_marker(
    build_profile: &str,
    graphics: &render_model::GraphicsAdapterMetadata,
) -> String {
    format!(
        "{ACCEPTANCE_RUNTIME_METADATA}={}",
        serde_json::json!({
            "build_profile": build_profile,
            "requested_present_mode": graphics.requested_present_mode.as_str(),
            "effective_present_mode": graphics.effective_present_mode.as_str(),
            "present_mode_proven": graphics.present_mode_proven,
            "backend": graphics.backend,
            "adapter": graphics.adapter,
            "driver": graphics.driver,
            "driver_info": graphics.driver_info,
        })
    )
}

pub fn visibility_delta_marker_fields(prefix: &str, delta: Option<VisibilityKeyDelta>) -> String {
    delta.map_or_else(
        || {
            format!(
                "{prefix}_valid=false {prefix}_missing_count=null {prefix}_missing_hash=null {prefix}_extra_count=null {prefix}_extra_hash=null"
            )
        },
        |delta| {
            format!(
                "{prefix}_valid=true {prefix}_missing_count={} {prefix}_missing_hash={:016x} {prefix}_extra_count={} {prefix}_extra_hash={:016x}",
                delta.missing.count, delta.missing.hash, delta.extra.count, delta.extra.hash
            )
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    /// Every owned marker has one expectation, including startup environment inputs.
    fn expectation_table_is_unique_and_covers_every_owned_marker() {
        let names = EXPECTATIONS
            .iter()
            .map(|(name, _)| *name)
            .collect::<BTreeSet<_>>();
        assert_eq!(names.len(), EXPECTATIONS.len());
        let protocol_prefix = concat!("CINNABAR", "_");
        let declarations = [
            include_str!("markers.rs"),
            include_str!("../../../crates/client-ui/src/diagnostic_markers.rs"),
            include_str!("../../../crates/assets/src/carriers/startup/markers.rs"),
        ]
        .into_iter()
        .flat_map(|source| source.split("#[cfg(test)]").next().unwrap().split('"'))
        .filter(|value| value.starts_with(protocol_prefix))
        .collect::<BTreeSet<_>>();
        assert_eq!(names, declarations);
        assert!(EXPECTATIONS.contains(&(CRAFT_OBSERVATION, MarkerContract::EnvironmentVariable)));
        assert!(EXPECTATIONS.contains(&(FORM_SHAPE_PROBE, MarkerContract::EnvironmentVariable)));
        assert!(names.iter().all(|name| name.starts_with(protocol_prefix)));
    }
}
