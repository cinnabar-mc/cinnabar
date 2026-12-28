use super::{State, cinnabar, cinnabar::extension::local_terrain as local};
use crate::terrain::SubscriptionState;
use crate::terrain_columns::SharedAnswer;
use crate::{
    ColumnAnswer, ColumnRequest, TerrainColumnArea, TerrainColumnList, TerrainColumnQuery,
    TerrainColumnResult, TerrainLightQuery, TerrainLightReadResult, TerrainPosition, TerrainQuery,
    TerrainReadError, TerrainReadResult, TerrainRequest, TerrainSample, TerrainStamp,
};
use anyhow::{Result, bail};
use mod_api::local_terrain::{Error, Query, Region, Source};
use std::sync::Arc;

impl State {
    /// Spends one terrain call of this callback.
    fn charge_terrain_call(&mut self) -> Result<()> {
        self.terrain.calls += 1;
        if self.terrain.calls > mod_api::MAX_TERRAIN_CALLS {
            bail!("terrain read budget exhausted");
        }
        Ok(())
    }

    /// Spends one terrain call, even if admission fails, then returns the world of a gameplay frame.
    fn terrain_world(&mut self) -> Result<Result<&crate::WorldObservation, TerrainReadError>> {
        self.charge_terrain_call()?;
        if !self.grants.terrain {
            return Ok(Err(TerrainReadError::Denied));
        }
        let (Some(_), Some(world)) = (&self.snapshot, &self.player_state.world) else {
            return Ok(Err(TerrainReadError::Unavailable));
        };
        Ok(Ok(world))
    }

    /// Stages the subscription and exposes only samples from the observed world.
    fn read_terrain(
        &mut self,
        query: TerrainRequest,
    ) -> Result<Result<Option<&TerrainSample>, TerrainReadError>> {
        let world = match self.terrain_world()? {
            Ok(world) => world,
            Err(error) => return Ok(Err(error)),
        };
        let (x, y, z) = world.position;
        let scope = (world.session, world.dimension);
        if let Err(error) = crate::terrain_query_size(&query, [x, y, z]) {
            return Ok(Err(error));
        }
        if !self.terrain.pending_queries.contains(&query) {
            if self.terrain.subscriptions_full() {
                return Ok(Err(TerrainReadError::BudgetExhausted));
            }
            self.terrain.pending_queries.push(query);
        }
        let sample = self
            .terrain
            .subscriptions
            .iter()
            .find(|(candidate, _)| *candidate == query)
            .map(|(_, sample)| sample);
        Ok(match sample {
            Some(SubscriptionState::Failed(error)) => Err(*error),
            Some(SubscriptionState::Ready(region)) => {
                let stamp = region.stamp();
                Ok(((stamp.session, stamp.dimension) == scope).then_some(region.as_ref()))
            }
            _ => Ok(None),
        })
    }

    /// Column and change reads remain available when a screen owns input.
    fn connected_terrain_world(&self) -> Result<&crate::WorldObservation, TerrainReadError> {
        if !self.grants.terrain {
            return Err(TerrainReadError::Denied);
        }
        self.player_state
            .world
            .as_ref()
            .ok_or(TerrainReadError::Unavailable)
    }

    /// Subscribes one column request and returns its latest answer in the current world; none
    /// while it is pending.
    fn column_answer(
        &mut self,
        request: ColumnRequest,
    ) -> Result<Option<Arc<SharedAnswer>>, TerrainReadError> {
        let world = self.connected_terrain_world()?;
        let scope = (world.session, world.dimension);
        if !request.is_valid() {
            return Err(TerrainReadError::InvalidQuery);
        }
        if !self.terrain.columns.pending.contains(&request) {
            if self.terrain.subscriptions_full() {
                return Err(TerrainReadError::BudgetExhausted);
            }
            self.terrain.columns.pending.push(request);
        }
        self.terrain.columns.answer(&request, scope)
    }
}

