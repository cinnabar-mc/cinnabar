//! The WebView2 sign-in window. It runs on its own single-threaded apartment with a private
//! browser session, whose files are deleted once the window closes.

use std::{
    cell::{Cell, OnceCell},
    path::Path,
    sync::{Arc, Mutex, PoisonError, mpsc},
    thread,
    time::Duration,
};

use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT, COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS,
        COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC, CreateCoreWebView2EnvironmentWithOptions,
        GetAvailableCoreWebView2BrowserVersionString, ICoreWebView2Controller,
        ICoreWebView2Environment10,
    },
    MoveFocusRequestedEventHandler, NavigationStartingEventHandler, SourceChangedEventHandler,
};
use windows::{
    Win32::{
        Foundation::{E_POINTER, HWND, LPARAM, LRESULT, RECT, WPARAM},
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
            LibraryLoader::GetModuleHandleW,
        },
        UI::{
            Controls::DRAWITEMSTRUCT,
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::{GetKeyState, SetFocus, VK_SHIFT, VK_TAB},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DispatchMessageW, GWLP_USERDATA,
                GetForegroundWindow, GetMessageW, GetWindowLongPtrW, IDC_ARROW, LoadCursorW,
                MINMAXINFO, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SW_SHOW,
                SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos,
                ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_COMMAND, WM_DESTROY,
                WM_DPICHANGED, WM_DRAWITEM, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_PAINT,
                WM_SETFOCUS, WM_SIZE, WNDCLASSW, WS_CLIPCHILDREN, WS_OVERLAPPEDWINDOW,
            },
        },
    },
    core::{HSTRING, Interface, PCWSTR, PWSTR, Result, w},
};

use super::{Answer, Page};
use frame::{Frame, USE_CODE, dpi, scale};

mod frame;

const CLASS: PCWSTR = w!("CinnabarSignIn");
/// The window's opening and smallest sizes, in logical pixels.
const SIZE: (i32, i32) = (500, 680);
const MIN_SIZE: (i32, i32) = (400, 480);
/// How often, and how many times, the closed browser's files are tried for deletion.
const CLEANUP_POLL: Duration = Duration::from_millis(100);
const CLEANUP_ATTEMPTS: usize = 50;

/// Whether the window may still open, and its handle while it is open.
#[derive(Debug, Default)]
struct Open {
    closed: bool,
    window: Option<isize>,
}

/// Closes the window, or keeps it from opening, when dropped.
#[derive(Debug)]
pub(super) struct Handle(Arc<Mutex<Open>>);

impl Drop for Handle {
    fn drop(&mut self) {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        open.closed = true;
        if let Some(window) = open.window {
            post_close(HWND(window as _));
        }
    }
}

/// What the window procedure reaches through the window's user data.
struct State {
    open: Arc<Mutex<Open>>,
    frame: Frame,
    controller: OnceCell<ICoreWebView2Controller>,
    answer: Cell<Option<Answer>>,
}

pub(super) fn available() -> bool {
    let mut version = PWSTR::null();
    // SAFETY: `version` is a valid out-pointer; the string it receives is ours to free.
    unsafe {
        let found = GetAvailableCoreWebView2BrowserVersionString(PCWSTR::null(), &raw mut version);
        CoTaskMemFree(Some(version.as_ptr().cast()));
        found.is_ok() && !version.is_null()
    }
}

/// Opens the window on its own thread; `done` gets `None` when it was closed without an answer.
pub(super) fn open(page: Page, done: impl FnOnce(Option<Answer>) + Send + 'static) -> Handle {
    let open = Arc::new(Mutex::new(Open::default()));
    let handle = Handle(Arc::clone(&open));
    thread::spawn(move || {
        let data = tempfile::Builder::new()
            .prefix("cinnabar-sign-in-")
            .tempdir();
        let answer = match &data {
            Ok(data) => run(&page, data.path(), open).unwrap_or_else(|error| {
                tracing::warn!(code = error.code().0, "sign-in window failed; using a code");
                Some(Answer::UseCode)
            }),
            Err(_) => Some(Answer::UseCode),
        };
        done(answer);
        if let Ok(data) = data {
            delete(&data.keep());
        }
    });
    handle
}

/// Deletes the session's files, which the browser process releases shortly after the window closes.
fn delete(data: &Path) {
    for _ in 0..CLEANUP_ATTEMPTS {
        if !data.exists() || std::fs::remove_dir_all(data).is_ok() {
            return;
        }
        thread::sleep(CLEANUP_POLL);
    }
    tracing::warn!("sign-in window files were not deleted");
}

