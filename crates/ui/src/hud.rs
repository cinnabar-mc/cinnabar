use std::{collections::VecDeque, sync::Arc};

pub const MAX_TOASTS: usize = 32;
pub const MAX_TOAST_RETAINED_BYTES: usize = 262_144;
pub const DEFAULT_TITLE_FADE_IN_TICKS: u32 = 10;
pub const DEFAULT_TITLE_STAY_TICKS: u32 = 70;
pub const DEFAULT_TITLE_FADE_OUT_TICKS: u32 = 20;

/// A server toast's slide in, time on screen (the notification-duration
/// option's default, slide-in included) and slide out, from 26.30's
/// toast defaults.
pub const TOAST_SLIDE_IN_MILLIS: u64 = 500;
pub const TOAST_DISPLAY_MILLIS: u64 = 3_000;
pub const TOAST_SLIDE_OUT_MILLIS: u64 = 400;

/// Which world-entry operation the loading screen reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadingStage {
    Connecting,
    /// A server's mod downloads before the world entry; both sizes are in bytes.
    DownloadingMod {
        received: u64,
        total: u64,
    },
    BuildingTerrain,
    ChangingDimension,
}

impl LoadingStage {
    /// World entry keeps the title background until the world is ready to show.
    pub const fn is_world_entry(self) -> bool {
        match self {
            Self::Connecting | Self::DownloadingMod { .. } | Self::BuildingTerrain => true,
            Self::ChangingDimension => false,
        }
    }