impl cinnabar::extension::terrain::Host for State {
    /// Stage the read and its acknowledgement with the frame's terrain requests.
    fn read_block_changes(
        &mut self,
        min: TerrainPosition,
        max: TerrainPosition,
    ) -> Result<Result<cinnabar::extension::terrain::BlockChanges, TerrainReadError>> {
        self.charge_terrain_call()?;
        let world = match self.connected_terrain_world() {
            Ok(world) => world,
            Err(error) => return Ok(Err(error)),
        };
        let (x, y, z) = world.position;
        let region = crate::terrain_changes::Region {
            scope: (world.session, world.dimension),
            min,
            max,
        };
        if let Err(error) =
            crate::terrain::box_size(min, max, [x, y, z], mod_api::MAX_TERRAIN_CHANGE_EXTENT)
        {
            return Ok(Err(error));
        }
        if self.terrain.subscriptions_full()
            && !self
                .terrain
                .changes
                .pending
                .iter()
                .any(|(r, _)| *r == region)
        {
            return Ok(Err(TerrainReadError::BudgetExhausted));
        }
        Ok(Ok(self.terrain.changes.read(region)))
    }

    /// Admits bounded visual rules as part of the normal callback transaction.
    fn set_surface_rules(
        &mut self,
        rules: Vec<cinnabar::extension::terrain::SurfaceRule>,
    ) -> Result<Result<(), String>> {
        use mod_api::terrain_surface::{Clause, Condition, Rule};
        self.environment.write()?;
        if !self.grants.render_material {
            return Ok(Err("render material capability denied".into()));
        }
        if rules.len() > mod_api::terrain_surface::MAX_RULES {
            return Ok(Err("too many terrain surface rules".into()));
        }
        let rules: Vec<_> = rules
            .into_iter()
            .map(|rule| Rule {
                groups: rule.groups,
                border: rule.border,
                clauses: rule
                    .clauses
                    .into_iter()
                    .map(|clause| Clause {
                        tiles: clause.tiles,
                        conditions: clause
                            .conditions
                            .into_iter()
                            .map(|condition| Condition {
                                offset: [
                                    condition.offset.0,
                                    condition.offset.1,
                                    condition.offset.2,
                                ],
                                present: condition.present,
                            })
                            .collect(),
                    })
                    .collect(),
            })
            .collect();
        if !mod_api::terrain_surface::validate(&rules) {
            return Ok(Err("invalid terrain surface rules".into()));
        }
        self.environment.pending_surface_rules = Some(rules);
        Ok(Ok(()))
    }

    fn read_region(
        &mut self,
        query: TerrainQuery,
        after: Option<TerrainStamp>,
    ) -> Result<Result<TerrainReadResult, TerrainReadError>> {
        Ok(self
            .read_terrain(TerrainRequest::Blocks(query))?
            .map(|sample| match sample {
                Some(TerrainSample::Blocks(region)) if after == Some(region.stamp) => {
                    TerrainReadResult::Unchanged(region.stamp)
                }
                Some(TerrainSample::Blocks(region)) => TerrainReadResult::Changed(region.clone()),
                _ => TerrainReadResult::Pending,
            }))
    }

    fn read_region_light(
        &mut self,
        query: TerrainLightQuery,
        after: Option<TerrainStamp>,
    ) -> Result<Result<TerrainLightReadResult, TerrainReadError>> {
        Ok(self
            .read_terrain(TerrainRequest::Light(query))?
            .map(|sample| match sample {
                Some(TerrainSample::Light(region)) if after == Some(region.stamp) => {
                    TerrainLightReadResult::Unchanged(region.stamp)
                }
                Some(TerrainSample::Light(region)) => {
                    TerrainLightReadResult::Changed(region.clone())
                }
                _ => TerrainLightReadResult::Pending,
            }))
    }

    /// Subscribes a search and returns its latest answer in the current world: matching loaded
    /// blocks found so far, nearest the feet first. A new search returns none.
    fn find_blocks(
        &mut self,
        identifiers: Vec<String>,
        range: f32,
        limit: u32,
    ) -> Result<Result<Vec<TerrainPosition>, TerrainReadError>> {
        let world = match self.terrain_world()? {
            Ok(world) => world,
            Err(error) => return Ok(Err(error)),
        };
        let scope = (world.session, world.dimension);
        let search = match crate::BlockSearch::admit(identifiers, range, limit) {
            Ok(search) => search,
            Err(error) => return Ok(Err(error)),
        };
        if !self.terrain.pending_searches.contains(&search) {
            if self.terrain.subscriptions_full() {
                return Ok(Err(TerrainReadError::BudgetExhausted));
            }
            self.terrain.pending_searches.push(search.clone());
        }
        let sample = self
            .terrain
            .searches
            .iter()
            .find(|(candidate, _)| *candidate == search)
            .and_then(|(_, sample)| sample.as_ref());
        Ok(match sample {
            Some(Err(error)) => Err(*error),
            Some(Ok(found)) if (found.session, found.dimension) == scope => Ok(found
                .positions
                .iter()
                .take(search.limit as usize)
                .copied()
                .collect()),
            _ => Ok(Vec::new()),
        })
    }

