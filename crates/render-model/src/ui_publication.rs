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
    /// The last frame's content was due to change with time.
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
}

impl UiRebuildCause {
    /// One past the last variant, so a variant missing from [`Self::ALL`] fails to compile.
    pub const COUNT: usize = Self::ReuseCheck as usize + 1;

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
    ];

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

    pub const fn insert(&mut self, cause: UiRebuildCause) {
        self.0 |= 1 << cause as usize;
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
}
