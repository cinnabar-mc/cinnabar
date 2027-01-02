//! The plain-text performance report a player pastes into a bug report.
//!
//! Callers sample the machine and pass what they know; missing facts print as `not reported`.
//! Every line goes through the shared redaction rules before it leaves this module.

use crash_report::redact::{Learned, PLACEHOLDER};
use render_model::{UiPublicationCounts, UiRebuildCause};
use std::time::Duration;

mod frame_map;
#[cfg(test)]
mod tests;

pub use frame_map::{FrameMap, FrameTimes, LaneStages, LimitingLane, StageRow};

const NOT_REPORTED: &str = "not reported";
/// A median frame this close to the cap counts as holding it.
const CAP_TOLERANCE: f64 = 1.1;
/// The share of a median frame one processor must fill to be named the bottleneck.
const BOUND_SHARE: f64 = 0.6;
/// The share of the refresh rate the 1% low must reach for a healthy verdict.
const STEADY_SHARE: f64 = 0.75;
/// Refresh rate assumed when the display reports none.
const DEFAULT_REFRESH_HZ: f64 = 60.0;
/// Shorter stage times would print as `0.00 ms`.
const SHORTEST_SHOWN: Duration = Duration::from_micros(5);
/// Rebuild causes listed after the HUD publication counts.
const TOP_REBUILD_CAUSES: usize = 3;

/// Everything one report prints.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PerformanceReport {
    pub build: Build,
    pub hardware: Hardware,
    pub display: Display,
    pub settings: Settings,
    /// `None` before the first measured frame.
    pub recent: Option<Recent>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Build {
    pub product: String,
    pub version: String,
    pub commit: String,
    pub profile: String,
    pub os: String,
    pub arch: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hardware {
    pub cpu: Option<String>,
    pub threads: Option<usize>,
    pub memory_bytes: Option<u64>,
    pub power: Option<String>,
    /// Every adapter the probed graphics APIs listed.
    pub adapters: Vec<Adapter>,
    pub chosen: Option<Adapter>,
    /// The renderer's own statement of what it requested, chose and why.
    pub selection: Option<String>,
    /// Dedicated memory of the chosen adapter; `None` when shared or unreported.
    pub video_memory_bytes: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Adapter {
    pub name: String,
    pub backend: String,
    /// The device type, such as `DiscreteGpu`.
    pub kind: String,
    /// The PCI vendor and device IDs; zeros where the API reports none.
    pub pci: [u32; 2],
    pub driver: String,
    pub driver_info: String,
    pub software: bool,
    /// Metal times each pass from vertex start to fragment end, so pass times overlap.
    pub metal: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Display {
    pub refresh_hz: Option<f64>,
    pub resolution: Option<[u32; 2]>,
    pub window_mode: String,
    pub present_mode: String,
    pub frame_latency: Option<u32>,
    /// What the platform reported and the player's setting.
    pub vrr: String,
    /// The shortest frame VSync or the frame limit allows; `None` when uncapped.
    pub frame_cap: Option<Duration>,
    /// The driver or display holds frames at the refresh rate with VSync off.
    pub held_at_refresh: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub in_world: bool,
    pub requested_render_distance: Option<i32>,
    pub granted_render_distance: Option<i32>,
    pub requested_msaa: Option<u32>,
    pub actual_msaa: Option<u32>,
    pub render_scale_percent: Option<u8>,
    /// The saved percentage, while dynamic resolution chooses `render_scale_percent`.
    pub dynamic_render_scale_maximum: Option<u8>,
    pub active_mods: usize,
    pub renderer: String,
    pub terrain: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Percentiles {
    pub median: Duration,
    pub p99: Duration,
}

/// Menu and loading frames, which run under their own frame cap.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MenuFrames {
    pub covered: Duration,
    pub average_fps: f64,
    pub one_percent_low_fps: f64,
    pub frame: Percentiles,
}

/// One replay path's attempts, grouped by the first cause of each fallback.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReplayCounts {
    pub hits: u64,
    pub misses: Vec<(&'static str, u64)>,
}

impl ReplayCounts {
    /// Summarize the hit rate and the three most frequent fallback reasons.
    fn summary(&self, label: &str) -> Option<String> {
        let attempts = self.hits + self.misses.iter().map(|(_, count)| count).sum::<u64>();
        if attempts == 0 {
            return None;
        }
        let mut line = format!(
            "{label}: {}/{attempts} hit ({:.1}%)",
            self.hits,
            self.hits as f64 * 100.0 / attempts as f64
        );
        let mut misses = self.misses.clone();
        misses.retain(|(_, count)| *count != 0);
        misses.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        if !misses.is_empty() {
            let top = misses
                .into_iter()
                .take(3)
                .map(|(name, count)| format!("{name} {count}"))
                .collect::<Vec<_>>();
            line.push_str(&format!(" (top misses: {})", top.join(", ")));
        }
        Some(line)
    }
}

/// Gameplay frames, or menu and loading frames when there were no others.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recent {
    pub menus_only: bool,
    /// The menu and loading frames left out of everything else here.
    pub menus: Option<MenuFrames>,
    pub covered: Duration,
    pub average_fps: f64,
    pub one_percent_low_fps: f64,
    pub frame: Percentiles,
    pub main: Option<Percentiles>,
    pub render: Option<Percentiles>,
    pub gpu: Option<Percentiles>,
    /// Mean time per frame, slowest first.
    pub slowest_stages: Vec<(String, Duration)>,
    /// The passes to list from the latest individually timed GPU frame, slowest first.
    pub gpu_passes: Vec<(String, Duration)>,
    pub ui_publications: UiPublicationCounts,
    pub fast_replay: ReplayCounts,
    pub raw_hal: ReplayCounts,
    pub slow_frames: u64,
    pub hitches: u64,
    pub hard_hitches: u64,
    /// `None` without a hard hitch.
    pub hard_hitch_means: Option<HardHitchMeans>,
    pub frame_map: FrameMap,
}

/// Mean times per hard hitch.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HardHitchMeans {
    pub main: Duration,
    pub between_updates: Duration,
    /// Overlaps the other times.
    pub surface_wait: Duration,
    /// Every stage timed before the main update ended, then those timed after it, slowest first.
    pub slowest_stages: Vec<(String, Duration)>,
    pub stages_after_main: Vec<(String, Duration)>,
}

/// What limited the median frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bottleneck {
    SoftwareRendering,
    FrameCapped,
    DisplayCapped,
    Healthy,
    CpuBound,
    GpuBound,
    /// Nothing measured fills the frame, such as when the adapter cannot time GPU work.
    Unclear,
}

