//! One server's side of the companion protocol: queries go in as console commands and replies
//! come back as log lines, split to fit the console and marked with the launch's nonce.

use std::{
    collections::BTreeMap,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use mod_api::local_terrain::{
    BlockState, Error, MAX_CELLS, MAX_METADATA_BYTES, MAX_NAME_BYTES, MAX_STATE_BYTES, Query,
    Region, Source, UNKNOWN,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::queries::{Frame, Queries, Report};
use crate::local_worlds::{
    lock,
    process::{Instance as _, Process},
    world::{WorldError, failed},
};

/// Starts the part of a log line that belongs to the companion.
pub(super) const PREFIX: &str = "CINNABAR_TERRAIN ";
/// The script event that carries the current queries.
pub(super) const EVENT: &str = "cinnabar_terrain:sync";
/// ASCII bytes of a reply in one line.
pub(super) const PART_BYTES: usize = 2048;
/// Longest accepted line: a part with every byte escaped, and its header.
const MAX_FRAME_BYTES: usize = PART_BYTES * 2 + 512;
/// Longest reply: every block's metadata, and the syntax around each block and cell.
const MAX_REPLY_BYTES: usize = MAX_METADATA_BYTES + MAX_CELLS * 32 + 512;
/// How often the companion hears which queries are still read.
pub(super) const SYNC: Duration = Duration::from_millis(250);

/// Carries queries to one server's companion and its replies back.
pub(in crate::local_worlds) struct Bridge {
    /// The player's live permission; see [`LocalTerrain`](super::LocalTerrain).
    allowed: Arc<AtomicBool>,
    /// Known only to this launch and its companion.
    nonce: String,
    /// Held only for bookkeeping, never while parsing or writing to the console, so the frame
    /// thread can wait for it.
    queries: Mutex<Queries>,
}

/// A reply as the companion writes it.
#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Message {
    Working,
    Failed,
    Scanned {
        palette: Vec<Block>,
        cells: Vec<u16>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Block {
    name: String,
    /// Sorted, as canonical states are.
    states: BTreeMap<String, State>,
}

/// One state in the typed form of canonical block states.
#[derive(Deserialize, Serialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
enum State {
    Byte(u8),
    Int(i32),
    String(String),
}

impl Bridge {
    pub(super) fn new(session: u64, allowed: Arc<AtomicBool>) -> Result<Self, WorldError> {
        let mut nonce = [0_u8; 24];
        getrandom::fill(&mut nonce)
            .map_err(|error| failed(format!("create the terrain nonce: {error}")))?;
        Ok(Self {
            allowed,
            nonce: nonce.iter().map(|byte| format!("{byte:02x}")).collect(),
            queries: Mutex::new(Queries::new(session)),
        })
    }

    pub(super) fn nonce(&self) -> &str {
        &self.nonce
    }

    /// Keeps `process` told which queries are read until it exits.
    pub(in crate::local_worlds) fn serve(self: Arc<Self>, process: Arc<Process>) -> io::Result<()> {
        thread::Builder::new()
            .name("local-terrain".to_owned())
            .spawn(move || {
                let (sync, exited) = (crossbeam_channel::tick(SYNC), process.exited());
                let mut reading = false;
                loop {
                    crossbeam_channel::select! {
                        recv(sync) -> _ => {}
                        recv(exited) -> _ => break,
                    }
                    let queries = self.wanted(Instant::now());
                    // One empty list frees what the last queries loaded; idle servers hear nothing.
                    if (reading || !queries.is_empty())
                        && process.send(&self.sync_command(&queries)).is_err()
                    {
                        break;
                    }
                    reading = !queries.is_empty();
                }
                lock(&self.queries).close();
            })
            .map(drop)
    }

    /// The queries to answer now; none once access is withdrawn.
    fn wanted(&self, now: Instant) -> Vec<(u64, Query)> {
        let mut queries = lock(&self.queries);
        if !self.allowed.load(Ordering::Acquire) {
            queries.clear();
        }
        queries.wanted(now)
    }

    fn sync_command(&self, queries: &[(u64, Query)]) -> String {
        let queries: Vec<_> = queries
            .iter()
            .map(|(id, query)| {
                json!({
                    "id": id,
                    "dimension": query.dimension,
                    "min": query.min,
                    "size": query.size,
                    "load": query.load,
                })
            })
            .collect();
        let message = json!({ "nonce": self.nonce, "queries": queries });
        format!("scriptevent {EVENT} {message}")
    }

    /// Takes a server output line meant for the bridge; false leaves any other line to its reader.
    pub(in crate::local_worlds) fn observe(&self, line: &str) -> bool {
        let Some((_, body)) = line.split_once(PREFIX) else {
            // The server confirms every sync, which would fill its log.
            return line.contains(EVENT);
        };
        if let Some(frame) = self.frame(body) {
            let reply = lock(&self.queries).assemble(frame);
            if let Some(reply) = reply
                && let Some(report) = parse(&reply.json, &reply.query)
            {
                lock(&self.queries).record(reply.id, report, Instant::now());
            }
        }
        true
    }

    /// A part from this launch's companion that respects the protocol's sizes.
    fn frame(&self, body: &str) -> Option<Frame> {
        let body = body.trim_end();
        if body.len() > MAX_FRAME_BYTES {
            return None;
        }
        serde_json::from_str::<Frame>(body).ok().filter(|frame| {
            frame.nonce == self.nonce
                && frame.part < frame.total
                && frame.total <= MAX_REPLY_BYTES.div_ceil(PART_BYTES)
                && frame.data.len() <= PART_BYTES
        })
    }
}

/// Reads a complete reply; none when it is malformed or does not answer `query`.
fn parse(reply: &str, query: &Query) -> Option<Report> {
    let (palette, cells) = match serde_json::from_str::<Message>(reply).ok()? {
        Message::Working => return Some(Report::Working),
        Message::Failed => return Some(Report::Failed),
        Message::Scanned { palette, cells } => (palette, cells),
    };
    let palette = palette
        .into_iter()
        .map(|block| {
            Some(BlockState {
                name: block.name,
                states: serde_json::to_string(&block.states).ok()?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    answers(query, &palette, &cells).then_some(Report::Scanned { palette, cells })
}

/// Whether a scan covers `query` within the limits mods are promised.
fn answers(query: &Query, palette: &[BlockState], cells: &[u16]) -> bool {
    let metadata: usize = palette
        .iter()
        .map(|block| block.name.len() + block.states.len())
        .sum();
    cells.len() == query.cells()
        && metadata <= MAX_METADATA_BYTES
        && palette.iter().all(|block| {
            (1..=MAX_NAME_BYTES).contains(&block.name.len())
                && block.states.len() <= MAX_STATE_BYTES
        })
        && cells
            .iter()
            .all(|cell| *cell == UNKNOWN || usize::from(*cell) < palette.len())
}

impl Source for Bridge {
    fn read(&self, query: &Query) -> Result<Option<Arc<Region>>, Error> {
        if !self.allowed.load(Ordering::Acquire) {
            return Err(Error::Unavailable);
        }
        lock(&self.queries).read(query, Instant::now())
    }
}
