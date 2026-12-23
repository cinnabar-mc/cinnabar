//! Bounded browser jobs for resource-pack reloads, server glyphs and item registry preparation.
use std::cell::RefCell;
type Job = Box<dyn FnOnce()>;
type Steps = Box<dyn FnMut() -> bool>;
thread_local! {
    static RELOAD: RefCell<Option<Job>> = const { RefCell::new(None) };
    static ITEM_REGISTRY: RefCell<Option<Job>> = const { RefCell::new(None) };
    static GLYPHS: RefCell<Vec<Steps>> = const { RefCell::new(Vec::new()) };
}
/// Queues the one item registry held by ingress until its programs are ready.
pub(crate) fn item_registry(work: impl FnOnce() + 'static) {
    ITEM_REGISTRY.with_borrow_mut(|pending| *pending = Some(Box::new(work)));
}
/// Replaces an unstarted reload after its owner changes session or revision.
pub(crate) fn reload(work: impl FnOnce() + 'static) {
    RELOAD.with_borrow_mut(|pending| *pending = Some(Box::new(work)));
}
/// Queues a resumable glyph decode, whose return value reports completion. Kept pack stacks may
/// each still need theirs, so a newer decode runs first but never replaces an older one.
pub(crate) fn glyphs(steps: impl FnMut() -> bool + 'static) {
    GLYPHS.with_borrow_mut(|pending| pending.push(Box::new(steps)));
}
/// Advances the newest glyph decode by one step; false when none is queued.
fn step_glyphs() -> bool {
    let Some(mut steps) = GLYPHS.with_borrow_mut(Vec::pop) else {
        return false;
    };
    if !steps() {
        GLYPHS.with_borrow_mut(|pending| pending.push(steps));
    }
    true
}
/// Executes at most one admitted preparation or glyph step after the event loop yields.
pub(super) fn run_one() -> bool {
    if let Some(work) = ITEM_REGISTRY.with_borrow_mut(Option::take) {
        work();
        return true;
    }
    // Glyphs hold world entry; a reload does not.
    if step_glyphs() {
        return true;
    }
    if let Some(work) = RELOAD.with_borrow_mut(Option::take) {
        work();
        return true;
    }
    false
}