    /// The share of a download that has arrived; `None` for work of unknown length.
    pub fn fraction(self) -> Option<f32> {
        match self {
            Self::DownloadingMod { received, total } if total > 0 => {
                Some(received.min(total) as f32 / total as f32)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BoundedStat {
    current: u16,
    maximum: u16,
    scale: u16,
}

impl BoundedStat {
    /// Absorption displays rounded-up current points; its attribute range does not size the HUD.
    pub fn from_absorption_points(current: f32) -> Option<Self> {
        if !current.is_finite() || current < 0.0 || current > u16::MAX as f32 {
            return None;
        }
        let points = current.ceil() as u16;
        Self::new(points, points.max(1))
    }

    pub const fn new(current: u16, maximum: u16) -> Option<Self> {
        if maximum == 0 || current > maximum {
            return None;
        }
        Some(Self {
            current,
            maximum,
            scale: 1,
        })
    }

    pub const fn new_scaled(current: u16, maximum: u16, scale: u16) -> Option<Self> {
        if scale == 0 || maximum == 0 || current > maximum {
            return None;
        }
        Some(Self {
            current,
            maximum,
            scale,
        })
    }

    pub const fn current(self) -> u16 {
        self.current
    }

    pub const fn maximum(self) -> u16 {
        self.maximum
    }

    pub const fn scale(self) -> u16 {
        self.scale
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TitleDurations {
    pub fade_in_ticks: u32,
    pub stay_ticks: u32,
    pub fade_out_ticks: u32,
}

impl Default for TitleDurations {
    fn default() -> Self {
        Self {
            fade_in_ticks: DEFAULT_TITLE_FADE_IN_TICKS,
            stay_ticks: DEFAULT_TITLE_STAY_TICKS,
            fade_out_ticks: DEFAULT_TITLE_FADE_OUT_TICKS,
        }
    }
}

impl TitleDurations {
    pub fn from_wire(fade_in: i32, stay: i32, fade_out: i32) -> Option<Self> {
        Some(Self {
            fade_in_ticks: u32::try_from(fade_in).ok()?,
            stay_ticks: u32::try_from(stay).ok()?,
            fade_out_ticks: u32::try_from(fade_out).ok()?,
        })
    }

    pub const fn total_millis(self) -> u64 {
        (self.fade_in_ticks as u64 + self.stay_ticks as u64 + self.fade_out_ticks as u64) * 50
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TimedText {
    pub text: Arc<str>,
    pub fifo_sequence: u64,
    pub started_millis: u64,
    pub expires_millis: u64,
    pub fade_in_millis: u64,
    pub fade_out_millis: u64,
}

impl TimedText {
    pub fn new(
        text: Arc<str>,
        fifo_sequence: u64,
        started_millis: u64,
        durations: TitleDurations,
    ) -> Self {
        Self {
            text,
            fifo_sequence,
            started_millis,
            expires_millis: started_millis.saturating_add(durations.total_millis()),
            fade_in_millis: u64::from(durations.fade_in_ticks) * 50,
            fade_out_millis: u64::from(durations.fade_out_ticks) * 50,
        }
    }

    pub const fn visible_at(&self, now_millis: u64) -> bool {
        now_millis < self.expires_millis
    }

    /// Other text shown on this text's timeline, such as a title's subtitle.
    fn with_text(&self, text: Arc<str>, fifo_sequence: u64) -> Self {
        Self {
            text,
            fifo_sequence,
            started_millis: self.started_millis,
            expires_millis: self.expires_millis,
            fade_in_millis: self.fade_in_millis,
            fade_out_millis: self.fade_out_millis,
        }
    }

    /// Opacity in `0..=255`: ramps up over the fade-in, holds, ramps down over the fade-out.
    pub fn alpha_at(&self, now_millis: u64) -> u8 {
        if !self.visible_at(now_millis) {
            return 0;
        }
        let elapsed = now_millis.saturating_sub(self.started_millis);
        let remaining = self.expires_millis - now_millis;
        let mut alpha = 255.0_f32;
        if elapsed < self.fade_in_millis {
            alpha = alpha.min(255.0 * elapsed as f32 / self.fade_in_millis as f32);
        }
        if remaining < self.fade_out_millis {
            alpha = alpha.min(255.0 * remaining as f32 / self.fade_out_millis as f32);
        }
        alpha as u8
    }
}

/// What pressing a toast opens, through vanilla's `button.toast_interaction`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToastPress {
    /// The host's open Discord join requests.
    JoinRequests,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Toast {
    pub title: Arc<str>,
    pub message: Arc<str>,
    pub fifo_sequence: u64,
    pub received_millis: u64,
    /// When it reaches the screen: toasts show one at a time, in order.
    pub started_millis: u64,
    pub expires_millis: u64,
}

impl Toast {
    pub fn new(
        title: Arc<str>,
        message: Arc<str>,
        fifo_sequence: u64,
        received_millis: u64,
    ) -> Self {
        Self {
            title,
            message,
            fifo_sequence,
            received_millis,
            started_millis: received_millis,
            expires_millis: received_millis
                .saturating_add(TOAST_DISPLAY_MILLIS + TOAST_SLIDE_OUT_MILLIS),
        }
    }

    pub const fn visible_at(&self, now_millis: u64) -> bool {
        self.started_millis <= now_millis && now_millis < self.expires_millis
    }

    /// How far it has slid onto the screen, `0.0..=1.0`.
    pub fn slide(&self, now_millis: u64) -> f32 {
        slide_between(self.started_millis, self.expires_millis, now_millis)
    }

    fn retained_bytes(&self) -> usize {
        self.title.len() + self.message.len()
    }
}

/// How far a toast on screen from `started` to `expires` has slid in at `now`.
fn slide_between(started: u64, expires: u64, now: u64) -> f32 {
    let shown = now.saturating_sub(started);
    let left = expires.saturating_sub(now);
    let fraction = |part: u64, whole: u64| (part as f32 / whole as f32).min(1.0);
    fraction(shown, TOAST_SLIDE_IN_MILLIS).min(fraction(left, TOAST_SLIDE_OUT_MILLIS))
}

/// A client toast that stands while its cause lasts, giving way to queued toasts and returning
/// after them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StandingToast {
    /// Its cause: standing again for the same cause keeps it on screen.
    pub id: u64,
    pub title: Arc<str>,
    pub message: Arc<str>,
    /// What pressing it opens; `None` for a notice that only informs.
    pub press: Option<ToastPress>,
    pub since_millis: u64,
    /// When its cause ends and it slides out.
    pub until_millis: u64,
}

/// The toast on screen at an instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShownToast<'a> {
    pub title: &'a str,
    pub message: &'a str,
    pub press: Option<ToastPress>,
    /// When this showing began sliding in.
    pub started_millis: u64,
    /// How far it has slid onto the screen, `0.0..=1.0`.
    pub slide: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HudPlayerStatus {
    LoginSuccess,
    FailedClient,
    FailedSpawn,
    PlayerSpawn,
    UnsupportedEdition,
    FailedServerFull,
    FailedEditorVanillaMismatch,
    FailedVanillaEditorMismatch,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HudViewRole {
    Health,
    Hunger,
    Armor,
    Air,
    Title,
    Subtitle,
    ActionBar,
    Popup,
    JukeboxPopup,
    Tip,
    ToastTitle,
    ToastMessage,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HudViewNode {
    pub role: HudViewRole,
    pub source_sequence: u64,
    pub text: Arc<str>,
}

/// Local player experience state for the HUD XP bar: an integer level and the 0.0..=1.0 progress
/// toward the next level.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HudExperience {
    pub level: u32,
    pub progress: f32,
}

/// The server texts on the HUD at one moment; each is absent while the HUD does not show it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ShownTexts {
    pub title: Option<Arc<str>>,
    pub subtitle: Option<Arc<str>>,
    pub actionbar: Option<Arc<str>>,
    pub tip: Option<Arc<str>>,
    pub popup: Option<Arc<str>>,
    pub jukebox_popup: Option<Arc<str>>,
}

#[derive(Clone, Debug, Default)]
pub struct HudStore {
    health: Option<BoundedStat>,
    hunger: Option<BoundedStat>,
    armor: Option<BoundedStat>,
    air: Option<BoundedStat>,
    absorption: Option<BoundedStat>,
    experience: Option<HudExperience>,
    title: Option<TimedText>,
    /// The subtitle shown with `title`, sharing its timing; a new title replaces it.
    subtitle: Option<TimedText>,
    /// A subtitle waiting for a title. Until the presentation tick it joins every title set in
    /// that tick; the tick drops it once a title exists.
    pending_subtitle: Option<(Arc<str>, u64)>,
    /// A title arrived since the last presentation tick.
    title_since_tick: bool,
    /// The subtitle shown at the last presentation tick, restored when a queued update is
    /// cancelled before it is shown.
    presented_subtitle: Option<TimedText>,
    /// The title and subtitle a clear took off screen, which pack bindings still read.
    cleared_texts: Option<[Arc<str>; 2]>,
    actionbar: Option<TimedText>,
    popup: Option<TimedText>,
    jukebox_popup: Option<TimedText>,
    /// The tip text: `TextTypeTip` and its JSON variant sit above the hotbar,
    /// bound to `#tip_text` in `hud_screen.json`.
    tip: Option<TimedText>,
    /// Last presentation clock; expiry ends timed views while preserving pack controller inputs.
    presentation_millis: u64,
    durations: TitleDurations,
    toasts: VecDeque<Toast>,
    toast_retained_bytes: usize,
    /// When the last queued toast left the screen.
    queue_ended_millis: u64,
    standing: Option<StandingToast>,
    player_status: Option<HudPlayerStatus>,
}

impl HudStore {
    pub const fn health(&self) -> Option<BoundedStat> {
        self.health
    }

    pub const fn hunger(&self) -> Option<BoundedStat> {
        self.hunger
    }

    pub const fn armor(&self) -> Option<BoundedStat> {
        self.armor
    }

    pub const fn air(&self) -> Option<BoundedStat> {
        self.air
    }

    pub const fn absorption(&self) -> Option<BoundedStat> {
        self.absorption
    }

    pub fn set_air(&mut self, air: Option<BoundedStat>) {
        self.air = air;
    }

    pub fn set_absorption(&mut self, absorption: Option<BoundedStat>) {
        self.absorption = absorption;
    }

    pub const fn experience(&self) -> Option<HudExperience> {
        self.experience
    }

    /// Sets the local player's experience bar state, clamping progress to 0.0..=1.0.
    pub fn set_experience(&mut self, level: u32, progress: f32) {
        let progress = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.experience = Some(HudExperience { level, progress });
    }

    pub fn title(&self) -> Option<&TimedText> {
        self.title
            .as_ref()
            .filter(|text| text.visible_at(self.presentation_millis))
    }

    pub fn subtitle(&self) -> Option<&TimedText> {
        self.subtitle
            .as_ref()
            .filter(|text| text.visible_at(self.presentation_millis))
    }

    /// The last title until an explicit clear or reset, faded or not.
    pub fn title_request(&self) -> Option<&TimedText> {
        self.title.as_ref()
    }

    /// The last title's subtitle until an explicit clear or reset, faded or not.
    pub fn subtitle_request(&self) -> Option<&TimedText> {
        self.subtitle.as_ref()
    }

    pub fn actionbar(&self) -> Option<&TimedText> {
        self.actionbar
            .as_ref()
            .filter(|text| text.visible_at(self.presentation_millis))
    }

    /// Last action-bar request until explicit clear/reset. Pack controls own their display lifetime.
    pub fn actionbar_request(&self) -> Option<&TimedText> {
        self.actionbar.as_ref()
    }

    pub fn tip(&self) -> Option<&TimedText> {
        self.tip
            .as_ref()
            .filter(|text| text.visible_at(self.presentation_millis))
    }

    /// Last tip request until explicit clear/reset. Pack controls own their display lifetime.
    pub fn tip_request(&self) -> Option<&TimedText> {
        self.tip.as_ref()
    }

    /// Last ordinary popup before the default display timer is applied.
    pub fn popup_request(&self) -> Option<&TimedText> {
        self.popup.as_ref()
    }

    /// Last jukebox popup before the default display timer is applied.
    pub fn jukebox_popup_request(&self) -> Option<&TimedText> {
        self.jukebox_popup.as_ref()
    }

    /// The ordinary popup above the hotbar, independent of title action-bar requests.
    pub fn popup(&self) -> Option<&TimedText> {
        self.popup
            .as_ref()
            .filter(|text| text.visible_at(self.presentation_millis))
    }

    /// The separate jukebox notification bound to the HUD's jukebox text role.
    pub fn jukebox_popup(&self) -> Option<&TimedText> {
        self.jukebox_popup
            .as_ref()
            .filter(|text| text.visible_at(self.presentation_millis))
    }

    /// The latest title for pack bindings, kept after its fade or a clear until the next title.
    pub fn title_text(&self) -> &str {
        self.latest_title().map_or("", |text| text)
    }

    /// The subtitle of the latest title, kept as long as that title.
    pub fn subtitle_text(&self) -> &str {
        self.latest_subtitle().map_or("", |text| text)
    }

    /// [`Self::title_text`] to retain without copying it.
    pub fn latest_title(&self) -> Option<&Arc<str>> {
        self.latest_text(&self.title, 0)
    }

    /// [`Self::subtitle_text`] to retain without copying it.
    pub fn latest_subtitle(&self) -> Option<&Arc<str>> {
        self.latest_text(&self.subtitle, 1)
    }

    fn latest_text<'a>(
        &'a self,
        current: &'a Option<TimedText>,
        cleared: usize,
    ) -> Option<&'a Arc<str>> {
        let current = current.as_ref().map(|text| &text.text);
        current.or_else(|| Some(&self.cleared_texts.as_ref()?[cleared]))
    }

    /// The time of the last presentation tick, which the timed getters filter by.
    pub const fn presentation_millis(&self) -> u64 {
        self.presentation_millis
    }

    pub fn toasts(&self) -> &VecDeque<Toast> {
        &self.toasts
    }

    pub const fn player_status(&self) -> Option<HudPlayerStatus> {
        self.player_status
    }

    pub const fn durations(&self) -> TitleDurations {
        self.durations
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn set_stats(
        &mut self,
        health: Option<BoundedStat>,
        hunger: Option<BoundedStat>,
        armor: Option<BoundedStat>,
        air: Option<BoundedStat>,
    ) {
        self.health = health;
        self.hunger = hunger;
        self.armor = armor;
        self.air = air;
    }

    pub fn set_health(&mut self, health: Option<BoundedStat>) {
        self.health = health;
    }

    pub fn set_durations(&mut self, durations: TitleDurations) {
        self.durations = durations;
    }

    /// Shows a new title with the pending subtitle, or with none: a subtitle never carries over
    /// from an earlier title. An empty title leaves the shown title and the pending subtitle.
    pub fn set_title(&mut self, text: Arc<str>, fifo_sequence: u64, now_millis: u64) {
        if text.is_empty() {
            return;
        }
        let title = TimedText::new(text, fifo_sequence, now_millis, self.durations);
        self.subtitle = self
            .pending_subtitle
            .clone()
            .map(|(text, sequence)| title.with_text(text, sequence));
        self.title = Some(title);
        self.cleared_texts = None;
        self.title_since_tick = true;
    }

    /// Queues a subtitle for the next title and, while a title exists, shows it there at once.
    /// An empty subtitle cancels the queued one: a title set since the last tick then has none,
    /// and an earlier title keeps the subtitle it was last shown with.
    pub fn set_subtitle(&mut self, text: Arc<str>, fifo_sequence: u64, _now_millis: u64) {
        if text.is_empty() {
            self.pending_subtitle = None;
            self.subtitle = if self.title_since_tick {
                None
            } else {
                self.presented_subtitle.clone()
            };
            return;
        }
        if let Some(title) = &self.title {
            self.subtitle = Some(title.with_text(Arc::clone(&text), fifo_sequence));
        }
        self.pending_subtitle = Some((text, fifo_sequence));
    }

    /// Replaces the action bar message; an empty one leaves the current message to fade.
    pub fn set_actionbar(&mut self, text: Arc<str>, fifo_sequence: u64, now_millis: u64) {
        if text.is_empty() {
            return;
        }
        self.actionbar = Some(TimedText::new(
            text,
            fifo_sequence,
            now_millis,
            self.durations,
        ));
    }

    /// Keeps the latest tip until it is replaced or titles are cleared. Resource packs own the
    /// display lifetime of the text their `hud_tip_text` control binds.
    pub fn set_tip(&mut self, text: Arc<str>, fifo_sequence: u64, now_millis: u64) {
        self.tip = Some(TimedText::new(
            text,
            fifo_sequence,
            now_millis,
            self.durations,
        ));
    }

    /// Replaces only the ordinary popup; title clear/reset and action-bar updates are separate.
    ///
    /// The HUD text holds two lines, title then message. A text packet has no title, so the
    /// message takes the second line.
    pub fn set_popup(&mut self, text: Arc<str>, fifo_sequence: u64, now_millis: u64) {
        self.popup = Some(TimedText::new(
            Arc::from(format!("\n{text}")),
            fifo_sequence,
            now_millis,
            TitleDurations::default(),
        ));
    }

    /// Replaces only the jukebox notification.
    ///
    /// The HUD text holds two lines, and a text packet fills only the first.
    pub fn set_jukebox_popup(&mut self, text: Arc<str>, fifo_sequence: u64, now_millis: u64) {
        self.jukebox_popup = Some(TimedText::new(
            Arc::from(format!("{text}\n")),
            fifo_sequence,
            now_millis,
            TitleDurations::default(),
        ));
    }

    pub fn clear_titles(&mut self) {
        if self.title.is_some() {
            self.cleared_texts = Some([self.title_text().into(), self.subtitle_text().into()]);
        }
        self.title = None;
        self.subtitle = None;
        self.pending_subtitle = None;
        self.title_since_tick = false;
        self.presented_subtitle = None;
        self.actionbar = None;
        self.tip = None;
    }

    /// Whether [`Self::clear_titles`] would change nothing.
    pub fn titles_cleared(&self) -> bool {
        self.title.is_none()
            && self.subtitle.is_none()
            && self.pending_subtitle.is_none()
            && !self.title_since_tick
            && self.presented_subtitle.is_none()
            && self.actionbar.is_none()
            && self.tip.is_none()
    }

    pub fn reset_titles(&mut self) {
        self.clear_titles();
        self.durations = TitleDurations::default();
    }

    pub fn set_player_status(&mut self, status: HudPlayerStatus) {
        self.player_status = Some(status);
    }

    pub fn push_toast(&mut self, mut toast: Toast) -> usize {
        let duration = toast.expires_millis.saturating_sub(toast.started_millis);
        // It waits for the toast ahead of it, keeping its own duration; a standing toast on
        // screen slides out first.
        if let Some(ahead) = self.toasts.back()
            && ahead.expires_millis > toast.started_millis
        {
            toast.started_millis = ahead.expires_millis;
        } else if self.standing_shown_at(toast.started_millis) {
            toast.started_millis = toast.started_millis.saturating_add(TOAST_SLIDE_OUT_MILLIS);
        }
        toast.expires_millis = toast.started_millis.saturating_add(duration);
        let bytes = toast.retained_bytes();
        if bytes > MAX_TOAST_RETAINED_BYTES {
            return 0;
        }
        let mut evicted = 0;
        while self.toasts.len() >= MAX_TOASTS
            || self.toast_retained_bytes + bytes > MAX_TOAST_RETAINED_BYTES
        {
            let Some(removed) = self.toasts.pop_front() else {
                break;
            };
            self.toast_retained_bytes = self
                .toast_retained_bytes
                .saturating_sub(removed.retained_bytes());
            evicted += 1;
        }
        self.toast_retained_bytes += bytes;
        self.toasts.push_back(toast);
        evicted
    }

    /// Advances the presentation clock and drops expired output. Returns whether anything
    /// changed besides the clock, which the timed getters filter by and whose readers bound
    /// their own deadlines.
    pub fn expire(&mut self, now_millis: u64) -> bool {
        self.presentation_millis = now_millis;
        let mut changed = false;
        if self.title.is_some() {
            changed |= self.pending_subtitle.take().is_some();
        }
        changed |= std::mem::take(&mut self.title_since_tick);
        if self.presented_subtitle != self.subtitle {
            self.presented_subtitle.clone_from(&self.subtitle);
            changed = true;
        }
        // Toasts show one after another, so expiry is monotone from the front.
        while let Some(front) = self.toasts.front() {
            if now_millis < front.expires_millis {
                break;
            }
            changed = true;
            let removed = self.toasts.pop_front().expect("front checked above");
            self.queue_ended_millis = self.queue_ended_millis.max(removed.expires_millis);
            self.toast_retained_bytes = self
                .toast_retained_bytes
                .saturating_sub(removed.retained_bytes());
        }
        if self.standing.as_ref().is_some_and(|toast| {
            now_millis >= toast.until_millis.saturating_add(TOAST_SLIDE_OUT_MILLIS)
        }) {
            self.standing = None;
            changed = true;
        }
        changed
    }

    /// Drops every queued toast at `now_millis`, the one on screen included. A standing toast stays,
    /// and returns only if a queued one had taken its place.
    pub fn clear_toasts(&mut self, now_millis: u64) {
        self.queue_ended_millis = self
            .toasts
            .drain(..)
            .filter(|toast| toast.started_millis <= now_millis)
            .map(|toast| toast.expires_millis.min(now_millis))
            .fold(self.queue_ended_millis, u64::max);
        self.toast_retained_bytes = 0;
    }

    pub const fn standing_toast(&self) -> Option<&StandingToast> {
        self.standing.as_ref()
    }

    /// Stands `toast` in place of any other; standing again for the same cause before it ends
    /// keeps it on screen.
    pub fn stand_toast(&mut self, mut toast: StandingToast) {
        if let Some(current) = &self.standing
            && current.id == toast.id
            && toast.since_millis < current.until_millis
        {
            toast.since_millis = current.since_millis;
        }
        self.standing = Some(toast);
    }

    /// Ends the standing toast's stay at `now_millis`, so it slides out from there.
    pub fn retire_standing_toast(&mut self, now_millis: u64) {
        if let Some(toast) = &mut self.standing {
            toast.until_millis = toast.until_millis.min(now_millis);
        }
    }

    /// The toast on screen at `now_millis`: a queued toast in its turn, else the standing one.
    pub fn showing_toast(&self, now_millis: u64) -> Option<ShownToast<'_>> {
        if let Some(toast) = self
            .toasts
            .iter()
            .find(|toast| toast.visible_at(now_millis))
        {
            return Some(ShownToast {
                title: &toast.title,
                message: &toast.message,
                press: None,
                started_millis: toast.started_millis,
                slide: toast.slide(now_millis),
            });
        }
        let (toast, entered, leaves) = self.standing_window(now_millis)?;
        (entered <= now_millis && now_millis < leaves).then(|| ShownToast {
            title: &toast.title,
            message: &toast.message,
            press: toast.press,
            started_millis: entered,
            slide: slide_between(entered, leaves, now_millis),
        })
    }

    /// The standing toast's stay around `now_millis`: it enters after the last queued toast to
    /// leave by then and leaves for the next one or when its cause ends.
    fn standing_window(&self, now_millis: u64) -> Option<(&StandingToast, u64, u64)> {
        let toast = self.standing.as_ref()?;
        let entered = self
            .toasts
            .iter()
            .map(|queued| queued.expires_millis)
            .filter(|ended| *ended <= now_millis)
            .fold(self.queue_ended_millis.max(toast.since_millis), u64::max);
        let leaves = self
            .toasts
            .iter()
            .map(|queued| queued.started_millis)
            .filter(|starts| *starts >= entered)
            .fold(
                toast.until_millis.saturating_add(TOAST_SLIDE_OUT_MILLIS),
                u64::min,
            );
        Some((toast, entered, leaves))
    }

    fn standing_shown_at(&self, now_millis: u64) -> bool {
        self.standing_window(now_millis)
            .is_some_and(|(_, entered, leaves)| entered <= now_millis && now_millis < leaves)
    }

    pub fn view_nodes(&self, now_millis: u64) -> Box<[HudViewNode]> {
        let mut nodes = Vec::with_capacity(7 + self.toasts.len() * 2);
        for (role, value) in [
            (HudViewRole::Health, self.health),
            (HudViewRole::Hunger, self.hunger),
            (HudViewRole::Armor, self.armor),
            (HudViewRole::Air, self.air),
        ] {
            if let Some(value) = value {
                nodes.push(HudViewNode {
                    role,
                    source_sequence: 0,
                    text: Arc::from(format!(
                        "{}/{}",
                        format_stat_value(value.current(), value.scale()),
                        format_stat_value(value.maximum(), value.scale())
                    )),
                });
            }
        }
        for (role, value) in [
            (HudViewRole::Title, self.title.as_ref()),
            (HudViewRole::Subtitle, self.subtitle.as_ref()),
            (HudViewRole::ActionBar, self.actionbar.as_ref()),
            (HudViewRole::Popup, self.popup.as_ref()),
            (HudViewRole::JukeboxPopup, self.jukebox_popup.as_ref()),
            (HudViewRole::Tip, self.tip.as_ref()),
        ] {
            if let Some(value) = value.filter(|value| value.visible_at(now_millis)) {
                nodes.push(HudViewNode {
                    role,
                    source_sequence: value.fifo_sequence,
                    text: Arc::clone(&value.text),
                });
            }
        }
        for toast in &self.toasts {
            if !toast.visible_at(now_millis) {
                continue;
            }
            nodes.push(HudViewNode {
                role: HudViewRole::ToastTitle,
                source_sequence: toast.fifo_sequence,
                text: Arc::clone(&toast.title),
            });
            nodes.push(HudViewNode {
                role: HudViewRole::ToastMessage,
                source_sequence: toast.fifo_sequence,
                text: Arc::clone(&toast.message),
            });
        }
        nodes.into_boxed_slice()
    }
}

/// Formats a scaled stat with up to five decimal places, trimming trailing zeroes.
fn format_stat_value(value: u16, scale: u16) -> String {
    let whole = value / scale;
    let mut remainder = u32::from(value % scale);
    if remainder == 0 {
        return whole.to_string();
    }
    let mut fraction = String::new();
    for _ in 0..5 {
        remainder *= 10;
        fraction.push(char::from(b'0' + (remainder / u32::from(scale)) as u8));
        remainder %= u32::from(scale);
        if remainder == 0 {
            break;
        }
    }
    while fraction.ends_with('0') {
        fraction.pop();
    }
    format!("{whole}.{fraction}")
}
