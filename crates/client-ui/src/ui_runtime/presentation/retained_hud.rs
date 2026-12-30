use std::{collections::BTreeMap, sync::Arc};

use ui::{DisplaySlot, ScoreOwner, ScoreRenderType, ScoreboardStore};

use super::UiPresentationRuntime;

/// Keeps server-provided observation fields bounded without invalidating UTF-8.
fn bounded_observed_text(value: &str) -> String {
    let mut end = value.len().min(ui::mod_hud::MAX_OBSERVED_TEXT_BYTES);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

pub(super) const MAX_PRESENTED_SCOREBOARD_ROWS: usize = 15;
pub(super) const MAX_PRESENTED_PLAYER_LIST_ROWS: usize = protocol::MAX_PLAYER_LIST_RECORDS;
/// Provisional hearts-row placeholder cap: one ten-heart row, the Java
/// sidebar's single-row capacity, pending a version-matched native witness
/// for hearts-style criteria. Overflowing scores present only this bound.
pub(super) const MAX_PRESENTED_SCOREBOARD_HEARTS: u8 = 10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ScoreboardPresentationScope {
    HudSidebar,
    #[allow(
        dead_code,
        reason = "the player-list projection must not render on the always-on HUD surface"
    )]
    PlayerList,
}

impl ScoreboardPresentationScope {
    const fn slot(self) -> DisplaySlot {
        match self {
            Self::HudSidebar => DisplaySlot::Sidebar,
            Self::PlayerList => DisplaySlot::List,
        }
    }