fn run(page: &Page, data: &Path, open: Arc<Mutex<Open>>) -> Result<Option<Answer>> {
    // SAFETY: this thread is new, so it has no apartment yet; the guard leaves it after every COM
    // object below is gone.
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()? };
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: balances the successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
    let _apartment = Apartment;
    // Outlives the window, whose user data points at it.
    let state = State {
        open,
        frame: Frame::new()?,
        controller: OnceCell::new(),
        answer: Cell::new(None),
    };
    let window = create(&state)?;
    let result = show(window, page, data, &state);
    if result.is_err() {
        post_close(window);
    }
    // Also after a failure: the window must be destroyed before `state` is.
    pump(&state);
    if let Some(controller) = state.controller.get() {
        // SAFETY: the controller belongs to this thread.
        let _ = unsafe { controller.Close() };
    }
    let answer = state.answer.take();
    let closed = state
        .open
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .closed;
    // Closing the window while the browser starts fails the start, but is not a broken window.
    match result {
        Err(error) if answer.is_none() && !closed && !cancelled(&error) => Err(error),
        _ => Ok(answer),
    }
}

/// Whether the message loop ended while the browser was starting.
fn cancelled(error: &windows::core::Error) -> bool {
    error.code() == windows::Win32::Foundation::E_ABORT
}

fn create(state: &State) -> Result<HWND> {
    // SAFETY: plain window creation with static strings; `state` outlives the window because
    // `run` pumps until it is destroyed.
    unsafe {
        let instance = GetModuleHandleW(None)?.into();
        // A second registration fails harmlessly: the class never changes.
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        });
        // Opens over the game, on whichever monitor it is.
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(
            MonitorFromWindow(GetForegroundWindow(), MONITOR_DEFAULTTOPRIMARY),
            &raw mut monitor,
        );
        let work = monitor.rcWork;
        let system_dpi = GetDpiForSystem().cast_signed();
        let width = scale(SIZE.0, system_dpi).min(work.right - work.left);
        let height = scale(SIZE.1, system_dpi).min(work.bottom - work.top);
        let title = format!("{} - Microsoft sign-in", launcher::PRODUCT_NAME);
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            &HSTRING::from(title),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            work.left + (work.right - work.left - width) / 2,
            work.top + (work.bottom - work.top - height) / 2,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )?;
        SetWindowLongPtrW(window, GWLP_USERDATA, std::ptr::from_ref(state) as isize);
        if let Err(error) = state.frame.attach(window) {
            post_close(window);
            pump(state);
            return Err(error);
        }
        let mut open = state.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.window = Some(window.0 as isize);
        if open.closed {
            post_close(window);
        }
        Ok(window)
    }
}

/// Starts the browser in the window and opens the page, pumping messages while it starts.
fn show(window: HWND, page: &Page, data: &Path, state: &State) -> Result<()> {
    // SAFETY: every COM call is made on the apartment's own thread with live interfaces.
    unsafe {
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        let data = HSTRING::from(data);
        let environment = wait(state, |sender| {
            CreateCoreWebView2EnvironmentWithOptions(
                PCWSTR::null(),
                &data,
                None,
                &CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
                    move |result, environment| {
                        let _ =
                            sender.send(result.and_then(|()| environment.ok_or(E_POINTER.into())));
                        Ok(())
                    },
                )),
            )
        })?
        .cast::<ICoreWebView2Environment10>()?;
        let options = environment.CreateCoreWebView2ControllerOptions()?;
        options.SetIsInPrivateModeEnabled(true)?;
        let controller = wait(state, |sender| {
            environment.CreateCoreWebView2ControllerWithOptions(
                window,
                &options,
                &CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                    move |result, controller| {
                        let _ =
                            sender.send(result.and_then(|()| controller.ok_or(E_POINTER.into())));
                        Ok(())
                    },
                )),
            )
        })?;
        let controller = state.controller.get_or_init(|| controller);
        let view = controller.CoreWebView2()?;
        view.Settings()?.SetAreDevToolsEnabled(false)?;
        let redirect = page.redirect_uri.clone();
        let window_id = window.0 as isize;
        view.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, event| {
                let Some(event) = event else { return Ok(()) };
                let mut uri = PWSTR::null();
                event.Uri(&raw mut uri)?;
                let target = webview2_com::take_pwstr(uri);
                if target.starts_with(&redirect) {
                    event.SetCancel(true)?;
                    answer(HWND(window_id as _), Answer::Redirect(target));
                }
                Ok(())
            })),
            &mut 0,
        )?;
        view.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |view, _| {
                let Some(view) = view else { return Ok(()) };
                let mut uri = PWSTR::null();
                view.Source(&raw mut uri)?;
                let window = HWND(window_id as _);
                if let Ok(url) = url::Url::parse(&webview2_com::take_pwstr(uri))
                    && let Some(state) = self::state(window)
                {
                    state
                        .frame
                        .show_site(window, url.host_str().unwrap_or_default());
                }
                Ok(())
            })),
            &mut 0,
        )?;
        // Tab leaves the page for the footer button, and `dispatch_one` brings it back.
        let button = state.frame.button().0 as isize;
        controller.add_MoveFocusRequested(
            &MoveFocusRequestedEventHandler::create(Box::new(move |_, event| {
                let _ = SetFocus(Some(HWND(button as _)));
                event.map_or(Ok(()), |event| event.SetHandled(true))
            })),
            &mut 0,
        )?;
        resize(window, controller);
        let _ = controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC);
        view.Navigate(&HSTRING::from(page.authorize_url.as_str()))
    }
}

