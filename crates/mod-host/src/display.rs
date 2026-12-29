//! A shared snapshot of the UI's active server display, independent of input capture.
use crate::{BossBar, DisplayText, OpenForm, WorldObservation};
use mod_api::{MAX_DISPLAY_TEXT_BYTES, MAX_DISPLAY_TEXTS, MAX_OPEN_FORM_BYTES};
use std::sync::Arc;
use ui::{BossBarStore, BossBarView, BossColor, BossOverlay, ShownTexts};

const _: () = assert!(ui::MAX_SHOWN_BOSS_BARS == mod_api::MAX_DISPLAY_BARS);
const _: () = assert!(ui::UiLimits::MAX_TEXT_BYTES <= mod_api::MAX_DISPLAY_BAR_TITLE_BYTES);

#[derive(Default)]
pub struct DisplayCache {
    revision: u64,
    current: Option<Arc<Display>>,
}

pub struct Display {
    session: u64,
    dimension: i32,
    pub(crate) revision: u64,
    texts: [(&'static str, Option<Arc<str>>); MAX_DISPLAY_TEXTS],
    bars: Vec<BossBarView>,
    form: Option<(u32, u64, Arc<str>)>,
}

impl DisplayCache {
    /// Compare shown rows without copying their strings. Forget all rows on loss of authority.
    pub fn capture(
        &mut self,
        world: Option<&WorldObservation>,
        texts: ShownTexts,
        bars: Option<&BossBarStore>,
        form: Option<(u64, u32, u64, &Arc<str>)>,
    ) -> Option<Arc<Display>> {
        let Some(world) = world else {
            self.current = None;
            return None;
        };
        let texts = [
            ("title", texts.title),
            ("subtitle", texts.subtitle),
            ("actionbar", texts.actionbar),
            ("tip", texts.tip),
            ("popup", texts.popup),
            ("jukebox-popup", texts.jukebox_popup),
        ];
        let shown_bars = || {
            bars.into_iter()
                .flat_map(BossBarStore::stacked_iter)
                .take(ui::MAX_SHOWN_BOSS_BARS)
        };
        let form = form
            .filter(|f| f.0 == world.session)
            .map(|(_, id, revision, json)| (id, revision, json.clone()));
        if self.current.as_ref().is_none_or(|old| {
            !old.matches(world)
                || old.texts != texts
                || old.form != form
                || !shown_bars().eq(old.bars.iter().cloned())
        }) {
            self.revision = self.revision.checked_add(1)?;
            self.current = Some(Arc::new(Display {
                session: world.session,
                dimension: world.dimension,
                revision: self.revision,
                texts,
                bars: shown_bars().collect(),
                form,
            }));
        }
        self.current.clone()
    }
}

impl Display {
    /// Require both parts of the callback's live world fence.
    pub(crate) fn matches(&self, world: &WorldObservation) -> bool {
        (self.session, self.dimension) == (world.session, world.dimension)
    }

    /// Copy only the shown channels into guest strings, cut at a character boundary as the HUD
    /// cuts them.
    pub(crate) fn texts(&self) -> Vec<DisplayText> {
        self.texts
            .iter()
            .filter_map(|(kind, text)| {
                let text = text.as_ref()?;
                Some(DisplayText {
                    kind: (*kind).into(),
                    text: text[..text.floor_char_boundary(MAX_DISPLAY_TEXT_BYTES)].into(),
                })
            })
            .collect()
    }

    /// Preserve the store's stacking order and exact style distinctions.
    pub(crate) fn bars(&self) -> Vec<BossBar> {
        self.bars
            .iter()
            .map(|bar| BossBar {
                id: bar.target_entity_id,
                title: bar.title.to_string(),
                progress: bar.health,
                color: match bar.style.color {
                    BossColor::Pink => "pink",
                    BossColor::Blue => "blue",
                    BossColor::Red => "red",
                    BossColor::Green => "green",
                    BossColor::Yellow => "yellow",
                    BossColor::Purple => "purple",
                    BossColor::RebeccaPurple => "rebecca-purple",
                    BossColor::White => "white",
                }
                .into(),
                overlay: match bar.style.overlay {
                    BossOverlay::Progress => "progress",
                    BossOverlay::Notched6 => "notched-6",
                    BossOverlay::Notched10 => "notched-10",
                    BossOverlay::Notched12 => "notched-12",
                    BossOverlay::Notched20 => "notched-20",
                }
                .into(),
            })
            .collect()
    }

    /// Cut at a character boundary without modifying the source request.
    pub(crate) fn form(&self) -> Option<OpenForm> {
        let (id, revision, json) = self.form.as_ref()?;
        let end = json.floor_char_boundary(MAX_OPEN_FORM_BYTES);
        Some(OpenForm {
            session: self.session,
            form_id: *id,
            revision: *revision,
            json: json[..end].into(),
            truncated: end < json.len(),
        })
    }
}
