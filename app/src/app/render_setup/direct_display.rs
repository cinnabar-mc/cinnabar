//! Opt-in Windows startup placement on the selected renderer's direct display.

use bevy::{
    math::{IRect, IVec2},
    window::{Window, WindowMode, WindowPosition},
};

/// Queries the final device before winit consumes the primary window's initial position.
pub(super) fn configure(
    app: &mut bevy::prelude::App,
    creation: &bevy::render::settings::RenderCreation,
) {
    use super::device::log;
    use bevy::{prelude::With, render::settings::RenderCreation, window::PrimaryWindow};

    if std::env::var_os("CINNABAR_DIRECT_DISPLAY").as_deref() != Some(std::ffi::OsStr::new("1")) {
        return;
    }
    // Windows virtualizes coordinates and scales on other monitors for any lesser awareness.
    if !native::per_monitor_aware() {
        log(format_args!(
            "No per-monitor DPI awareness, retaining Windows placement"
        ));
        return;
    }
    let RenderCreation::Manual(resources) = creation else {
        return;
    };
    let world = app.world_mut();
    let mut windows = world.query_filtered::<&mut Window, With<PrimaryWindow>>();
    let Ok(mut window) = windows.single_mut(world) else {
        return;
    };
    let Some(output) = native::direct_output(&resources.3) else {
        log(format_args!(
            "No unique direct display confirmed; keeping window placement"
        ));
        return;
    };
    let position = placement(&window, output);
    if let Some(origin) = position {
        window.position = WindowPosition::At(origin);
    }
    log(format_args!(
        "Direct display {:?} to {:?}, initial position override={position:?}",
        output.monitor.min, output.monitor.max
    ));
}

#[derive(Clone, Copy)]
struct Output {
    monitor: IRect,
    work: IRect, // Excludes the taskbar and docked toolbars.
    scale: f32,
}