/// Runs an asynchronous WebView2 call, dispatching messages until its handler sent the result.
/// Fails with `E_ABORT` when the window is closed first.
fn wait<T>(state: &State, start: impl FnOnce(mpsc::Sender<Result<T>>) -> Result<()>) -> Result<T> {
    let (sender, receiver) = mpsc::channel();
    start(sender)?;
    loop {
        if let Ok(result) = receiver.try_recv() {
            return result;
        }
        if !dispatch_one(state) {
            // SAFETY: re-posts the quit this loop consumed, for `pump`.
            unsafe { PostQuitMessage(0) };
            return Err(windows::Win32::Foundation::E_ABORT.into());
        }
    }
}

/// Dispatches messages until the window is destroyed.
fn pump(state: &State) {
    while dispatch_one(state) {}
}

/// Waits for and dispatches one message; `false` on quit.
fn dispatch_one(state: &State) -> bool {
    let mut message = MSG::default();
    // SAFETY: `message` is a valid out-pointer for this thread's queue.
    unsafe {
        if GetMessageW(&raw mut message, None, 0, 0).0 <= 0 {
            return false;
        }
        if message.message == WM_KEYDOWN
            && message.wParam.0 == usize::from(VK_TAB.0)
            && message.hwnd == state.frame.button()
            && let Some(controller) = state.controller.get()
        {
            let reason = if GetKeyState(i32::from(VK_SHIFT.0)) < 0 {
                COREWEBVIEW2_MOVE_FOCUS_REASON_PREVIOUS
            } else {
                COREWEBVIEW2_MOVE_FOCUS_REASON_NEXT
            };
            let _ = controller.MoveFocus(reason);
            return true;
        }
        let _ = TranslateMessage(&raw const message);
        DispatchMessageW(&raw const message);
    }
    true
}

fn post_close(window: HWND) {
    // SAFETY: posting to a window is allowed from any thread, and a stale handle only fails.
    let _ = unsafe { PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0)) };
}

/// Keeps the window's answer and closes it.
fn answer(window: HWND, answer: Answer) {
    if let Some(state) = state(window) {
        state.answer.set(Some(answer));
        post_close(window);
    }
}

fn state<'a>(window: HWND) -> Option<&'a State> {
    // SAFETY: the user data is null or the `State` that `run` keeps until the window is destroyed,
    // and only the window's own thread asks.
    unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const State).as_ref() }
}

fn resize(window: HWND, controller: &ICoreWebView2Controller) {
    // SAFETY: the controller belongs to this thread.
    let _ = unsafe { controller.SetBounds(Frame::browser_bounds(window)) };
}

extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if let Some(state) = state(window) {
        match message {
            WM_SIZE => {
                state.frame.layout(window);
                if let Some(controller) = state.controller.get() {
                    resize(window, controller);
                }
            }
            WM_SETFOCUS => {
                if let Some(controller) = state.controller.get() {
                    // SAFETY: the controller belongs to this thread.
                    let _ = unsafe {
                        controller.MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
                    };
                }
            }
            WM_PAINT => {
                state.frame.paint(window);
                return LRESULT(0);
            }
            // `paint` covers the whole surface.
            WM_ERASEBKGND => return LRESULT(1),
            WM_DRAWITEM => {
                // SAFETY: WM_DRAWITEM carries a valid item for the duration of the message.
                state
                    .frame
                    .draw_button(unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) });
                return LRESULT(1);
            }
            WM_GETMINMAXINFO => {
                let dpi = dpi(window);
                // SAFETY: WM_GETMINMAXINFO carries a valid, writable structure.
                let limits = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                limits.ptMinTrackSize.x = scale(MIN_SIZE.0, dpi);
                limits.ptMinTrackSize.y = scale(MIN_SIZE.1, dpi);
                return LRESULT(0);
            }
            WM_DPICHANGED => {
                // SAFETY: WM_DPICHANGED carries the suggested window rectangle.
                let area = unsafe { *(lparam.0 as *const RECT) };
                // SAFETY: moves this thread's own window.
                let _ = unsafe {
                    SetWindowPos(
                        window,
                        None,
                        area.left,
                        area.top,
                        area.right - area.left,
                        area.bottom - area.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
                state.frame.rescale(window);
                return LRESULT(0);
            }
            WM_COMMAND if wparam.0 & 0xffff == USE_CODE => answer(window, Answer::UseCode),
            WM_DESTROY => {
                state
                    .open
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .window = None;
                // SAFETY: ends this thread's own message loop.
                unsafe { PostQuitMessage(0) };
            }
            _ => {}
        }
    }
    // SAFETY: forwards the message this procedure was given.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