impl Bottleneck {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SoftwareRendering => "Software rendering",
            Self::FrameCapped => "Frame-capped / VSync",
            Self::DisplayCapped => {
                "Display/driver-capped (held at display refresh with V-Sync off; check GPU driver Vertical Sync or G-SYNC settings)"
            }
            Self::Healthy => "Healthy",
            Self::CpuBound => "CPU-bound",
            Self::GpuBound => "GPU-bound",
            Self::Unclear => "Unclear",
        }
    }
}

/// One line; `version` is appended after redaction because the IPv4 rule matches some drivers.
struct Line {
    text: String,
    version: String,
}

impl From<String> for Line {
    fn from(text: String) -> Self {
        Self {
            text,
            version: String::new(),
        }
    }
}

impl From<&str> for Line {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl PerformanceReport {
    /// What limited the recent frames, or `None` before any were measured.
    #[must_use]
    pub fn bottleneck(&self) -> Option<Bottleneck> {
        let recent = self.recent.as_ref()?;
        if self
            .hardware
            .chosen
            .as_ref()
            .is_some_and(|adapter| adapter.software)
        {
            return Some(Bottleneck::SoftwareRendering);
        }
        let frame = recent.frame.median.as_secs_f64();
        if self.holds_cap(recent) {
            return Some(Bottleneck::FrameCapped);
        }
        if self.display.held_at_refresh {
            return Some(Bottleneck::DisplayCapped);
        }
        let refresh = self.display.refresh_hz.unwrap_or(DEFAULT_REFRESH_HZ);
        if recent.average_fps >= refresh && recent.one_percent_low_fps >= refresh * STEADY_SHARE {
            return Some(Bottleneck::Healthy);
        }
        let median = |times: Option<Percentiles>| {
            times.map_or(0.0, |times: Percentiles| times.median.as_secs_f64())
        };
        // The main and render threads run side by side, so the longer one sets the CPU's pace.
        let cpu = median(recent.main).max(median(recent.render));
        let gpu = median(recent.gpu);
        Some(if cpu.max(gpu) < frame * BOUND_SHARE {
            Bottleneck::Unclear
        } else if gpu >= cpu {
            Bottleneck::GpuBound
        } else {
            Bottleneck::CpuBound
        })
    }

