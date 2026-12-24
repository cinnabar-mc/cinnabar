//! How each UI frame was published, and why frames were built instead of repeated.

/// A check that made publication build a UI frame instead of repeating the last one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum UiRebuildCause {
    /// The UI authority changed.
    UiRuntime,
    /// The player's state changed.
    PlayerState,
    /// A presentation input written outside publication changed.
    Presentation,
    /// No earlier frame to repeat: the first one, or the last was rejected.
    FirstFrame,
    /// The last frame's content was due to change with time; totals the `Anim*` causes.
    Animation,
    /// The window size or scale changed.
    Viewport,
    /// A held item's icon changed.
    ItemIcons,
    /// The player model or hands changed by more than a pose.
    PlayerPreview,
    /// Background work a build reads finished or needs builds to finish.
    AsyncWork,
    /// Reuse is off, or a debug build compared a repeat with a fresh build.
    ReuseCheck,
    /// A HUD fade reached another alpha.
    AnimFade,
    /// A deadline or step the last frame read passed, or it read the clock itself.
    AnimClock,
    /// The hunger rows or the vignette stepped to other pixels.
    AnimNative,
    /// The HUD's paint could not repeat: an animation it drew changes every frame or finished.
    AnimReplay,
}

impl UiRebuildCause {
    /// One past the last variant, so a variant missing from [`Self::ALL`] fails to compile.
    pub const COUNT: usize = Self::AnimReplay as usize + 1;

    pub const ALL: [Self; Self::COUNT] = [
        Self::UiRuntime,
        Self::PlayerState,
        Self::Presentation,
        Self::FirstFrame,
        Self::Animation,
        Self::Viewport,
        Self::ItemIcons,
        Self::PlayerPreview,
        Self::AsyncWork,
        Self::ReuseCheck,
        Self::AnimFade,
        Self::AnimClock,
        Self::AnimNative,
        Self::AnimReplay,
    ];

    /// Whether [`Self::Animation`] totals this cause.
    #[must_use]
    pub const fn is_animation_detail(self) -> bool {
        matches!(
            self,
            Self::AnimFade | Self::AnimClock | Self::AnimNative | Self::AnimReplay
        )
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::UiRuntime => "ui_runtime",
            Self::PlayerState => "player_state",
            Self::Presentation => "presentation",
            Self::FirstFrame => "first_frame",
            Self::Animation => "animation",
            Self::Viewport => "viewport",
            Self::ItemIcons => "item_icons",
            Self::PlayerPreview => "player_preview",
            Self::AsyncWork => "async_work",
            Self::ReuseCheck => "reuse_check",
            Self::AnimFade => "anim_fade",
            Self::AnimClock => "anim_clock",
            Self::AnimNative => "anim_native",
            Self::AnimReplay => "anim_replay",
        }
    }
}

const _: () = {
    assert!(UiRebuildCause::COUNT <= u16::BITS as usize);
    let mut index = 0;
    while index < UiRebuildCause::COUNT {
        assert!(
            UiRebuildCause::ALL[index] as usize == index,
            "UiRebuildCause::ALL is out of declaration order"
        );
        index += 1;
    }
};

/// The causes that applied to one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiRebuildCauses(u16);

impl UiRebuildCauses {
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// Adds `cause`, and [`UiRebuildCause::Animation`] with one of its details.
    pub const fn insert(&mut self, cause: UiRebuildCause) {
        self.0 |= 1 << cause as usize;
        if cause.is_animation_detail() {
            self.0 |= 1 << UiRebuildCause::Animation as usize;
        }
    }

    #[must_use]
    pub const fn contains(self, cause: UiRebuildCause) -> bool {
        self.0 & (1 << cause as usize) != 0
    }
}

impl From<UiRebuildCause> for UiRebuildCauses {
    fn from(cause: UiRebuildCause) -> Self {
        let mut causes = Self::default();
        causes.insert(cause);
        causes
    }
}

/// How one UI frame was published.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiPublication {
    Built(UiRebuildCauses),
    /// The last frame repeated exactly.
    Repeated,
    /// The last frame repeated with only the player model's pose moved.
    PoseOnly,
}

/// UI frames counted by how they were published.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiPublicationCounts {
    pub built: u64,
    pub repeated: u64,
    pub pose_only: u64,
    causes: [u64; UiRebuildCause::COUNT],
}

impl UiPublicationCounts {
    /// A build counts once under every cause that applied to it.
    pub fn record(&mut self, publication: UiPublication) {
        match publication {
            UiPublication::Built(causes) => {
                self.built += 1;
                for cause in UiRebuildCause::ALL {
                    self.causes[cause as usize] += u64::from(causes.contains(cause));
                }
            }
            UiPublication::Repeated => self.repeated += 1,
            UiPublication::PoseOnly => self.pose_only += 1,
        }
    }

    /// Frames counted after `earlier`.
    #[must_use]
    pub fn since(self, earlier: Self) -> Self {
        Self {
            built: self.built - earlier.built,
            repeated: self.repeated - earlier.repeated,
            pose_only: self.pose_only - earlier.pose_only,
            causes: std::array::from_fn(|index| self.causes[index] - earlier.causes[index]),
        }
    }

    #[must_use]
    pub const fn frames(&self) -> u64 {
        self.built + self.repeated + self.pose_only
    }

    /// Builds `cause` applied to.
    #[must_use]
    pub const fn caused_by(&self, cause: UiRebuildCause) -> u64 {
        self.causes[cause as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two inputs changing together must both show, or fixing one would look like enough.
    #[test]
    fn a_build_counts_under_each_of_its_causes() {
        let mut both = UiRebuildCauses::from(UiRebuildCause::PlayerState);
        both.insert(UiRebuildCause::UiRuntime);
        let mut counts = UiPublicationCounts::default();
        counts.record(UiPublication::Built(UiRebuildCause::Animation.into()));
        let earlier = counts;
        for publication in [
            UiPublication::Built(both),
            UiPublication::Built(UiRebuildCause::PlayerState.into()),
            UiPublication::Repeated,
            UiPublication::Repeated,
            UiPublication::PoseOnly,
        ] {
            counts.record(publication);
        }
        let window = counts.since(earlier);
        assert_eq!([window.built, window.repeated, window.pose_only], [2, 2, 1]);
        assert_eq!(window.frames(), 5);
        assert_eq!(
            UiRebuildCause::ALL
                .into_iter()
                .filter(|cause| window.caused_by(*cause) > 0)
                .map(|cause| (cause.name(), window.caused_by(cause)))
                .collect::<Vec<_>>(),
            [("ui_runtime", 1), ("player_state", 2)]
        );
    }

    #[test]
    fn animation_totals_its_details() {
        let mut counts = UiPublicationCounts::default();
        let details = UiRebuildCause::ALL
            .into_iter()
            .filter(|cause| cause.is_animation_detail());
        for (cause, builds) in details.zip(1..) {
            for _ in 0..builds {
                counts.record(UiPublication::Built(cause.into()));
            }
        }
        assert_eq!(counts.built, 10);
        assert_eq!(counts.caused_by(UiRebuildCause::Animation), 10);
        assert_eq!(counts.caused_by(UiRebuildCause::AnimFade), 1);
        assert_eq!(counts.caused_by(UiRebuildCause::AnimReplay), 4);
        assert_eq!(counts.caused_by(UiRebuildCause::PlayerState), 0);
    }
}