    /// Subscribes a column list and returns its latest answer in the current world.
    fn list_columns(
        &mut self,
        area: TerrainColumnArea,
    ) -> Result<Result<Option<TerrainColumnList>, TerrainReadError>> {
        self.charge_terrain_call()?;
        let answer = self.column_answer(ColumnRequest::List(area));
        Ok(answer.map(|shared| match &shared?.answer {
            ColumnAnswer::List(listed) => Some(listed.list.clone()),
            ColumnAnswer::Column(_) | ColumnAnswer::TooLarge(_) => None,
        }))
    }

    /// Subscribes a column read and returns its latest answer in the current world.
    fn read_column(
        &mut self,
        query: TerrainColumnQuery,
        after: Option<TerrainStamp>,
    ) -> Result<Result<TerrainColumnResult, TerrainReadError>> {
        self.charge_terrain_call()?;
        let answer = self.column_answer(ColumnRequest::Read(query));
        Ok(answer.and_then(|shared| {
            let Some(shared) = shared else {
                return Ok(TerrainColumnResult::Pending);
            };
            match &shared.answer {
                ColumnAnswer::Column(column) if after == Some(column.stamp) => {
                    Ok(TerrainColumnResult::Unchanged(column.stamp))
                }
                ColumnAnswer::Column(column) => {
                    self.terrain.columns.deliver(shared.bytes)?;
                    Ok(TerrainColumnResult::Changed(column.clone()))
                }
                ColumnAnswer::TooLarge(_) => Err(TerrainReadError::LimitExceeded),
                ColumnAnswer::List(_) => Ok(TerrainColumnResult::Pending),
            }
        }))
    }
}

impl crate::ModHost {
    /// Offers the connected local world's blocks until the next offer. Only a running guest that
    /// was granted them takes it.
    pub fn offer_local_terrain(&mut self, source: Option<&Arc<dyn Source>>) {
        let granted = self.is_active() && self.grants().local_terrain;
        self.instance.store.data_mut().terrain.local = source.filter(|_| granted).cloned();
    }
}

impl local::Host for State {
    /// Subscribes a query with the open local world's server and returns its latest scan.
    fn read_region(
        &mut self,
        query: local::Query,
        after: Option<local::Stamp>,
    ) -> Result<Result<local::ReadResult, local::ReadError>> {
        self.terrain.calls += 1;
        if self.terrain.calls > mod_api::MAX_TERRAIN_CALLS {
            return Ok(Err(local::ReadError::BudgetExhausted));
        }
        if !self.grants.local_terrain || query.load && !self.grants.local_terrain_load {
            return Ok(Err(local::ReadError::Denied));
        }
        let query = Query {
            dimension: query.dimension,
            min: [query.min.x, query.min.y, query.min.z],
            size: query.size.into(),
            load: query.load,
        };
        if !query.valid() {
            return Ok(Err(local::ReadError::InvalidQuery));
        }
        let (Some(source), Some(_)) = (&self.terrain.local, &self.player_state.world) else {
            return Ok(Err(local::ReadError::Unavailable));
        };
        Ok(match source.read(&query) {
            Ok(Some(region)) => {
                let stamp = local::Stamp {
                    session: region.session,
                    revision: region.revision,
                };
                Ok(if after == Some(stamp) {
                    local::ReadResult::Unchanged(stamp)
                } else {
                    local::ReadResult::Changed(local_region(stamp, &region))
                })
            }
            Ok(None) => Ok(local::ReadResult::Pending),
            Err(Error::Unavailable) => Err(local::ReadError::Unavailable),
            Err(Error::BudgetExhausted) => Err(local::ReadError::BudgetExhausted),
        })
    }
}

fn local_region(stamp: local::Stamp, region: &Region) -> local::Region {
    local::Region {
        stamp,
        palette: region
            .palette
            .iter()
            .map(|block| local::BlockState {
                name: block.name.clone(),
                states: block.states.clone(),
            })
            .collect(),
        cells: region.cells.clone(),
    }
}