    /// Whether the median frame is as short as VSync or the frame limit allows. A much shorter
    /// one was measured under another cap, such as gameplay reported from a menu.
    fn holds_cap(&self, recent: &Recent) -> bool {
        let median = recent.frame.median;
        self.display.frame_cap.is_some_and(|cap| {
            median <= cap.mul_f64(CAP_TOLERANCE) && median >= cap.div_f64(CAP_TOLERANCE)
        })
    }

    /// The redacted report. `home` is the player's home directory. A line too deeply escaped to
    /// redact safely is withheld whole.
    #[must_use]
    pub fn text(&self, home: Option<&str>) -> String {
        let lines = self.lines();
        let mut learned = Learned::default();
        if let Some(home) = home {
            learned.home(home);
        }
        for line in &lines {
            // A line that fails here fails below too, where it is withheld.
            let _ = learned.text(&line.text);
        }
        let redactor = learned.redactor();
        let mut out = String::new();
        for line in lines {
            out.push_str(redactor.text(&line.text).as_deref().unwrap_or(PLACEHOLDER));
            out.push_str(&line.version);
            out.push('\n');
        }
        out
    }

    fn lines(&self) -> Vec<Line> {
        let mut lines = vec![format!("{} performance report", self.build.product).into()];
        self.build.append(&mut lines);
        self.hardware.append(&mut lines);
        self.display.append(&mut lines);
        self.settings.append(&mut lines);
        lines.push("".into());
        lines.push("[Last 60 seconds]".into());
        let metal = self
            .hardware
            .chosen
            .as_ref()
            .is_some_and(|adapter| adapter.metal);
        match &self.recent {
            Some(recent) => recent.append(metal, &mut lines),
            None => lines.push("No focused frames measured yet".into()),
        }
        lines.push("".into());
        lines.push("[Bottleneck]".into());
        lines.push(
            self.bottleneck()
                .map_or("Not enough data", Bottleneck::label)
                .into(),
        );
        if let (Some(recent), Some(lane)) = (&self.recent, self.limiting_lane()) {
            lines.push("".into());
            lines.push("[Critical-path frame map]".into());
            recent.frame_map.append(lane, recent, &mut lines);
        }
        lines
    }
}

impl Build {
    fn append(&self, lines: &mut Vec<Line>) {
        lines.push("".into());
        lines.push("[Build & OS]".into());
        lines.push(
            format!(
                "Version: {} | commit {} | {}",
                self.version, self.commit, self.profile
            )
            .into(),
        );
        lines.push(format!("OS: {} | {}", self.os, self.arch).into());
    }
}

impl Hardware {
    fn append(&self, lines: &mut Vec<Line>) {
        lines.push("".into());
        lines.push("[Hardware]".into());
        lines.push(
            format!(
                "CPU: {} | threads {}",
                or_not_reported(self.cpu.as_deref()),
                or_not_reported(self.threads)
            )
            .into(),
        );
        lines.push(format!("RAM: {}", or_not_reported(self.memory_bytes.map(gib))).into());
        if let Some(power) = &self.power {
            lines.push(format!("Power: {power}").into());
        }
        lines.push("GPUs found:".into());
        if self.adapters.is_empty() {
            lines.push(format!("- {NOT_REPORTED}").into());
        }
        lines.extend(self.adapters.iter().map(|adapter| adapter.line("- ")));
        lines.push(self.chosen.as_ref().map_or_else(
            || format!("GPU used: {NOT_REPORTED}").into(),
            |adapter| adapter.line("GPU used: "),
        ));
        if let Some(selection) = &self.selection {
            lines.push(selection.lines().collect::<Vec<_>>().join(" ").into());
        }
        lines.push(
            format!(
                "VRAM: {}",
                self.video_memory_bytes
                    .map_or_else(|| "shared or not reported".to_owned(), gib)
            )
            .into(),
        );
        lines.push(
            format!(
                "Software adapter: {}",
                or_not_reported(self.chosen.as_ref().map(|adapter| if adapter.software {
                    "yes"
                } else {
                    "no"
                }))
            )
            .into(),
        );
    }
}

impl Adapter {
    fn line(&self, label: &str) -> Line {
        let mut line = Line::from(format!(
            "{label}{} | {} | {}",
            self.name, self.backend, self.kind
        ));
        // A colon between the IDs would read as a host and port, and be redacted.
        let [vendor, device] = self.pci;
        if vendor != 0 {
            line.text
                .push_str(&format!(" | PCI {vendor:#06x}/{device:#06x}"));
        }
        if !self.driver_info.is_empty() {
            line.text.push_str(" | ");
            line.text.push_str(&self.driver_info);
        }
        line.text.push_str(" | driver ");
        if self.driver.is_empty() {
            line.text.push_str(NOT_REPORTED);
        } else if self
            .driver
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        {
            line.version.clone_from(&self.driver);
        } else {
            line.text.push_str(&self.driver);
        }
        line
    }
}

impl Display {
    fn append(&self, lines: &mut Vec<Line>) {
        lines.push("".into());
        lines.push("[Display]".into());
        lines.push(
            format!(
                "Refresh rate: {} | window {} | {}",
                or_not_reported(self.refresh_hz.map(|hz| format!("{hz:.2} Hz"))),
                or_not_reported(
                    self.resolution
                        .map(|[width, height]| format!("{width}x{height}"))
                ),
                self.window_mode
            )
            .into(),
        );
        lines.push(
            format!(
                "Present mode: {} | frame latency {} | VRR: {}",
                self.present_mode,
                or_not_reported(self.frame_latency),
                self.vrr
            )
            .into(),
        );
        lines.push(
            format!(
                "Frame cap: {}",
                self.frame_cap.map_or_else(
                    || "none".to_owned(),
                    |cap| format!("{:.0} FPS", 1.0 / cap.as_secs_f64())
                )
            )
            .into(),
        );
    }
}

impl Settings {
    fn append(&self, lines: &mut Vec<Line>) {
        lines.push("".into());
        lines.push("[Settings]".into());
        lines.push(
            format!(
                "Scene: {}",
                if self.in_world { "in a world" } else { "menu" }
            )
            .into(),
        );
        lines.push(
            format!(
                "Render distance: {} requested | {} granted",
                or_not_reported(self.requested_render_distance),
                or_not_reported(self.granted_render_distance)
            )
            .into(),
        );
        lines.push(
            format!(
                "MSAA: {} requested | {} actual",
                or_not_reported(self.requested_msaa.map(|samples| format!("{samples}x"))),
                or_not_reported(self.actual_msaa.map(|samples| format!("{samples}x")))
            )
            .into(),
        );
        lines.push(
            format!(
                "Render scale: {}{}",
                or_not_reported(self.render_scale_percent.map(|scale| format!("{scale}%"))),
                self.dynamic_render_scale_maximum
                    .map_or_else(String::new, |maximum| format!(
                        " | dynamic, up to {maximum}%"
                    ))
            )
            .into(),
        );
        lines.push(format!("Renderer: {}", self.renderer).into());
        lines.push(format!("Active mods: {}", self.active_mods).into());
        lines.push(format!("Terrain: {}", or_not_reported(self.terrain.as_deref())).into());
    }
}

impl Recent {
    /// `metal` marks the GPU pass times as overlapping, so readers do not add them up.
    fn append(&self, metal: bool, lines: &mut Vec<Line>) {
        if self.menus_only {
            lines.push("No gameplay measured; these are menu and loading frames".into());
        }
        lines.push(
            format!(
                "FPS: {:.0} average | {:.0} 1% low | {:.0} s measured",
                self.average_fps,
                self.one_percent_low_fps,
                self.covered.as_secs_f64()
            )
            .into(),
        );
        for (name, times) in [
            ("Frame", Some(self.frame)),
            ("Main thread", self.main),
            ("Render thread", self.render),
            ("GPU", self.gpu),
        ] {
            lines.push(
                times
                    .map_or_else(
                        || format!("{name}: not measured"),
                        |times| {
                            format!(
                                "{name}: {} median | {} p99",
                                millis(times.median),
                                millis(times.p99)
                            )
                        },
                    )
                    .into(),
            );
        }
        let gpu_passes = if metal {
            "GPU passes (last timed frame, overlapping on Metal)"
        } else {
            "GPU passes (last timed frame)"
        };
        for (heading, stages) in [
            ("Slowest stages (mean per frame)", &self.slowest_stages),
            (gpu_passes, &self.gpu_passes),
        ] {
            lines.extend(stage_line(heading, stages));
        }
        lines.extend(ui_publication_line(&self.ui_publications));
        if let Some(mut line) = self.fast_replay.summary("Fast replay") {
            if let Some(raw) = self.raw_hal.summary("raw HAL") {
                line.push_str(" | ");
                line.push_str(&raw);
            }
            lines.push(line.into());
        }
        lines.push(
            format!(
                "Slow frames: {} | hitches {} | hard hitches {}",
                self.slow_frames, self.hitches, self.hard_hitches
            )
            .into(),
        );
        if let Some(means) = &self.hard_hitch_means {
            lines.push(
                format!(
                    "Hard hitch time (mean per hard hitch): main {} | between updates {} | surface wait {}",
                    millis(means.main),
                    millis(means.between_updates),
                    millis(means.surface_wait)
                )
                .into(),
            );
            for (heading, stages) in [
                (
                    "Slowest stages before main ended (mean per hard hitch)",
                    &means.slowest_stages,
                ),
                (
                    "Stages after main ended (mean per hard hitch)",
                    &means.stages_after_main,
                ),
            ] {
                lines.extend(stage_line(heading, stages));
            }
        }
        if let Some(menus) = &self.menus {
            lines.push(
                format!(
                    "Menus and loading (left out above): {:.0} FPS average | {:.0} 1% low | frame {} median | {} p99 | {:.1} s measured",
                    menus.average_fps,
                    menus.one_percent_low_fps,
                    millis(menus.frame.median),
                    millis(menus.frame.p99),
                    menus.covered.as_secs_f64()
                )
                .into(),
            );
        }
    }
}

/// How the HUD's frames were published, or `None` without any.
fn ui_publication_line(counts: &UiPublicationCounts) -> Option<Line> {
    if counts.frames() == 0 {
        return None;
    }
    let mut causes = rebuild_causes(counts, false);
    causes.truncate(TOP_REBUILD_CAUSES);
    let animations = rebuild_causes(counts, true);
    let mut line = format!(
        "HUD publication: {} built / {} repeated / {} pose-only",
        counts.built, counts.repeated, counts.pose_only
    );
    if !causes.is_empty() {
        line.push_str(&format!(" (top rebuild causes: {}", causes.join(", ")));
        if !animations.is_empty() {
            line.push_str(&format!("; animation by: {}", animations.join(", ")));
        }
        line.push(')');
    }
    Some(line.into())
}

/// The causes of `counts`' builds with how many each had, most frequent first: the details of
/// `animation` rebuilds, or every other cause.
fn rebuild_causes(counts: &UiPublicationCounts, animation: bool) -> Vec<String> {
    let mut causes: Vec<_> = UiRebuildCause::ALL
        .into_iter()
        .filter(|cause| cause.is_animation_detail() == animation)
        .map(|cause| (cause.name(), counts.caused_by(cause)))
        .filter(|(_, builds)| *builds > 0)
        .collect();
    causes.sort_by_key(|(_, builds)| std::cmp::Reverse(*builds));
    causes
        .into_iter()
        .map(|(name, builds)| format!("{name} {builds}"))
        .collect()
}

/// Lists named times after `heading`, or `None` when every one would print as zero.
fn stage_line(heading: &str, stages: &[(String, Duration)]) -> Option<Line> {
    let stages: Vec<_> = stages
        .iter()
        .filter(|(_, elapsed)| *elapsed >= SHORTEST_SHOWN)
        .map(|(name, elapsed)| format!("{name} {}", millis(*elapsed)))
        .collect();
    (!stages.is_empty()).then(|| format!("{heading}: {}", stages.join(", ")).into())
}

fn or_not_reported(value: Option<impl ToString>) -> String {
    value.map_or_else(|| NOT_REPORTED.to_owned(), |value| value.to_string())
}

fn millis(duration: Duration) -> String {
    format!("{:.2} ms", duration.as_secs_f64() * 1e3)
}

fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / f64::from(1 << 30))
}
