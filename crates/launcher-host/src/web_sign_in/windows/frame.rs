//! The sign-in window's own surface around the browser: a footer naming the
//! site shown and offering the device code.

use std::cell::{Cell, RefCell};

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
                DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
            },
            Gdi::{
                BeginPaint, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DRAW_TEXT_FORMAT,
                DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
                DeleteObject, DrawFocusRect, DrawTextW, EndPaint, FW_NORMAL, FillRect, HDC, HFONT,
                InvalidateRect, PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
            },
        },
        UI::{
            Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED},
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                BS_OWNERDRAW, CreateIconFromResourceEx, CreateWindowExW, DestroyIcon,
                GetClientRect, HICON, HMENU, ICON_BIG, ICON_SMALL, LR_DEFAULTCOLOR, MoveWindow,
                SendMessageW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_SETICON, WS_CHILD, WS_TABSTOP,
                WS_VISIBLE,
            },
        },
    },
    core::{HSTRING, Result, w},
};

/// The control identifier `WM_COMMAND` reports for the device-code button.
pub(super) const USE_CODE: usize = 1;

const BACKGROUND: COLORREF = rgb(0x1c, 0x18, 0x18);
const BUTTON: COLORREF = rgb(0x35, 0x2d, 0x2d);
const BUTTON_PRESSED: COLORREF = rgb(0x48, 0x3c, 0x3c);
/// The icon's own red, from `packaging/icons/cinnabar.svg`.
const ACCENT: COLORREF = rgb(0xb8, 0x28, 0x1e);
const TEXT: COLORREF = rgb(0xff, 0xff, 0xff);
const MUTED_TEXT: COLORREF = rgb(0xc4, 0xb8, 0xb6);

// Logical pixels at 96 DPI.
const FOOTER: i32 = 52;
const MARGIN: i32 = 16;
const BUTTON_WIDTH: i32 = 168;
const BUTTON_HEIGHT: i32 = 32;

/// The version `CreateIconFromResourceEx` requires for icon data.
const ICON_VERSION: u32 = 0x0003_0000;

const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(red as u32 | (green as u32) << 8 | (blue as u32) << 16)
}

/// The window's icon, font and controls. Owned by the window's thread.
pub(super) struct Frame {
    icon: HICON,
    font: Cell<HFONT>,
    button: Cell<HWND>,
    /// The site the browser shows, or none while it starts.
    site: RefCell<Option<HSTRING>>,
}

fn new_font(dpi: i32) -> HFONT {
    // SAFETY: a plain GDI call; a missing face falls back to a system one.
    unsafe {
        CreateFontW(
            -scale(13, dpi),
            0,
            0,
            0,
            FW_NORMAL.0.cast_signed(),
            0,
            0,
            0,
            DEFAULT_CHARSET,
            Default::default(),
            Default::default(),
            Default::default(),
            0,
            w!("Segoe UI"),
        )
    }
}

fn delete_font(font: HFONT) {
    // SAFETY: the font came from `new_font`, or is null, and is selected into no device context.
    let _ = unsafe { DeleteObject(font.into()) };
}

impl Drop for Frame {
    fn drop(&mut self) {
        delete_font(self.font.take());
        // SAFETY: the icon came from `new`, and its window is gone.
        let _ = unsafe { DestroyIcon(self.icon) };
    }
}

impl Frame {
    pub(super) fn new() -> Result<Self> {
        // SAFETY: the bundled PNG outlives the call, which copies it; Windows reads PNG icons.
        let icon = unsafe {
            CreateIconFromResourceEx(
                launcher::branding::ICON,
                true,
                ICON_VERSION,
                0,
                0,
                LR_DEFAULTCOLOR,
            )?
        };
        Ok(Self {
            icon,
            font: Cell::default(),
            button: Cell::default(),
            site: RefCell::default(),
        })
    }

