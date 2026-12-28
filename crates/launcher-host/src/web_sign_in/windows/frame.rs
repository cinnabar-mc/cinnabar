//! The sign-in window's icon, dark title bar and the surface shown until the browser covers it.

use std::cell::Cell;

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, LPARAM, RECT, WPARAM},
        Graphics::{
            Dwm::{
                DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
                DWMWINDOWATTRIBUTE, DwmSetWindowAttribute,
            },
            Gdi::{
                BeginPaint, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DT_CENTER, DT_NOPREFIX,
                DT_SINGLELINE, DT_VCENTER, DeleteObject, DrawTextW, EndPaint, FW_NORMAL, FillRect,
                HFONT, InvalidateRect, PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor,
                TRANSPARENT,
            },
        },
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{
                CreateIconFromResourceEx, DestroyIcon, GetClientRect, HICON, ICON_BIG, ICON_SMALL,
                LR_DEFAULTCOLOR, SendMessageW, WM_SETICON,
            },
        },
    },
    core::{Result, w},
};

const BACKGROUND: COLORREF = rgb(0x1c, 0x18, 0x18);
/// The icon's own red, from `packaging/icons/cinnabar.svg`.
const ACCENT: COLORREF = rgb(0xb8, 0x28, 0x1e);
const TEXT: COLORREF = rgb(0xc4, 0xb8, 0xb6);

/// The version `CreateIconFromResourceEx` requires for icon data.
const ICON_VERSION: u32 = 0x0003_0000;

const fn rgb(red: u8, green: u8, blue: u8) -> COLORREF {
    COLORREF(red as u32 | (green as u32) << 8 | (blue as u32) << 16)
}

/// The window's icon and font. Owned by the window's thread.
pub(super) struct Frame {
    icon: HICON,
    font: Cell<HFONT>,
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
        })
    }

    /// Gives a new window its icon and colours.
    pub(super) fn attach(&self, window: HWND) {
        for size in [ICON_SMALL, ICON_BIG] {
            // SAFETY: `window` is live and belongs to this thread; the icon outlives it.
            unsafe {
                SendMessageW(
                    window,
                    WM_SETICON,
                    Some(WPARAM(size as usize)),
                    Some(LPARAM(self.icon.0 as isize)),
                );
            }
        }
        // Older systems lack these attributes and keep their own title bar.
        set_attribute(window, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
        set_attribute(window, DWMWA_CAPTION_COLOR, BACKGROUND.0);
        set_attribute(window, DWMWA_BORDER_COLOR, ACCENT.0);
        self.rescale(window);
    }

    /// Rebuilds the font for the window's current DPI.
    pub(super) fn rescale(&self, window: HWND) {
        // SAFETY: plain GDI calls; a missing face falls back to a system one.
        let font = unsafe {
            CreateFontW(
                -scale(13, dpi(window)),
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
        };
        delete_font(self.font.replace(font));
        // SAFETY: `window` is live and belongs to this thread.
        let _ = unsafe { InvalidateRect(Some(window), None, false) };
    }

    pub(super) fn paint(&self, window: HWND) {
        let mut area = client(window);
        let mut text: Vec<u16> = "Opening Microsoft sign-in…".encode_utf16().collect();
        let mut paint = PAINTSTRUCT::default();
        // SAFETY: answers WM_PAINT for this thread's window; EndPaint releases the context, which
        // gets its own font back first, and the brush is deleted once used.
        unsafe {
            let context = BeginPaint(window, &raw mut paint);
            let brush = CreateSolidBrush(BACKGROUND);
            FillRect(context, &raw const area, brush);
            let _ = DeleteObject(brush.into());
            let previous = SelectObject(context, self.font.get().into());
            SetBkMode(context, TRANSPARENT);
            SetTextColor(context, TEXT);
            DrawTextW(
                context,
                &mut text,
                &raw mut area,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(context, previous);
            let _ = EndPaint(window, &raw const paint);
        }
    }
}

fn delete_font(font: HFONT) {
    // SAFETY: the font came from `rescale`, or is null, and is selected into no device context.
    let _ = unsafe { DeleteObject(font.into()) };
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

pub(super) fn client(window: HWND) -> RECT {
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
