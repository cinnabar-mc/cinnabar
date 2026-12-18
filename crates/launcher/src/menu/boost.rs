#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Goal {
    MaximumFps,
    Stable60,
    Stable120,
    BatterySaver,
    BestVisuals,
}

impl Goal {
    pub const ALL: [Self; 5] = [
        Self::MaximumFps,
        Self::Stable60,
        Self::Stable120,
        Self::BatterySaver,
        Self::BestVisuals,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::MaximumFps => "Maximum FPS",
            Self::Stable60 => "Stable 60 FPS",
            Self::Stable120 => "Stable 120 FPS",
            Self::BatterySaver => "Battery saver",
            Self::BestVisuals => "Best visuals",
        }
    }

    pub const fn target(self) -> Option<u16> {
        match self {
            Self::Stable60 => Some(60),
            Self::Stable120 => Some(120),
            _ => None,
        }
    }

    pub const fn description(self) -> &'static str {
        match self {
            Self::MaximumFps => "Try for the highest measured frame rate.",
            Self::Stable60 | Self::Stable120 => "Keep as much resolution as the target allows.",
            Self::BatterySaver => {
                "Try a lower frame cap and resolution. Battery life is unmeasured."
            }
            Self::BestVisuals => "Try for the highest resolution that sustains 30 FPS.",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Open,
    Close,
    Start(Goal),
    Cancel,
    Apply,
    Undo,
    Share,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Profile {
    pub resolution: u8,
    pub cap: render_api::FrameRateLimit,
}

impl Profile {
    pub fn from_video(video: &ui::VideoSettings) -> Self {
        Self {
            resolution: video.render_scale_percent,
            cap: video.frame_rate_limit,
        }
    }

    pub fn apply(self, video: &mut ui::VideoSettings) {
        video.render_scale_percent = self.resolution;
        video.frame_rate_limit = self.cap;
    }

    pub fn label(self) -> String {
        let cap = match self.cap {
            render_api::FrameRateLimit::Fixed(fps) => format!("{} FPS cap", fps),
            render_api::FrameRateLimit::Unlimited => "unlimited FPS cap".into(),
        };
        format!("{}% render resolution · {}", self.resolution, cap)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Measurement {
    pub profile: Profile,
    pub average_fps: f64,
    pub low_fps: f64,
    pub p99_ms: f64,
}

impl Measurement {
    pub fn label(self) -> String {
        format!(
            "{:.1} FPS average · {:.1} FPS 1% low · {:.1} ms p99",
            self.average_fps, self.low_fps, self.p99_ms
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ResultSummary {
    pub goal: Goal,
    pub before: Measurement,
    pub after: Measurement,
    pub outcome: &'static str,
    pub refresh_unknown: bool,
    pub can_apply: bool,
}

impl ResultSummary {
    pub fn report(self) -> String {
        let refresh = if self.refresh_unknown {
            "\nDisplay refresh could not be verified."
        } else {
            ""
        };
        let settings = if self.before.profile == self.after.profile {
            format!(
                "Baseline · {} ({})",
                self.before.label(),
                self.before.profile.label()
            )
        } else {
            format!(
                "Before · {} ({})\nTested · {} ({})",
                self.before.label(),
                self.before.profile.label(),
                self.after.label(),
                self.after.profile.label(),
            )
        };
        format!(
            "Cinnabar Boost · {}\nClient frame cadence in one scene\n{settings}\n{}{}",
            self.goal.label(),
            self.outcome,
            refresh,
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Idle,
    Sampling {
        goal: Goal,
        pass: usize,
        total: usize,
    },
    Result(ResultSummary),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct View {
    pub open: bool,
    pub unavailable: Option<&'static str>,
    pub status: Status,
    pub notice: Option<&'static str>,
    pub can_undo: bool,
}
