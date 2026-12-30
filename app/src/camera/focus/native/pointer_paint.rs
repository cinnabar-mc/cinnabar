//! Runs a pending `WM_PAINT` ahead of queued input once pointer moves have used their budget.
use super::super::pointer_paint::PaintTurn;
use std::{cell::Cell, mem::zeroed, time::Instant};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, PM_REMOVE, PeekMessageW, WM_MOUSEMOVE, WM_NCMOUSEMOVE, WM_PAINT,
    },
};

thread_local! {
    /// Lives outside the window because a frame run from the callback can destroy that window.
    static PAINT_TURN: Cell<PaintTurn> = const { Cell::new(PaintTurn::new()) };
}

/// Runs after the window handled the move, so any paint sees the newest position.
///
/// # Safety
/// Call on the thread that owns `window`.
pub(super) unsafe fn after_message(window: HWND, message: u32) {
    match message {
        WM_PAINT => with_turn(|turn| turn.frame_finished(Instant::now())),
        WM_MOUSEMOVE | WM_NCMOUSEMOVE
            if with_turn(|turn| turn.frame_due_after_move(Instant::now())) =>
        unsafe {
            // SAFETY: Windows calls this callback on the thread that owns `window`.
            dispatch_pending_paint(window);
        },
        _ => {}
    }
}

/// Applies one change to this thread's paint turn.
fn with_turn<R>(change: impl FnOnce(&mut PaintTurn) -> R) -> R {
    PAINT_TURN.with(|cell| {
        let mut turn = cell.get();
        let result = change(&mut turn);
        cell.set(turn);
        result
    })
}

/// Dispatches this window's pending paint, if it has one, leaving queued input in order behind it.
///
/// The event loop ends its drain after a redraw and returns to its wait, so the frame also gets the
/// loop's normal end-of-batch work.
///
/// # Safety
/// Call on the thread that owns `window`.
unsafe fn dispatch_pending_paint(window: HWND) {
    // SAFETY: `MSG` is plain data, for which all zeros is a valid value.
    let mut paint: MSG = unsafe { zeroed() };
    // SAFETY: `paint` is writable, and the caller owns `window` on this thread.
    if unsafe { PeekMessageW(&mut paint, window, WM_PAINT, WM_PAINT, PM_REMOVE) } != 0 {
        // SAFETY: `PeekMessageW` filled `paint`.
        unsafe {
            DispatchMessageW(&paint);
        }
    }
}
