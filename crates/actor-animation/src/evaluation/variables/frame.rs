//! Scratch copies retained by their immutable tick endpoint.
use super::*;

/// Authoritative variables pay only for a pointer; frame-only state lives with its scratch copy.
#[derive(Debug, Default)]
pub(crate) struct ScratchState {
    /// Each expression borrows the cache by moving just this pointer out and back.
    pub(crate) cache: Option<Box<crate::evaluation::frame_cache::Expressions>>,
    pub(super) undo: Vec<(Place, Option<MolangValue>)>,
    undo_recorded: Vec<u64>,
}

impl ScratchState {
    /// Starts a fresh journal without releasing its storage.
    fn begin(&mut self) {
        self.undo.clear();
        self.undo_recorded.clear();
    }

    /// Only the original value of each persistent slot needs restoring.
    pub(super) fn first_write(&mut self, slot: usize) -> bool {
        let word = slot / u64::BITS as usize;
        let bit = 1 << (slot % u64::BITS as usize);
        if self.undo_recorded.len() <= word {
            self.undo_recorded.resize(word + 1, 0);
        }
        let first = self.undo_recorded[word] & bit == 0;
        self.undo_recorded[word] |= bit;
        first
    }
}

/// Scratch storage belongs to one actor's sampling cache and its outer frame lock.
#[derive(Debug, Default)]
pub(crate) struct FrameVariables {
    spare: Option<Box<MolangVariables>>,
    revision: Option<u64>,
}

impl FrameVariables {
    /// Even a same-tick replacement can have a different baseline with the same write count.
    pub(crate) fn rebase(&mut self) {
        self.revision = None;
    }

    /// The expression results the next lease starts from.
    pub(crate) fn expressions(&self) -> Option<&crate::evaluation::frame_cache::Expressions> {
        self.spare.as_ref()?.frame.as_ref()?.cache.as_deref()
    }

    /// Mutable access to the expression results the next lease starts from.
    pub(crate) fn expressions_mut(
        &mut self,
    ) -> Option<&mut crate::evaluation::frame_cache::Expressions> {
        self.spare.as_mut()?.frame.as_mut()?.cache.as_deref_mut()
    }

    /// Seeds storage from a tick baseline, then restores only writes between samples.
    pub(crate) fn lease<'a>(&'a mut self, source: &MolangVariables) -> FrameVariableLease<'a> {
        let refresh = self.spare.is_some() && self.revision != Some(source.revision());
        let variables = self
            .spare
            .get_or_insert_with(|| Box::new(source.clone()))
            .as_mut();
        if refresh {
            let frame = variables.frame.take();
            variables.clone_from(source);
            variables.frame = frame;
        }
        self.revision = Some(source.revision());
        variables.clear_temporaries();
        let frame = variables.frame.get_or_insert_with(Default::default);
        frame.cache.get_or_insert_with(Default::default).begin();
        frame.begin();
        let random = (variables.random, variables.random_draws);
        FrameVariableLease { variables, random }
    }
}

/// Returns scratch storage and its original random stream on every exit path.
pub(crate) struct FrameVariableLease<'a> {
    variables: &'a mut MolangVariables,
    random: (u64, u64),
}

impl MolangVariables {
    /// Runs changing setup scripts directly, retaining scratch buffers without read/effect journals.
    pub(crate) fn without_expression_cache<T>(&mut self, run: impl FnOnce(&mut Self) -> T) -> T {
        let cache = self.frame.as_mut().and_then(|frame| frame.cache.take());
        let result = run(self);
        if let Some(frame) = self.frame.as_mut() {
            frame.cache = cache;
        }
        result
    }
}

impl std::ops::Deref for FrameVariableLease<'_> {
    type Target = MolangVariables;
    fn deref(&self) -> &Self::Target {
        self.variables
    }
}
impl std::ops::DerefMut for FrameVariableLease<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.variables
    }
}
impl Drop for FrameVariableLease<'_> {
    fn drop(&mut self) {
        let variables = &mut *self.variables;
        variables.clear_temporaries();
        let mut frame = variables.frame.take().unwrap();
        for (place, value) in frame.undo.drain(..) {
            variables.put(place, value);
        }
        variables.random = self.random.0;
        variables.random_draws = self.random.1;
        variables.capture_writes = false;
        variables.buffers.writes.clear();
        variables.publication_random = None;
        variables.frame = Some(frame);
    }
}

thread_local! {
    static ISOLATION: RefCell<Vec<IsolationBuffers>> = const { RefCell::new(Vec::new()) };
}

#[derive(Default)]
struct IsolationBuffers {
    frame: Box<ScratchState>,
    writes: Vec<u64>,
    live_temps: Vec<(usize, Option<MolangValue>)>,
}

/// Restores a layer's writes without copying its owner's variable or temporary tables.
pub(crate) struct Isolation<'a> {
    variables: &'a mut MolangVariables,
    outer_frame: Option<Box<ScratchState>>,
    outer_writes: Vec<u64>,
    outer_temps: Vec<(usize, Option<MolangValue>)>,
    random: (u64, u64),
    publication: Option<(u64, u64)>,
    capture: bool,
}

impl MolangVariables {
    /// Isolates one layer while reusing storage for its small write journal.
    pub(crate) fn isolate(&mut self) -> Isolation<'_> {
        let mut buffers = ISOLATION.with(|spare| spare.borrow_mut().pop().unwrap_or_default());
        let mut outer_frame = self.frame.take();
        if let Some(outer) = &mut outer_frame {
            buffers.frame.cache = outer.cache.take();
        }
        buffers.frame.begin();
        self.frame = Some(buffers.frame);
        let outer_writes = std::mem::replace(&mut self.buffers.writes, buffers.writes);
        buffers.live_temps.extend(
            self.buffers
                .live_temps
                .iter()
                .map(|&slot| (slot, self.read(Place::Temporary(slot)))),
        );
        Isolation {
            outer_temps: buffers.live_temps,
            random: (self.random, self.random_draws),
            publication: self.publication_random,
            capture: self.capture_writes,
            variables: self,
            outer_frame,
            outer_writes,
        }
    }
}
impl std::ops::Deref for Isolation<'_> {
    type Target = MolangVariables;
    fn deref(&self) -> &Self::Target {
        self.variables
    }
}
impl std::ops::DerefMut for Isolation<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.variables
    }
}
impl Drop for Isolation<'_> {
    fn drop(&mut self) {
        let variables = &mut *self.variables;
        let mut frame = variables.frame.take().unwrap();
        for (place, value) in frame.undo.drain(..) {
            variables.put(place, value);
        }
        variables.clear_temporaries();
        for (slot, value) in self.outer_temps.drain(..) {
            variables.put(Place::Temporary(slot), value);
            variables.buffers.live_temps.push(slot);
        }
        variables.random = self.random.0;
        variables.random_draws = self.random.1;
        variables.publication_random = self.publication;
        variables.capture_writes = self.capture;
        let mut writes = std::mem::replace(
            &mut variables.buffers.writes,
            std::mem::take(&mut self.outer_writes),
        );
        writes.clear();
        if let Some(outer) = &mut self.outer_frame {
            outer.cache = frame.cache.take();
        } else {
            frame.cache = None;
        }
        variables.frame = self.outer_frame.take();
        let live_temps = std::mem::take(&mut self.outer_temps);
        let _ = ISOLATION.try_with(|spare| {
            spare.borrow_mut().push(IsolationBuffers {
                frame,
                writes,
                live_temps,
            })
        });
    }
}