mod native {
    use super::{IRect, IVec2, Output};
    use windows_sys::Win32::{
        Devices::Display::*,
        Foundation::{ERROR_SUCCESS, LUID, RECT},
        Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromRect},
        UI::{
            HiDpi::{
                AdjustWindowRectExForDpi, DPI_AWARENESS_PER_MONITOR_AWARE,
                GetAwarenessFromDpiAwarenessContext, GetDpiForMonitor,
                GetThreadDpiAwarenessContext, MDT_EFFECTIVE_DPI,
            },
            WindowsAndMessaging::{USER_DEFAULT_SCREEN_DPI, WS_OVERLAPPEDWINDOW},
        },
    };

    /// Keeps the low and high words in the order of a native Windows LUID.
    fn key(id: LUID) -> u64 {
        (u64::from(id.HighPart.cast_unsigned()) << 32) | u64::from(id.LowPart)
    }

    /// Whether this thread sees every monitor's physical coordinates and own scale.
    pub(super) fn per_monitor_aware() -> bool {
        // SAFETY: Both calls only read the calling thread's DPI context.
        let awareness =
            unsafe { GetAwarenessFromDpiAwarenessContext(GetThreadDpiAwarenessContext()) };
        awareness == DPI_AWARENESS_PER_MONITOR_AWARE
    }

    /// Keeps the exclusive right and bottom edges of a Win32 rectangle.
    fn bounds(rect: RECT) -> IRect {
        IRect {
            min: IVec2::new(rect.left, rect.top),
            max: IVec2::new(rect.right, rect.bottom),
        }
    }

    /// Includes the title bar and resizable frame when reserving desktop space.
    pub(super) fn decorated_size(
        client: bevy::math::UVec2,
        scale: f32,
    ) -> Option<bevy::math::UVec2> {
        let mut rect = RECT {
            right: client.x.try_into().ok()?,
            bottom: client.y.try_into().ok()?,
            ..Default::default()
        };
        let dpi = (scale * USER_DEFAULT_SCREEN_DPI as f32).round() as u32;
        // SAFETY: The rectangle is initialized, writable and has no menu or custom styles.
        if unsafe { AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, 0, 0, dpi) } == 0 {
            return None;
        }
        Some(bevy::math::UVec2::new(
            rect.right.checked_sub(rect.left)?.try_into().ok()?,
            rect.bottom.checked_sub(rect.top)?.try_into().ok()?,
        ))
    }

    /// Uses the active desktop topology because hybrid drivers can virtualize DXGI outputs.
    pub(super) fn direct_output(adapter: &wgpu::Adapter) -> Option<Output> {
        let id = super::super::device::luid(adapter)?;
        let (mut count, mut mode_count) = (0, 0);
        // SAFETY: Both counters are writable and describe the same query flags used below.
        if unsafe {
            GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut count, &mut mode_count)
        } != ERROR_SUCCESS
        {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); count as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); mode_count as usize];
        // SAFETY: Buffers match their counts. A topology change can fail this single snapshot.
        if unsafe {
            QueryDisplayConfig(
                QDC_ONLY_ACTIVE_PATHS,
                &mut count,
                paths.as_mut_ptr(),
                &mut mode_count,
                modes.as_mut_ptr(),
                std::ptr::null_mut(),
            )
        } != ERROR_SUCCESS
        {
            return None;
        }
        let rect = direct_rect(
            id,
            paths.get(..count as usize)?,
            modes.get(..mode_count as usize)?,
        )?;
        // SAFETY: The source rectangle is initialized and no nearest-monitor fallback is allowed.
        let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) };
        if monitor.is_null() {
            return None;
        }
        let (mut x, mut y) = (0, 0);
        // SAFETY: The monitor is non-null and both DPI outputs are writable.
        let dpi_status = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
        if dpi_status != 0 || x == 0 || x != y {
            return None;
        }
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: The monitor is non-null and the writable record carries its own size.
        if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
            return None;
        }
        Some(Output {
            monitor: bounds(rect),
            work: bounds(info.rcWork),
            scale: x as f32 / USER_DEFAULT_SCREEN_DPI as f32,
        })
    }

    /// Rejects clones, cross-adapter paths and ambiguous or stale mode records.
    fn direct_rect(
        id: u64,
        paths: &[DISPLAYCONFIG_PATH_INFO],
        modes: &[DISPLAYCONFIG_MODE_INFO],
    ) -> Option<RECT> {
        let mut selected = None;
        let mut rects = Vec::new();
        for path in paths {
            let source = path.sourceInfo;
            let target = path.targetInfo;
            // SAFETY: Without QDC_VIRTUAL_MODE_AWARE the union holds a single mode index.
            let index = unsafe { source.Anonymous.modeInfoIdx };
            let mode = modes.get(index as usize)?;
            if mode.infoType != DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE
                || mode.id != source.id
                || key(mode.adapterId) != key(source.adapterId)
            {
                return None;
            }
            // SAFETY: infoType identifies the sourceMode union member.
            let desktop = unsafe { mode.Anonymous.sourceMode };
            let rect = RECT {
                left: desktop.position.x,
                top: desktop.position.y,
                right: desktop
                    .position
                    .x
                    .checked_add(desktop.width.try_into().ok()?)?,
                bottom: desktop
                    .position
                    .y
                    .checked_add(desktop.height.try_into().ok()?)?,
            };
            if key(source.adapterId) == id || key(target.adapterId) == id {
                if selected.is_some()
                    || key(source.adapterId) != id
                    || key(target.adapterId) != id
                    || target.targetAvailable == 0
                    || matches!(
                        target.outputTechnology,
                        DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
                            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED
                            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_MIRACAST
                            | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_OTHER
                    )
                {
                    return None;
                }
                selected = Some(rect);
            } else {
                rects.push(rect);
            }
        }
        let rect = selected?;
        // A clone on another adapter can share the selected desktop coordinates.
        if rects.iter().any(|other| {
            other.left < rect.right
                && other.right > rect.left
                && other.top < rect.bottom
                && other.bottom > rect.top
        }) {
            return None;
        }
        Some(rect)
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, DPI_AWARENESS_CONTEXT_UNAWARE,
            SetThreadDpiAwarenessContext,
        };

        /// A system-aware thread reads its own DPI for a differently scaled monitor.
        #[test]
        fn mixed_dpi_desktops_require_per_monitor_awareness() {
            for (context, expected) in [
                (DPI_AWARENESS_CONTEXT_UNAWARE, false),
                (DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, false),
                (DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE, true),
                (DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, true),
            ] {
                // SAFETY: Only this test thread's context changes, and it is restored below.
                let previous = unsafe { SetThreadDpiAwarenessContext(context) };
                assert!(!previous.is_null());
                let aware = per_monitor_aware();
                // SAFETY: The previous context came from the call above.
                unsafe { SetThreadDpiAwarenessContext(previous) };
                assert_eq!(aware, expected);
            }
        }

        /// An extended desktop source and its attached HDMI target.
        fn display(
            gpu: u32,
            index: u32,
            x: i32,
        ) -> (DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_MODE_INFO) {
            let adapter = LUID {
                LowPart: gpu,
                HighPart: -1,
            };
            let mut path = DISPLAYCONFIG_PATH_INFO::default();
            path.sourceInfo.adapterId = adapter;
            path.sourceInfo.Anonymous.modeInfoIdx = index;
            path.targetInfo.adapterId = adapter;
            path.targetInfo.targetAvailable = 1;
            path.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_HDMI;
            let mode = DISPLAYCONFIG_MODE_INFO {
                infoType: DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE,
                adapterId: adapter,
                Anonymous: DISPLAYCONFIG_MODE_INFO_0 {
                    sourceMode: DISPLAYCONFIG_SOURCE_MODE {
                        width: 1920,
                        height: 1080,
                        position: windows_sys::Win32::Foundation::POINTL { x, y: 0 },
                        ..Default::default()
                    },
                },
                ..Default::default()
            };
            (path, mode)
        }

        #[test]
        fn selects_only_the_matching_direct_source_and_target() {
            let (panel, a) = display(1, 0, 0);
            let (external, b) = display(2, 1, -1920);
            let id = key(external.sourceInfo.adapterId);
            let choose = |path| direct_rect(id, &[panel, path], &[a, b]);
            assert_eq!(choose(external).unwrap().left, -1920);
            assert!(direct_rect(2, &[panel, external], &[a, b]).is_none());
            let mut mixed = external;
            mixed.targetInfo.adapterId = panel.targetInfo.adapterId;
            assert!(choose(mixed).is_none());
            let mut indirect = external;
            indirect.targetInfo.outputTechnology = DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL;
            assert!(choose(indirect).is_none());
            assert!(direct_rect(id, &[external], &[a]).is_none());
            assert!(direct_rect(id, &[external, external], &[a, b]).is_none());
            let (_, cloned) = display(2, 1, 0);
            assert!(direct_rect(id, &[panel, external], &[a, cloned]).is_none());
        }
    }
}

