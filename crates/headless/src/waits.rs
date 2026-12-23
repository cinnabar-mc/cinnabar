//! Conditions `wait_for` checks after every client tick, bounded by a tick count.

use crate::{client::Client, session::Session, state, terrain::Terrain};
use developer_control::{protocol::Condition, server::Reply};
use serde_json::{Value, json};
use simulation_clock::TICK_DURATION;

/// Waits without a limit give up after two minutes of ticks, as the graphical client's do.
const DEFAULT_TICKS: u64 = 120 * simulation_clock::TICKS_PER_SECOND as u64;
/// Largest `chunks_loaded` radius, in columns.
const MAX_CHUNK_RADIUS: u32 = 64;

/// What a condition compares against: the tick, session and place its wait began.
struct Start {
    tick: u64,
    generation: u64,
    feet: Option<[f64; 3]>,
}

struct Wait {
    condition: Condition,
    start: Start,
    limit: u64,
    reply: Reply,
}

#[derive(Default)]
pub struct Waits(Vec<Wait>);

/// The limit in ticks; a wall-clock timeout counts as the ticks it spans.
fn limit(timeout_ms: Option<u64>, max_ticks: Option<u32>) -> u64 {
    let tick_ms = TICK_DURATION.as_millis() as u64;
    max_ticks
        .map(u64::from)
        .or_else(|| timeout_ms.map(|timeout| timeout.div_ceil(tick_ms)))
        .unwrap_or(DEFAULT_TICKS)
}

impl Waits {
    /// Starts a wait, answering at once when this client can never meet it.
    pub fn push(
        &mut self,
        client: &Client,
        condition: Condition,
        timeout_ms: Option<u64>,
        max_ticks: Option<u32>,
        reply: Reply,
    ) {
        let refused = match condition {
            Condition::CameraFinished => Some("the renderer-free client has no camera".to_owned()),
            Condition::ChunksLoaded { radius } if radius > MAX_CHUNK_RADIUS => {
                Some(format!("radius must be at most {MAX_CHUNK_RADIUS}"))
            }
            _ => None,
        };
        if let Some(error) = refused {
            reply.send(Err(error));
            return;
        }
        self.0.push(Wait {
            condition,
            start: Start {
                tick: client.ticks(),
                generation: client.generation(),
                feet: client.session().and_then(feet),
            },
            limit: limit(timeout_ms, max_ticks),
            reply,
        });
    }

    /// Answers every wait whose condition holds, whose limit passed or whose session ended.
    pub fn poll(&mut self, client: &Client) {
        for mut wait in std::mem::take(&mut self.0) {
            let Some(session) = client.session() else {
                wait.reply
                    .send(Err(client.failure().unwrap_or("no active session").into()));
                continue;
            };
            let elapsed = client.ticks() - wait.start.tick;
            // Another server numbers chat from one and places the player anew.
            if wait.start.generation != client.generation() {
                wait.start.generation = client.generation();
                wait.start.feet = None;
                if let Condition::Chat { after, .. } = &mut wait.condition {
                    *after = 0;
                }
            }
            // A wait begun while loading measures from the first place the player stands.
            wait.start.feet = wait.start.feet.or_else(|| feet(session));
            match evaluate(session, &wait.condition, &wait.start, elapsed) {
                Ok(detail) => wait
                    .reply
                    .send(Ok(json!({"met": true, "ticks": elapsed, "detail": detail}))),
                Err(detail) if elapsed >= wait.limit => wait.reply.send(Err(format!(
                    "gave up on {:?} after {elapsed} ticks: {detail}",
                    wait.condition
                ))),
                Err(_) => self.0.push(wait),
            }
        }
    }
}

fn feet(session: &Session) -> Option<[f64; 3]> {
    session.playing().and_then(Terrain::feet)
}

/// `Ok` with what satisfied the condition, else `Err` with how far off it is.
fn evaluate(
    session: &Session,
    condition: &Condition,
    start: &Start,
    elapsed: u64,
) -> Result<Value, String> {
    match condition {
        Condition::Ticks { count } => {
            return met(elapsed >= u64::from(*count), json!({"ticks": elapsed}));
        }
        Condition::Chat { matches, after } => {
            return session
                .messages
                .find_chat(matches, *after)
                .map(|text| json!({"message": text}))
                .ok_or_else(|| "no such message".to_owned());
        }
        Condition::Form { matches } => {
            return session
                .messages
                .find_form(matches)
                .ok_or_else(|| "no such form".to_owned());
        }
        _ => {}
    }
    let t = session.playing().ok_or("no world yet")?;
    let ledger = t.items.player.inventory.ledger();
    match condition {
        Condition::InWorld => Ok(json!({"position": t.feet()})),
        Condition::ChunksLoaded { radius } => {
            let radius = u16::try_from(*radius).unwrap_or(u16::MAX);
            let (loaded, total) = t.loaded_columns_around(radius);
            met(loaded == total, json!({"loaded": loaded, "total": total}))
        }
        Condition::Screen { name } => {
            let top = if t.items.is_open() {
                "Inventory"
            } else {
                "Gameplay"
            };
            met(top.contains(name.as_str()), json!({"top": top}))
        }
        Condition::Entity { matches, radius } => state::actors(t)
            .into_iter()
            .find(|(distance, actor)| {
                let named = ["type", "name"].iter().any(|field| {
                    actor[*field]
                        .as_str()
                        .is_some_and(|value| value.contains(matches.as_str()))
                });
                named && radius.is_none_or(|radius| *distance <= radius)
            })
            .map(|(_, actor)| actor)
            .ok_or_else(|| format!("no actor matching {matches:?}")),
        Condition::InventoryReady => met(session.inventory_ready(), t.items.snapshot()),
        Condition::InventorySettled => met(ledger.pending_request_count() == 0, t.items.snapshot()),
        Condition::Grounded { value } => {
            let grounded = t.motion.physics.state().map(|state| state.on_ground);
            met(grounded == Some(*value), json!({"grounded": grounded}))
        }
        Condition::Moved { distance } => {
            let moved = start.feet.zip(t.feet()).map_or(0., |(from, to)| {
                let square: f64 = from.iter().zip(to).map(|(a, b)| (b - a).powi(2)).sum();
                square.sqrt()
            });
            met(moved >= *distance, json!({"moved": moved}))
        }
        Condition::Dimension { id } => {
            let dimension = t.authority.current_dimension();
            let transferring = t.lifecycle.transferring();
            met(
                dimension == *id && !transferring,
                json!({"dimension": dimension, "dimension_transfer": transferring}),
            )
        }
        Condition::Health { min, max } => {
            let current = t.items.health.map(|[current, _]| current);
            let inside = current.is_some_and(|current| {
                min.is_none_or(|min| current >= min) && max.is_none_or(|max| current <= max)
            });
            met(inside, json!({"health": current}))
        }
        Condition::Item { matches, count } => {
            let held = t.items.count(matches);
            met(held >= *count, json!({"count": held}))
        }
        Condition::Ticks { .. }
        | Condition::Chat { .. }
        | Condition::Form { .. }
        | Condition::CameraFinished => Err("answered without a world".to_owned()),
    }
}

/// `detail` as the reason either way.
fn met(holds: bool, detail: Value) -> Result<Value, String> {
    if holds {
        Ok(detail)
    } else {
        Err(detail.to_string())
    }
}

#[cfg(test)]
mod tests;
