//! The queries mods keep reading and the latest answer to each.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use mod_api::local_terrain::{BlockState, Error, MAX_QUERIES, Query, Region};
use serde::Deserialize;

/// How long a query stays subscribed after its last read.
const RETENTION: Duration = Duration::from_secs(2);
/// How long the companion may go without reporting on a query before it counts as gone.
pub(super) const SILENCE: Duration = Duration::from_secs(5);

/// Bookkeeping only: nothing here parses, waits or performs I/O.
pub(super) struct Queries {
    session: u64,
    subscribed: Vec<Subscription>,
    last_id: u64,
    revision: u64,
    closed: bool,
}

struct Subscription {
    /// Never reused, so an answer cannot reach a later query.
    id: u64,
    query: Query,
    last_read: Instant,
    /// When the companion last reported on this query, or when the query began.
    last_heard: Instant,
    failed: bool,
    region: Option<Arc<Region>>,
    /// The reply whose parts are arriving.
    partial: Option<Partial>,
    /// Newest complete reply; an older one is ignored.
    sequence: u64,
}

struct Partial {
    sequence: u64,
    total: usize,
    parts: Vec<String>,
}

/// One part of a reply, as a line of the companion's log carries it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Frame {
    pub nonce: String,
    pub id: u64,
    pub sequence: u64,
    pub part: usize,
    pub total: usize,
    pub data: String,
}

/// A complete reply, to be parsed without holding the queries.
pub(super) struct Reply {
    pub id: u64,
    pub query: Query,
    pub json: String,
}

/// What the companion reports about one query.
pub(super) enum Report {
    /// It is loading, or scanning without a change to send.
    Working,
    /// It cannot load the region and keeps retrying.
    Failed,
    /// A complete scan, checked against the query.
    Scanned {
        palette: Vec<BlockState>,
        cells: Vec<u16>,
    },
}

impl Queries {
    pub(super) fn new(session: u64) -> Self {
        Self {
            session,
            subscribed: Vec::new(),
            last_id: 0,
            revision: 0,
            closed: false,
        }
    }

    /// Subscribes `query` and returns its latest region. A query is pending from its first read
    /// until it is answered, and unavailable only once the companion fails or falls silent.
    pub(super) fn read(
        &mut self,
        query: &Query,
        now: Instant,
    ) -> Result<Option<Arc<Region>>, Error> {
        if self.closed {
            return Err(Error::Unavailable);
        }
        self.expire(now);
        if let Some(held) = self.subscribed.iter_mut().find(|held| held.query == *query) {
            held.last_read = now;
            if held.failed || now.duration_since(held.last_heard) > SILENCE {
                return Err(Error::Unavailable);
            }
            return Ok(held.region.clone());
        }
        if self.subscribed.len() == MAX_QUERIES {
            return Err(Error::BudgetExhausted);
        }
        self.last_id += 1;
        self.subscribed.push(Subscription {
            id: self.last_id,
            query: query.clone(),
            last_read: now,
            last_heard: now,
            failed: false,
            region: None,
            partial: None,
            sequence: 0,
        });
        Ok(None)
    }

    /// The queries still being read, by id.
    pub(super) fn wanted(&mut self, now: Instant) -> Vec<(u64, Query)> {
        self.expire(now);
        self.subscribed
            .iter()
            .map(|held| (held.id, held.query.clone()))
            .collect()
    }

    fn expire(&mut self, now: Instant) {
        self.subscribed
            .retain(|held| now.duration_since(held.last_read) < RETENTION);
    }

    /// Drops every query.
    pub(super) fn clear(&mut self) {
        self.subscribed.clear();
    }

    /// Drops every query and refuses new ones, once the server is gone.
    pub(super) fn close(&mut self) {
        self.clear();
        self.closed = true;
    }

    /// Adds one part of a reply and returns the reply its last part completes. A reply with a
    /// missing part is dropped when a newer one begins.
    pub(super) fn assemble(&mut self, frame: Frame) -> Option<Reply> {
        let held = self
            .subscribed
            .iter_mut()
            .find(|held| held.id == frame.id)?;
        if frame.sequence <= held.sequence {
            return None;
        }
        let newer = held
            .partial
            .as_ref()
            .is_none_or(|partial| partial.sequence < frame.sequence);
        if frame.part == 0 && newer {
            held.partial = Some(Partial {
                sequence: frame.sequence,
                total: frame.total,
                parts: Vec::new(),
            });
        }
        let partial = held.partial.as_mut().filter(|partial| {
            (partial.sequence, partial.total, partial.parts.len())
                == (frame.sequence, frame.total, frame.part)
        })?;
        partial.parts.push(frame.data);
        if partial.parts.len() < partial.total {
            return None;
        }
        let json = held.partial.take()?.parts.concat();
        held.sequence = frame.sequence;
        Some(Reply {
            id: held.id,
            query: held.query.clone(),
            json,
        })
    }