#[cfg(test)]
#[path = "terrain_host_column_tests.rs"]
mod column_tests;

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        GameplaySnapshot, GameplayVector3, ModGrants, TerrainGeometry, TerrainLightChannels,
        TerrainLightRegion, TerrainPosition, TerrainRefresh, TerrainRegion,
    };
    use cinnabar::extension::terrain::Host as _;
    pub(super) fn state(grants: ModGrants) -> State {
        let mut value = State::new(grants, String::new(), Default::default());
        value.snapshot = Some(GameplaySnapshot {
            session: 1,
            dimension: 0,
            eye: GameplayVector3 {
                x: 0.,
                y: 1.62,
                z: 0.,
            },
            yaw: 0.,
            pitch: 0.,
            attack_held: false,
            frame_seconds: 0.016,
        });
        value.player_state.world = Some(crate::WorldObservation {
            session: 1,
            dimension: 0,
            world: "fixture".into(),
            position: (0., 0., 0.),
            alive: true,
            runtime_id: 1,
        });
        value
    }
    #[test]
    fn surface_rules_require_material_authority_and_commit_transactionally() {
        use cinnabar::extension::terrain::{SurfaceClause, SurfaceRule};
        let rules = vec![SurfaceRule {
            groups: vec![vec!["test:panel".into()]],
            border: 16,
            clauses: vec![SurfaceClause {
                conditions: vec![],
                tiles: 1,
            }],
        }];
        let mut denied = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        assert!(denied.set_surface_rules(rules.clone()).unwrap().is_err());
        let mut owner = state(ModGrants {
            render_material: true,
            ..Default::default()
        });
        owner.set_surface_rules(rules.clone()).unwrap().unwrap();
        assert!(owner.environment.surface_rules.is_empty());
        owner.environment.commit();
        assert_eq!(owner.environment.surface_rules.len(), 1);
        owner.environment.begin_callback();
        owner.set_surface_rules(vec![]).unwrap().unwrap();
        owner.environment.rollback();
        owner.environment.commit();
        assert_eq!(owner.environment.surface_rules.len(), 1);
        owner.set_surface_rules(vec![]).unwrap().unwrap();
        owner.environment.commit();
        assert!(owner.environment.surface_rules.is_empty());
        owner.set_surface_rules(rules).unwrap().unwrap();
        owner.environment.commit();
        owner.reset_presentation();
        assert!(owner.environment.surface_rules.is_empty());
    }

    fn query(x: i32) -> TerrainQuery {
        TerrainQuery {
            min: TerrainPosition { x, y: 0, z: 0 },
            max: TerrainPosition {
                x: x + 1,
                y: 1,
                z: 1,
            },
            geometry: TerrainGeometry::COLLISION,
        }
    }
    fn blocks(session: u64, dimension: i32) -> TerrainRefresh {
        TerrainRefresh::Replace(std::sync::Arc::new(TerrainSample::Blocks(TerrainRegion {
            stamp: TerrainStamp {
                session,
                dimension,
                registry: 0,
                revision: 0,
            },
            chunks: vec![],
            layer_count: 1,
            loaded: vec![1],
            states: vec![0],
            palette: vec![],
            shape_offsets: vec![0, 0],
            shape_boxes: vec![],
            overrides: vec![],
        })))
    }
    /// Commits the staged query, then supplies `refresh` for it as the next frame would.
    fn sample(value: &mut State, refresh: TerrainRefresh) {
        value.terrain.commit();
        value.terrain.refresh(0, |_, _| refresh);
        value.terrain.begin_frame();
    }
    #[test]
    fn block_changes_allow_large_boxes_behind_screens_within_both_corners() {
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        let corner = |n| TerrainPosition { x: n, y: n, z: n };
        let (min, max) = (corner(-64), corner(64));
        assert!(value.read_block_changes(min, max).unwrap().is_ok());
        value.terrain.commit();
        value.terrain.begin_frame();
        value.snapshot = None;
        assert!(value.read_block_changes(min, max).unwrap().is_ok());
        assert_eq!(
            value.read_region(query(0), None).unwrap(),
            Err(TerrainReadError::Unavailable)
        );
        assert_eq!(
            value.read_block_changes(min, corner(65)).unwrap(),
            Err(TerrainReadError::InvalidQuery)
        );
        assert!(
            value
                .read_block_changes(corner(1), corner(129))
                .unwrap()
                .is_ok()
        );
        for (lo, hi) in [(-129, -1), (2, 130)] {
            assert_eq!(
                value.read_block_changes(corner(lo), corner(hi)).unwrap(),
                Err(TerrainReadError::OutOfRange)
            );
        }
        value.player_state.world = None;
        assert_eq!(
            value.read_block_changes(min, max).unwrap(),
            Err(TerrainReadError::Unavailable)
        );
    }

    #[test]
    fn block_changes_share_terrain_admission_and_clear_with_world() {
        let q = query(0);
        let mut denied = state(Default::default());
        assert_eq!(
            denied.read_block_changes(q.min, q.max).unwrap(),
            Err(TerrainReadError::Denied)
        );
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        assert_eq!(
            value.read_block_changes(q.min, q.min).unwrap(),
            Err(TerrainReadError::InvalidQuery)
        );
        for x in 0..mod_api::MAX_TERRAIN_QUERIES as i32 {
            let q = query(x);
            let batch = value.read_block_changes(q.min, q.max).unwrap().unwrap();
            assert_eq!((batch.session, batch.dimension, batch.sequence), (1, 0, 0));
        }
        assert!(value.read_block_changes(q.min, q.max).unwrap().is_ok());
        let extra = query(10);
        assert_eq!(
            value.read_block_changes(extra.min, extra.max).unwrap(),
            Err(TerrainReadError::BudgetExhausted)
        );
        value.terrain.commit();
        value.terrain.begin_frame();
        let mut callback = value.frame_transaction();
        callback.read_block_changes(q.min, q.max).unwrap().unwrap();
        value.accept_frame(callback, true, true, 0);
        assert_eq!(value.terrain.changes.pending.len(), 1);
        value.clear_world_output();
        assert!(value.terrain.changes.pending.is_empty());
    }

    #[test]
    fn terrain_is_denied_by_default() {
        let mut value = state(ModGrants::default());
        assert_eq!(
            value.read_region(query(0), None).unwrap(),
            Err(TerrainReadError::Denied)
        );
        assert!(value.terrain.pending_queries.is_empty());
    }

    /// Light reads need a channel and share the grant and subscription limit with blocks.
    #[test]
    fn light_admission_is_bounded() {
        let mut value = state(ModGrants::default());
        let mut light = TerrainLightQuery {
            min: query(0).min,
            max: query(0).max,
            channels: TerrainLightChannels::empty(),
        };
        assert_eq!(
            value.read_region_light(light, None).unwrap(),
            Err(TerrainReadError::Denied)
        );
        value.grants.terrain = true;
        assert_eq!(
            value.read_region_light(light, None).unwrap(),
            Err(TerrainReadError::InvalidQuery)
        );
        light.channels = TerrainLightChannels::BLOCK;
        for _ in 0..2 {
            assert_eq!(
                value.read_region_light(light, None).unwrap(),
                Ok(TerrainLightReadResult::Pending)
            );
        }
        for x in 0..mod_api::MAX_TERRAIN_QUERIES as i32 - 1 {
            value.read_region(query(x), None).unwrap().unwrap();
        }
        light.channels = TerrainLightChannels::SKY;
        assert_eq!(
            value.read_region_light(light, None).unwrap(),
            Err(TerrainReadError::BudgetExhausted)
        );
    }

    /// A light replacement leaves the matching block query's stamp and payload intact.
    #[test]
    fn light_and_blocks_keep_independent_stamps() {
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        let light = TerrainLightQuery {
            min: query(0).min,
            max: query(0).max,
            channels: TerrainLightChannels::BLOCK,
        };
        let solved = |level| {
            TerrainRefresh::Replace(std::sync::Arc::new(TerrainSample::Light(
                TerrainLightRegion {
                    stamp: TerrainStamp {
                        session: 1,
                        dimension: 0,
                        registry: 0,
                        revision: 0,
                    },
                    chunks: vec![],
                    sky_light: vec![],
                    block_light: vec![level],
                },
            )))
        };
        value.read_region(query(0), None).unwrap().unwrap();
        value.read_region_light(light, None).unwrap().unwrap();
        value.terrain.commit();
        value.terrain.refresh(0, |_, _| blocks(1, 0));
        value.terrain.refresh(1, |_, _| solved(255));
        value.terrain.begin_frame();
        let Ok(TerrainReadResult::Changed(blocks)) = value.read_region(query(0), None).unwrap()
        else {
            panic!("expected blocks")
        };
        let Ok(TerrainLightReadResult::Changed(first)) =
            value.read_region_light(light, Some(blocks.stamp)).unwrap()
        else {
            panic!("expected light")
        };
        assert_eq!(first.block_light, [255]);
        value.terrain.commit();
        value.terrain.refresh(1, |_, _| solved(0));
        value.terrain.begin_frame();
        assert_eq!(
            value.read_region(query(0), Some(blocks.stamp)).unwrap(),
            Ok(TerrainReadResult::Unchanged(blocks.stamp))
        );
        assert!(
            matches!(value.read_region_light(light, Some(first.stamp)).unwrap(),
            Ok(TerrainLightReadResult::Changed(next)) if next.block_light == [0] && next.stamp != first.stamp)
        );
    }
    #[test]
    fn reads_deduplicate_and_deliver_changed_then_unchanged() {
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        for _ in 0..2 {
            assert_eq!(
                value.read_region(query(0), None).unwrap(),
                Ok(TerrainReadResult::Pending)
            );
        }
        assert_eq!(value.terrain.pending_queries.len(), 1);
        sample(&mut value, blocks(1, 0));
        let Ok(TerrainReadResult::Changed(first)) = value.read_region(query(0), None).unwrap()
        else {
            panic!("a sample was supplied");
        };
        assert_eq!(
            value.read_region(query(0), Some(first.stamp)).unwrap(),
            Ok(TerrainReadResult::Unchanged(first.stamp))
        );
        sample(&mut value, blocks(1, 0));
        assert!(matches!(
            value.read_region(query(0), Some(first.stamp)).unwrap(),
            Ok(TerrainReadResult::Changed(next)) if next.stamp.revision > first.stamp.revision
        ));
        sample(
            &mut value,
            TerrainRefresh::Failed(TerrainReadError::LimitExceeded),
        );
        assert_eq!(
            value.read_region(query(0), None).unwrap(),
            Err(TerrainReadError::LimitExceeded)
        );
    }
    #[test]
    fn invalid_and_excess_queries_are_typed_errors() {
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        let mut empty = query(0);
        empty.max.x = 0;
        assert_eq!(
            value.read_region(empty, None).unwrap(),
            Err(TerrainReadError::InvalidQuery)
        );
        assert_eq!(
            value.read_region(query(500), None).unwrap(),
            Err(TerrainReadError::OutOfRange)
        );
        for x in 0..mod_api::MAX_TERRAIN_QUERIES as i32 {
            assert!(value.read_region(query(x), None).unwrap().is_ok());
        }
        assert_eq!(
            value.read_region(query(-1), None).unwrap(),
            Err(TerrainReadError::BudgetExhausted)
        );
        value.player_state.world = None;
        assert_eq!(
            value.read_region(query(0), None).unwrap(),
            Err(TerrainReadError::Unavailable)
        );
    }
    /// A query admitted against the feet is one the client can sample, and the eye's height
    /// above the feet never admits a query the client would reject.
    #[test]
    fn admission_and_sampling_share_the_feet_origin() {
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        let feet = [0., 0., 0.];
        for (y, admitted) in [(-128, true), (128, true), (129, false)] {
            let mut query = query(0);
            query.min.y = y;
            query.max.y = y + 1;
            let read = value.read_region(query, None).unwrap();
            assert_eq!(read.is_ok(), admitted, "{y}");
            assert_eq!(
                crate::terrain_query_size(&TerrainRequest::Blocks(query), feet).is_ok(),
                admitted
            );
            value.terrain.begin_frame();
        }
    }
    #[test]
    fn terrain_uses_the_observed_world_session_instead_of_the_actor_session() {
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        value.player_state.world = Some(crate::WorldObservation {
            session: 7,
            dimension: 2,
            world: "fixture".into(),
            position: (0., 0., 0.),
            alive: true,
            runtime_id: 1,
        });
        value.read_region(query(0), None).unwrap().unwrap();
        for (session, dimension, delivered) in [(7, 2, true), (1, 2, false), (7, 0, false)] {
            sample(&mut value, blocks(session, dimension));
            let result = value.read_region(query(0), None).unwrap().unwrap();
            assert_eq!(
                matches!(result, TerrainReadResult::Changed(_)),
                delivered,
                "{session} {dimension}"
            );
        }
    }

    fn ores() -> Vec<String> {
        vec![
            "minecraft:diamond_ore".into(),
            "minecraft:ancient_debris".into(),
        ]
    }
    fn position(x: i32) -> TerrainPosition {
        TerrainPosition { x, y: 0, z: 0 }
    }
    /// Answers the committed search as the client would before the next frame.
    fn answer(value: &mut State, answer: Result<crate::FoundBlocks, TerrainReadError>) {
        value.terrain.commit();
        for (_, sample) in &mut value.terrain.searches {
            *sample = Some(answer.clone());
        }
        value.terrain.begin_frame();
    }
    #[test]
    fn find_blocks_needs_terrain_authority_and_a_gameplay_frame() {
        let mut denied = state(ModGrants::default());
        assert_eq!(
            denied.find_blocks(ores(), 32.0, 8).unwrap(),
            Err(TerrainReadError::Denied)
        );
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        value.snapshot = None;
        assert_eq!(
            value.find_blocks(ores(), 32.0, 8).unwrap(),
            Err(TerrainReadError::Unavailable)
        );
        assert!(value.terrain.pending_searches.is_empty());
    }
    #[test]
    fn find_blocks_subscribes_then_returns_the_nearest_matches_in_the_current_world() {
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        assert_eq!(value.find_blocks(ores(), 32.0, 2).unwrap(), Ok(Vec::new()));
        let reordered = vec![ores()[1].clone(), ores()[0].clone()];
        assert_eq!(
            value.find_blocks(reordered, 32.0, 2).unwrap(),
            Ok(Vec::new())
        );
        assert_eq!(
            value.terrain.pending_searches.len(),
            1,
            "equal searches share one"
        );
        let nearest = vec![position(1), position(-2), position(3)];
        answer(
            &mut value,
            Ok(crate::FoundBlocks {
                session: 1,
                dimension: 0,
                positions: nearest.clone(),
            }),
        );
        assert_eq!(
            value.find_blocks(ores(), 32.0, 2).unwrap(),
            Ok(nearest[..2].to_vec())
        );
        answer(
            &mut value,
            Ok(crate::FoundBlocks {
                session: 1,
                dimension: -1,
                positions: nearest,
            }),
        );
        assert_eq!(
            value.find_blocks(ores(), 32.0, 2).unwrap(),
            Ok(Vec::new()),
            "an answer from another world is never delivered"
        );
        answer(&mut value, Err(TerrainReadError::LimitExceeded));
        assert_eq!(
            value.find_blocks(ores(), 32.0, 2).unwrap(),
            Err(TerrainReadError::LimitExceeded)
        );
        value.terrain.commit();
        value.terrain.begin_frame();
        value.terrain.commit();
        assert!(
            value.terrain.searches.is_empty(),
            "a search not renewed is unsubscribed"
        );
    }
    #[test]
    fn find_blocks_shares_the_terrain_query_and_call_budgets() {
        let mut value = state(ModGrants {
            terrain: true,
            ..Default::default()
        });
        assert_eq!(
            value
                .find_blocks(ores(), mod_api::MAX_TERRAIN_DISTANCE as f32 + 1.0, 1)
                .unwrap(),
            Err(TerrainReadError::OutOfRange)
        );
        assert_eq!(
            value
                .find_blocks(ores(), 8.0, mod_api::MAX_FOUND_BLOCKS as u32 + 1)
                .unwrap(),
            Err(TerrainReadError::LimitExceeded)
        );
        for x in 0..mod_api::MAX_TERRAIN_QUERIES as i32 - 1 {
            assert!(value.read_region(query(x), None).unwrap().is_ok());
        }
        assert!(value.find_blocks(ores(), 16.0, 1).unwrap().is_ok());
        assert_eq!(
            value.find_blocks(ores(), 24.0, 1).unwrap(),
            Err(TerrainReadError::BudgetExhausted)
        );
        assert_eq!(
            value.read_region(query(-1), None).unwrap(),
            Err(TerrainReadError::BudgetExhausted)
        );
        assert!(
            value.find_blocks(ores(), 16.0, 1).is_err(),
            "eight terrain calls per callback"
        );
    }

    /// A local world whose every query has the same latest scan.
    struct Scanned(Option<Arc<Region>>);

    impl Source for Scanned {
        fn read(&self, _: &Query) -> Result<Option<Arc<Region>>, Error> {
            Ok(self.0.clone())
        }
    }

    fn local_query() -> local::Query {
        local::Query {
            dimension: 1,
            min: position(0),
            size: (1, 1, 1),
            load: false,
        }
    }

    /// A guest granted local terrain in a world that has answered with `region`.
    fn local_state(region: Option<Region>) -> State {
        let mut value = state(ModGrants {
            local_terrain: true,
            ..Default::default()
        });
        value.terrain.local = Some(Arc::new(Scanned(region.map(Arc::new))));
        value
    }

    fn read_local(
        value: &mut State,
        query: local::Query,
        after: Option<local::Stamp>,
    ) -> Result<local::ReadResult, local::ReadError> {
        local::Host::read_region(value, query, after).unwrap()
    }

    #[test]
    fn local_reading_and_loading_need_separate_grants() {
        let mut value = local_state(None);
        let load = local::Query {
            load: true,
            ..local_query()
        };
        let pending = Ok(local::ReadResult::Pending);
        let denied = Err(local::ReadError::Denied);
        assert_eq!(read_local(&mut value, local_query(), None), pending);
        assert_eq!(read_local(&mut value, load, None), denied);
        value.grants.local_terrain_load = true;
        assert_eq!(read_local(&mut value, load, None), pending);
        value.grants.local_terrain = false;
        assert_eq!(read_local(&mut value, load, None), denied);
        assert_eq!(read_local(&mut value, local_query(), None), denied);
    }

    #[test]
    fn a_local_stamp_skips_contents_the_mod_already_has() {
        let unknown = vec![mod_api::local_terrain::UNKNOWN];
        let mut value = local_state(Some(Region {
            session: 3,
            revision: 5,
            palette: vec![],
            cells: unknown.clone(),
        }));
        let Ok(local::ReadResult::Changed(region)) = read_local(&mut value, local_query(), None)
        else {
            panic!("a scan was available");
        };
        assert_eq!(region.cells, unknown);
        assert_eq!(
            read_local(&mut value, local_query(), Some(region.stamp)),
            Ok(local::ReadResult::Unchanged(region.stamp))
        );
    }

    #[test]
    fn invalid_and_excess_local_reads_are_typed_errors() {
        let mut value = local_state(None);
        let empty = local::Query {
            size: (0, 1, 1),
            ..local_query()
        };
        assert_eq!(
            read_local(&mut value, empty, None),
            Err(local::ReadError::InvalidQuery)
        );
        for _ in 1..mod_api::MAX_TERRAIN_CALLS {
            assert!(read_local(&mut value, local_query(), None).is_ok());
        }
        assert_eq!(
            read_local(&mut value, local_query(), None),
            Err(local::ReadError::BudgetExhausted)
        );
    }

    /// A callback reads the world it started with, and finishing it must not bring back a source
    /// that was withdrawn meanwhile.
    #[test]
    fn a_finished_callback_does_not_restore_a_withdrawn_source() {
        let mut value = local_state(None);
        let mut callback = value.frame_transaction();
        value.terrain.local = None;
        assert_eq!(
            read_local(&mut callback, local_query(), None),
            Ok(local::ReadResult::Pending)
        );
        value.accept_frame(callback, true, true, 0);
        assert_eq!(
            read_local(&mut value, local_query(), None),
            Err(local::ReadError::Unavailable)
        );
    }

    /// A mod that is stopped or was never granted the read holds nothing that reaches the server.
    #[test]
    fn only_a_running_guest_with_the_grant_takes_the_local_source() {
        let source: Arc<dyn Source> = Arc::new(Scanned(None));
        let load = |local_terrain| {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("mod.wat");
            let guest = crate::tests::fixture("call $pressed if unreachable end", "Hello");
            std::fs::write(&path, guest).unwrap();
            let grants = ModGrants {
                local_terrain,
                ..Default::default()
            };
            crate::ModHost::load_with_grants(&path, grants).unwrap()
        };
        let holds = |host: &crate::ModHost| host.instance.store.data().terrain.local.is_some();

        let mut denied = load(false);
        denied.offer_local_terrain(Some(&source));
        assert!(!holds(&denied));

        let mut host = load(true);
        host.offer_local_terrain(Some(&source));
        assert!(holds(&host));
        assert!(host.frame(true).is_err());
        assert!(!holds(&host), "dropped by the quarantine");
        host.offer_local_terrain(Some(&source));
        assert!(!holds(&host));
    }
}