    /// Gives a new window its icon, colours and button.
    pub(super) fn attach(&self, window: HWND) -> Result<()> {
        // SAFETY: `window` is live and belongs to this thread; the icon outlives it.
        unsafe {
            for size in [ICON_SMALL, ICON_BIG] {
                SendMessageW(
                    window,
                    WM_SETICON,
                    Some(WPARAM(size as usize)),
                    Some(LPARAM(self.icon.0 as isize)),
                );
            }
            self.button.set(CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                w!("Use a code instead"),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32),
                0,
                0,
                0,
                0,
                Some(window),
                Some(HMENU(USE_CODE as _)),
                None,
                None,
            )?);
        }
        // Older systems lack these attributes and keep their own title bar.
        set_attribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        set_attribute(window, DWMWA_CAPTION_COLOR, BACKGROUND.0);
        set_attribute(window, DWMWA_BORDER_COLOR, ACCENT.0);
        self.rescale(window);
        Ok(())
    }

    /// Rebuilds the font and layout for the window's current DPI.
    pub(super) fn rescale(&self, window: HWND) {
        delete_font(self.font.replace(new_font(dpi(window))));
        self.layout(window);
    }

    /// Places the button and repaints; the browser fills [`Frame::browser_bounds`].
    pub(super) fn layout(&self, window: HWND) {
        let (client, dpi) = (client(window), dpi(window));
        let (width, height) = (scale(BUTTON_WIDTH, dpi), scale(BUTTON_HEIGHT, dpi));
        // SAFETY: both windows are live and belong to this thread.
        unsafe {
            let _ = MoveWindow(
                self.button.get(),
                client.right - scale(MARGIN, dpi) - width,
                client.bottom - (scale(FOOTER, dpi) + height) / 2,
                width,
                height,
                true,
            );
            let _ = InvalidateRect(Some(window), None, false);
        }
    }

    pub(super) fn browser_bounds(window: HWND) -> RECT {
        let (client, dpi) = (client(window), dpi(window));
        RECT {
            bottom: (client.bottom - scale(FOOTER, dpi)).max(client.top),
            ..client
        }
    }

    pub(super) fn button(&self) -> HWND {
        self.button.get()
    }

    /// Names the site the browser shows, so the player can check whose page takes the password.
    pub(super) fn show_site(&self, window: HWND, site: &str) {
        self.site.replace(Some(site.into()));
        // SAFETY: `window` is live and belongs to this thread.
        let _ = unsafe { InvalidateRect(Some(window), None, false) };
    }

    pub(super) fn paint(&self, window: HWND) {
        let (client, dpi) = (client(window), dpi(window));
        let font = self.font.get();
        let margin = scale(MARGIN, dpi);
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: answers WM_PAINT for this thread's window; EndPaint releases the context.
        unsafe {
            let context = BeginPaint(window, &raw mut paint);
            fill(context, client, BACKGROUND);
            match &*self.site.borrow() {
                Some(site) => text(
                    context,
                    &site.to_string_lossy(),
                    RECT {
                        left: margin,
                        top: client.bottom - scale(FOOTER, dpi),
                        right: client.right - scale(BUTTON_WIDTH + 2 * MARGIN, dpi),
                        bottom: client.bottom,
                    },
                    font,
                    MUTED_TEXT,
                    DT_LEFT | DT_VCENTER | DT_END_ELLIPSIS,
                ),
                None => text(
                    context,
                    "Opening Microsoft sign-in…",
                    Self::browser_bounds(window),
                    font,
                    MUTED_TEXT,
                    DT_CENTER | DT_VCENTER,
                ),
            }
            let _ = EndPaint(window, &raw const paint);
        }
    }

    /// Draws the button for `WM_DRAWITEM`.
    pub(super) fn draw_button(&self, item: &DRAWITEMSTRUCT) {
        let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
        let color = if pressed { BUTTON_PRESSED } else { BUTTON };
        fill(item.hDC, item.rcItem, color);
        text(
            item.hDC,
            "Use a code instead",
            item.rcItem,
            self.font.get(),
            TEXT,
            DT_CENTER | DT_VCENTER,
        );
        if item.itemState.0 & ODS_FOCUS.0 != 0 {
            let inset = 3;
            let focus = RECT {
                left: item.rcItem.left + inset,
                top: item.rcItem.top + inset,
                right: item.rcItem.right - inset,
                bottom: item.rcItem.bottom - inset,
            };
            // SAFETY: the context is valid for the duration of WM_DRAWITEM.
            let _ = unsafe { DrawFocusRect(item.hDC, &raw const focus) };
        }
    }
}

/// Converts logical pixels to the window's.
pub(super) const fn scale(size: i32, dpi: i32) -> i32 {
    size * dpi / 96
}

pub(super) fn dpi(window: HWND) -> i32 {
    // SAFETY: reads a property; an invalid window yields zero.
    let dpi = unsafe { GetDpiForWindow(window) };
    if dpi == 0 { 96 } else { dpi.cast_signed() }
}

fn client(window: HWND) -> RECT {
    let mut client = RECT::default();
    // SAFETY: `client` is a valid out-pointer.
    let _ = unsafe { GetClientRect(window, &raw mut client) };
    client
}

fn set_attribute(window: HWND, attribute: DWMWINDOWATTRIBUTE, value: u32) {
    // SAFETY: every attribute used here is a four-byte value, which the call copies.
    let _ = unsafe {
        DwmSetWindowAttribute(
            window,
            attribute,
            (&raw const value).cast(),
            size_of::<u32>() as u32,
        )
    };
}

fn fill(context: HDC, area: RECT, color: COLORREF) {
    // SAFETY: `context` is the caller's paint context; the brush is deleted once used.
    unsafe {
        let brush = CreateSolidBrush(color);
        FillRect(context, &raw const area, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn text(
    context: HDC,
    value: &str,
    mut area: RECT,
    font: HFONT,
    color: COLORREF,
    format: DRAW_TEXT_FORMAT,
) {
    let mut value: Vec<u16> = value.encode_utf16().collect();
    // SAFETY: `context` is the caller's paint context, which gets its own font back.
    unsafe {
        let previous = SelectObject(context, font.into());
        SetBkMode(context, TRANSPARENT);
        SetTextColor(context, color);
        DrawTextW(
            context,
            &mut value,
            &raw mut area,
            format | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(context, previous);
    }
}