    const fn maximum_rows(self) -> usize {
        match self {
            Self::HudSidebar => MAX_PRESENTED_SCOREBOARD_ROWS,
            Self::PlayerList => MAX_PRESENTED_PLAYER_LIST_ROWS,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum PresentedScoreValue {
    Text(Arc<str>),
    Hearts { full_hearts: u8, half_heart: bool },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PresentedScoreboardRow {
    pub(super) label: Arc<str>,
    score: i32,
    pub(super) value: PresentedScoreValue,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PresentedScoreboard {
    pub(super) scope: ScoreboardPresentationScope,
    pub(super) title: Arc<str>,
    pub(super) rows: Vec<PresentedScoreboardRow>,
}

#[derive(Debug, Default)]
pub(super) struct PresentedScoreboardCache {
    revision: Option<u64>,
    owner_names_revision: u64,
    raw: Option<ui::ScoreboardProjection>,
    owner_ids: Vec<i64>,
    projection: Option<PresentedScoreboard>,
}

#[derive(Debug, Default)]
pub(super) struct ScoreboardOwnerNameAuthority {
    revision: u64,
    names: BTreeMap<i64, Arc<str>>,
}

impl UiPresentationRuntime {
    /// Resolved sidebar in the same order and ownership projection used by the ordinary HUD.
    pub fn sidebar_snapshot(
        &mut self,
        runtime: &crate::ui_runtime::UiRuntime,
    ) -> Option<(String, Vec<(String, i32)>)> {
        let presented = self
            .hud
            .scoreboard
            .refresh(runtime.scoreboards(), &self.hud.scoreboard_owner_names)?;
        let rows = presented
            .rows
            .iter()
            .map(|row| (bounded_observed_text(&row.label), row.score))
            .collect();
        Some((bounded_observed_text(&presented.title), rows))
    }

    /// Whether the names changed.
    pub fn set_scoreboard_owner_names(
        &mut self,
        names: impl IntoIterator<Item = (i64, Arc<str>)>,
    ) -> bool {
        self.hud.scoreboard_owner_names.replace(names)
    }

    pub fn refresh_scoreboard_owner_names(
        &mut self,
        store: &ScoreboardStore,
        names: Option<client_world::ui_read::NametagUi<'_>>,
    ) -> bool {
        self.hud.scoreboard.read(store);
        let owners = &mut self.hud.scoreboard_owner_names;
        let resolved = self
            .hud
            .scoreboard
            .owner_ids
            .iter()
            .filter_map(|&id| names?.actor_display_name(id).map(|name| (id, name)));
        // The world can rename or remove an owner without changing the objective.
        let mut previous = owners.names.iter();
        if resolved.clone().all(|(id, name)| {
            previous.next().is_some_and(|(&old_id, old)| {
                id == old_id && (Arc::ptr_eq(&name, old) || name == *old)
            })
        }) && previous.next().is_none()
        {
            return false;
        }
        owners.replace(resolved)
    }
}

impl PresentedScoreboardCache {
    fn read(&mut self, store: &ScoreboardStore) {
        if self.revision != Some(store.revision()) {
            self.raw = projection(store, ScoreboardPresentationScope::HudSidebar);
            self.owner_ids.clear();
            self.owner_ids.extend(
                self.raw
                    .iter()
                    .flat_map(|projection| &projection.rows)
                    .filter_map(|row| match row.owner {
                        ScoreOwner::Player(id) | ScoreOwner::Entity(id) => Some(id),
                        _ => None,
                    }),
            );
            self.owner_ids.sort_unstable();
            self.owner_ids.dedup();
            self.revision = Some(store.revision());
            self.projection = None;
        }
    }

    pub(super) fn refresh(
        &mut self,
        store: &ScoreboardStore,
        owner_names: &ScoreboardOwnerNameAuthority,
    ) -> Option<&PresentedScoreboard> {
        self.read(store);
        if self.projection.is_none() || self.owner_names_revision != owner_names.revision {
            self.projection = Some(present(
                self.raw.as_ref()?,
                ScoreboardPresentationScope::HudSidebar,
                |owner| owner_names.resolve(owner),
            ));
            self.owner_names_revision = owner_names.revision;
        }
        self.projection.as_ref()
    }
}

impl ScoreboardOwnerNameAuthority {
    /// Identifies the names used by the retained sidebar projection.
    pub(super) fn revision(&self) -> u64 {
        self.revision
    }

    /// Whether the names changed.
    pub(super) fn replace(&mut self, names: impl IntoIterator<Item = (i64, Arc<str>)>) -> bool {
        let next = names
            .into_iter()
            .filter(|(_, name)| !name.is_empty())
            .collect::<BTreeMap<_, _>>();
        if self.names == next {
            return false;
        }
        self.names = next;
        self.revision = self.revision.saturating_add(1);
        true
    }

    fn resolve(&self, owner: &ScoreOwner) -> Option<Arc<str>> {
        match owner {
            ScoreOwner::Player(unique_id) | ScoreOwner::Entity(unique_id) => {
                self.names.get(unique_id).cloned()
            }
            ScoreOwner::FakePlayer(name) => Some(Arc::clone(name)),
            ScoreOwner::None => None,
        }
    }
}

/// Converts one authoritative score into its presented value under the
/// objective's render type. Hearts values are a bounded provisional
/// placeholder — the score reads as half-hearts capped to one ten-heart row —
/// because no in-repo authority fixes the native hearts-style presentation.
fn presented_score_value(render_type: ScoreRenderType, score: i32) -> PresentedScoreValue {
    match render_type {
        ScoreRenderType::Integer => PresentedScoreValue::Text(Arc::from(score.to_string())),
        ScoreRenderType::Hearts => {
            let halves = score.clamp(0, i32::from(MAX_PRESENTED_SCOREBOARD_HEARTS) * 2);
            PresentedScoreValue::Hearts {
                full_hearts: (halves / 2) as u8,
                half_heart: halves % 2 == 1,
            }
        }
    }
}

/// Bounded fallback for protocol owners no name authority can answer
/// (unloaded players, XUID-keyed scores): their raw retained numeric identity
/// stays visible instead of the row disappearing. Provisional until an exact
/// owner-name authority covers those owners.
fn fallback_owner_label(owner: &ScoreOwner) -> Arc<str> {
    match owner {
        ScoreOwner::Player(unique_id) | ScoreOwner::Entity(unique_id) => {
            Arc::from(unique_id.to_string())
        }
        ScoreOwner::FakePlayer(_) | ScoreOwner::None => Arc::from(""),
    }
}

fn projection(
    store: &ScoreboardStore,
    scope: ScoreboardPresentationScope,
) -> Option<ui::ScoreboardProjection> {
    store.projection_bounded(scope.slot(), scope.maximum_rows(), |owner| {
        !matches!(owner, ScoreOwner::None)
    })
}

#[cfg(test)]
pub(super) fn project_scoreboard_for_scope(
    store: &ScoreboardStore,
    scope: ScoreboardPresentationScope,
    resolve_protocol_owner: impl FnMut(&ScoreOwner) -> Option<Arc<str>>,
) -> Option<PresentedScoreboard> {
    Some(present(
        &projection(store, scope)?,
        scope,
        resolve_protocol_owner,
    ))
}

fn present(
    projection: &ui::ScoreboardProjection,
    scope: ScoreboardPresentationScope,
    mut resolve_protocol_owner: impl FnMut(&ScoreOwner) -> Option<Arc<str>>,
) -> PresentedScoreboard {
    let rows = projection
        .rows
        .iter()
        .filter_map(|row| {
            let label = match &row.owner {
                ScoreOwner::FakePlayer(label) => Arc::clone(label),
                ScoreOwner::Player(_) | ScoreOwner::Entity(_) => resolve_protocol_owner(&row.owner)
                    .unwrap_or_else(|| fallback_owner_label(&row.owner)),
                ScoreOwner::None => return None,
            };
            Some(PresentedScoreboardRow {
                score: row.score,
                label,
                value: presented_score_value(projection.render_type, row.score),
            })
        })
        .collect();
    PresentedScoreboard {
        scope,
        title: Arc::clone(&projection.display_name),
        rows,
    }
}
