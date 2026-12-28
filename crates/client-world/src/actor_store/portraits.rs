//! Tab-list heads of listed players, drawn one at a time on a worker.
use super::PlayerSkin;
use hashbrown::HashMap;
use render_model::actor::skin_portrait::PendingPortrait;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
};

/// Where background skin work goes; tests hold it to observe work that has not run.
pub(super) type Spawn = fn(Box<dyn FnOnce() + Send>);

/// Hands `work` to the shared background workers.
pub(super) fn spawn(work: Box<dyn FnOnce() + Send>) {
    actor_animation::spawn_background(work);
}

#[derive(Debug)]
struct Head {
    portrait: PendingPortrait,
    ticket: u64, // its place in the queue, spent once drawing starts
}

/// The heads of a roster, and the skins still to draw them from.
#[derive(Debug)]
pub(super) struct Portraits {
    heads: HashMap<[u8; 16], Head>,
    queue: Arc<Mutex<Queue>>,
    next_ticket: u64,
    pub(super) spawn: Spawn,
}

/// Skins waiting to be drawn, oldest first and only ever each player's current one. One worker
/// takes them in turn, holding a weak handle, so replacing a skin, removing its player or
/// dropping the roster frees whatever has not started.
#[derive(Debug, Default)]
struct Queue {
    waiting: BTreeMap<u64, (PlayerSkin, PendingPortrait)>,
    drawing: bool,
}

impl Default for Portraits {
    fn default() -> Self {
        Self {
            heads: HashMap::new(),
            queue: Arc::default(),
            next_ticket: 0,
            spawn,
        }
    }
}

impl Portraits {
    pub(super) fn get(&self, uuid: &[u8; 16]) -> Option<&PendingPortrait> {
        self.heads.get(uuid).map(|head| &head.portrait)
    }

    /// Draws `skin` for this player instead of whatever they waited for, keeping their place.
    pub(super) fn draw(&mut self, uuid: [u8; 16], skin: &PlayerSkin) {
        if matches!(skin, PlayerSkin::Unavailable(_)) {
            self.remove(&uuid);
            return;
        }
        let mut queue = lock(&self.queue);
        let ticket = (self.heads.get(&uuid))
            .map(|head| head.ticket)
            .filter(|ticket| queue.waiting.contains_key(ticket))
            .unwrap_or_else(|| {
                self.next_ticket += 1;
                self.next_ticket
            });
        let portrait = PendingPortrait::default();
        (queue.waiting).insert(ticket, (skin.clone(), portrait.clone()));
        let idle = !std::mem::replace(&mut queue.drawing, true);
        drop(queue);
        self.heads.insert(uuid, Head { portrait, ticket });
        if idle {
            draw_next(Arc::downgrade(&self.queue), self.spawn);
        }
    }

    pub(super) fn remove(&mut self, uuid: &[u8; 16]) {
        if let Some(head) = self.heads.remove(uuid) {
            lock(&self.queue).waiting.remove(&head.ticket);
        }
    }

    pub(super) fn clear(&mut self) {
        self.heads.clear();
        lock(&self.queue).waiting.clear();
    }
}

fn lock(queue: &Mutex<Queue>) -> MutexGuard<'_, Queue> {
    queue.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Queues one job that draws the oldest waiting head and then queues the next.
fn draw_next(queue: Weak<Mutex<Queue>>, spawn: Spawn) {
    spawn(Box::new(move || {
        // The upgraded handle goes before drawing, so a dropped roster frees its waiting skins.
        let next = queue.upgrade().and_then(|queue| {
            let mut queue = lock(&queue);
            let next = queue.waiting.pop_first();
            queue.drawing = next.is_some();
            next
        });
        let Some((_, (skin, portrait))) = next else {
            return;
        };
        let _span = tracing::info_span!("actor.portrait").entered();
        if let Some(skin) = skin.unpacked() {
            portrait.finish(&skin);
        }
        drop(skin);
        draw_next(queue, spawn);
    }));
}

/// Holds spawned work on the test's own thread, as a browser queues it, until the test runs it.
#[cfg(test)]
pub(super) mod held {
    use std::{cell::RefCell, collections::VecDeque};

    thread_local! {
        static JOBS: RefCell<VecDeque<Box<dyn FnOnce() + Send>>> =
            const { RefCell::new(VecDeque::new()) };
    }

    pub(in super::super) fn spawn(work: Box<dyn FnOnce() + Send>) {
        JOBS.with_borrow_mut(|jobs| jobs.push_back(work));
    }

    pub(in super::super) fn len() -> usize {
        JOBS.with_borrow(VecDeque::len)
    }

    /// Runs the oldest held job, which may hold another.
    pub(in super::super) fn run_next() -> bool {
        JOBS.with_borrow_mut(VecDeque::pop_front)
            .map(|work| work())
            .is_some()
    }

    pub(in super::super) fn run_all() {
        while run_next() {}
    }
}

/// A plain square skin of one shade, packed as a server lists it.
#[cfg(test)]
pub(super) fn packed_skin(side: u32, shade: u8) -> PlayerSkin {
    PlayerSkin::Standard(render_api::StandardSkin {
        width: side,
        height: side,
        rgba8: [shade, 90, 160, 255].repeat((side * side) as usize).into(),
        cape: None,
        geometry: None,
    })
    .packed()
}

#[cfg(test)]
mod tests;