/// Centers only an automatically placed window that fits on the selected desktop output.
/// Decorated windows stay clear of the taskbar; undecorated ones may cover the whole monitor.
fn placement(window: &Window, output: Output) -> Option<IVec2> {
    let Output {
        monitor,
        work,
        scale,
    } = output;
    if !window.visible
        || window.mode != WindowMode::Windowed
        || window.position != WindowPosition::Automatic
    {
        return None;
    }
    let client_scale = window.resolution.scale_factor_override().unwrap_or(scale);
    let client = (window.size() * client_scale).round().as_uvec2();
    let (area, size) = if window.decorations {
        (work, native::decorated_size(client, scale)?)
    } else {
        (monitor, client)
    };
    let center = |min: i32, max: i32, length: u32| {
        let spare = max
            .checked_sub(min)?
            .checked_sub(i32::try_from(length).ok()?)?;
        (length > 0 && spare >= 0).then(|| min + spare / 2)
    };
    Some(IVec2::new(
        center(area.min.x, area.max.x, size.x)?,
        center(area.min.y, area.max.y, size.y)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT_BOUNDS: IRect = IRect {
        min: IVec2::new(-1920, -100),
        max: IVec2::new(0, 980),
    };
    const LEFT: Output = Output {
        monitor: LEFT_BOUNDS,
        work: LEFT_BOUNDS,
        scale: 1.0,
    };

    #[test]
    fn opt_in_centers_in_physical_desktop_coordinates() {
        let window = Window {
            resolution: (1280, 720).into(),
            decorations: false,
            ..Default::default()
        };
        assert_eq!(placement(&window, LEFT), Some(IVec2::new(-1600, 80)));
    }

    #[test]
    fn a_full_monitor_client_only_fits_without_decorations() {
        let mut window = Window {
            resolution: (1920, 1080).into(),
            ..Default::default()
        };
        assert_eq!(placement(&window, LEFT), None);
        window.decorations = false;
        assert_eq!(placement(&window, LEFT), Some(LEFT_BOUNDS.min));
    }

    #[test]
    fn decorated_windows_fit_and_center_clear_of_the_taskbar() {
        let mut window = Window {
            resolution: (1280, 720).into(),
            ..Default::default()
        };
        let decorated = native::decorated_size(bevy::math::UVec2::new(1280, 720), 1.0).unwrap();
        let monitor = IRect {
            min: IVec2::ZERO,
            max: decorated.as_ivec2() + IVec2::new(0, 40),
        };
        let top_taskbar = |height| Output {
            monitor,
            work: IRect {
                min: IVec2::new(0, height),
                max: monitor.max,
            },
            scale: 1.0,
        };
        assert_eq!(placement(&window, top_taskbar(0)), Some(IVec2::new(0, 20)));
        assert_eq!(placement(&window, top_taskbar(40)), Some(IVec2::new(0, 40)));
        assert_eq!(placement(&window, top_taskbar(41)), None);

        let full = monitor.max.as_uvec2();
        window.resolution = (full.x, full.y).into();
        window.decorations = false;
        assert_eq!(placement(&window, top_taskbar(41)), Some(monitor.min));
    }

    #[test]
    fn requires_room_at_the_target_monitor_scale() {
        let window = Window::default();
        let scaled = Output { scale: 2.0, ..LEFT };
        assert_eq!(placement(&window, scaled), None);
    }

    #[test]
    fn preserves_capture_and_explicit_placement() {
        let mut window = Window {
            visible: false,
            ..Default::default()
        };
        assert_eq!(placement(&window, LEFT), None);
        window.visible = true;
        window.position = WindowPosition::At(IVec2::ZERO);
        assert_eq!(placement(&window, LEFT), None);
        window.position = WindowPosition::Automatic;
        window.mode = WindowMode::BorderlessFullscreen(bevy::window::MonitorSelection::Primary);
        assert_eq!(placement(&window, LEFT), None);
    }
}