    /// Records what a reply said about query `id`, if it is still subscribed. The companion sends
    /// only scans that changed, so each one is a new revision.
    pub(super) fn record(&mut self, id: u64, report: Report, now: Instant) {
        let Some(held) = self.subscribed.iter_mut().find(|held| held.id == id) else {
            return;
        };
        held.last_heard = now;
        held.failed = matches!(report, Report::Failed);
        if let Report::Scanned { palette, cells } = report {
            self.revision += 1;
            held.region = Some(Arc::new(Region {
                session: self.session,
                revision: self.revision,
                palette,
                cells,
            }));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(50);

    fn query(x: i32) -> Query {
        Query {
            dimension: 0,
            min: [x, 64, 0],
            size: [1; 3],
            load: false,
        }
    }

    fn scanned(name: &str) -> Report {
        Report::Scanned {
            palette: vec![BlockState {
                name: name.into(),
                states: "{}".into(),
            }],
            cells: vec![0],
        }
    }

    fn part(sequence: u64, part: usize, data: &str) -> Frame {
        Frame {
            nonce: String::new(),
            id: 1,
            sequence,
            part,
            total: 2,
            data: data.into(),
        }
    }

    /// Reads query 0 every tick for `time`, returning when it ends and every distinct answer.
    fn poll(
        queries: &mut Queries,
        mut now: Instant,
        time: Duration,
    ) -> (Instant, Vec<Result<bool, Error>>) {
        let end = now + time;
        let mut answers = Vec::new();
        while now < end {
            now += TICK;
            answers.push(queries.read(&query(0), now).map(|region| region.is_some()));
        }
        answers.dedup();
        (now, answers)
    }

    /// A first scan takes many frames, which must all read as pending.
    #[test]
    fn a_new_query_stays_pending_until_its_first_scan() {
        let start = Instant::now();
        let mut queries = Queries::new(1);
        let (now, answers) = poll(&mut queries, start, SILENCE - TICK);
        assert_eq!(answers, [Ok(false)]);
        queries.record(1, scanned("minecraft:stone"), now);
        assert_eq!(poll(&mut queries, now, TICK).1, [Ok(true)]);
    }

    /// Loading distant chunks can outlast the silence limit while the companion keeps reporting.
    #[test]
    fn a_companion_still_working_keeps_its_query_pending() {
        let mut now = Instant::now();
        let mut queries = Queries::new(1);
        for _ in 0..4 {
            let (end, answers) = poll(&mut queries, now, SILENCE - TICK);
            assert_eq!(answers, [Ok(false)]);
            queries.record(1, Report::Working, end);
            now = end;
        }
    }

    #[test]
    fn silence_and_failure_are_unavailable_until_the_companion_recovers() {
        let start = Instant::now();
        let mut queries = Queries::new(1);
        let (now, answers) = poll(&mut queries, start, SILENCE + TICK * 2);
        assert_eq!(answers, [Ok(false), Err(Error::Unavailable)]);
        queries.record(1, scanned("minecraft:stone"), now);
        assert_eq!(poll(&mut queries, now, TICK).1, [Ok(true)]);
        queries.record(1, Report::Failed, now);
        assert_eq!(poll(&mut queries, now, TICK).1, [Err(Error::Unavailable)]);
        queries.record(1, Report::Working, now);
        assert_eq!(poll(&mut queries, now, TICK).1, [Ok(true)], "the last scan");
    }

    #[test]
    fn unread_queries_end_and_free_their_place() {
        let start = Instant::now();
        let mut queries = Queries::new(1);
        for x in 0..MAX_QUERIES as i32 {
            assert_eq!(queries.read(&query(x), start), Ok(None));
        }
        assert_eq!(queries.read(&query(-1), start), Err(Error::BudgetExhausted));
        let later = start + RETENTION / 2;
        assert_eq!(queries.read(&query(0), later), Ok(None));
        assert_eq!(queries.wanted(start + RETENTION), [(1, query(0))]);
        assert_eq!(queries.read(&query(-1), start + RETENTION), Ok(None));
        // A reply for an ended query changes nothing.
        queries.record(2, scanned("minecraft:stone"), start + RETENTION);
        assert_eq!(queries.read(&query(1), start + RETENTION), Ok(None));
    }

    /// Two regions with equal contents still differ by stamp, so one never passes for the other.
    #[test]
    fn every_region_gets_its_own_revision() {
        let now = Instant::now();
        let mut queries = Queries::new(7);
        for x in 0..2 {
            queries.read(&query(x), now).unwrap();
        }
        queries.record(1, scanned("minecraft:stone"), now);
        queries.record(2, scanned("minecraft:stone"), now);
        queries.record(1, Report::Working, now);
        let mut stamp = |x| {
            let region = queries.read(&query(x), now).unwrap().unwrap();
            (region.session, region.revision)
        };
        assert_eq!([stamp(0), stamp(1)], [(7, 1), (7, 2)]);
    }

    #[test]
    fn replies_need_every_part_in_order_and_never_go_back() {
        let mut queries = Queries::new(1);
        queries.read(&query(0), Instant::now()).unwrap();
        assert!(queries.assemble(part(1, 1, "lost its start")).is_none());
        assert!(queries.assemble(part(2, 0, "abandoned")).is_none());
        assert!(queries.assemble(part(3, 0, "wor")).is_none());
        assert!(queries.assemble(part(2, 1, "stale")).is_none());
        let reply = queries.assemble(part(3, 1, "king")).expect("complete");
        assert_eq!((reply.id, reply.json.as_str()), (1, "working"));
        assert!(queries.assemble(part(3, 0, "a")).is_none());
        assert!(queries.assemble(part(3, 1, "repeat")).is_none());
    }

    #[test]
    fn a_closed_world_answers_nothing() {
        let now = Instant::now();
        let mut queries = Queries::new(1);
        queries.read(&query(0), now).unwrap();
        queries.close();
        assert!(queries.wanted(now).is_empty());
        assert_eq!(queries.read(&query(0), now), Err(Error::Unavailable));
    }
}
