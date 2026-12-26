/// Windows keeps background lighting below the normal frame/network thread priority.
#[cfg(windows)]
pub(super) fn lower() -> std::io::Result<()> {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    // SAFETY: the pseudo-handle is valid for the current worker and must not be closed.
    if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Returns a worker lowered by [`lower`] to normal priority, before it touches state the frame
/// thread also locks.
#[cfg(windows)]
pub(super) fn restore() -> std::io::Result<()> {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_NORMAL,
    };
    // SAFETY: the pseudo-handle is valid for the current worker and must not be closed.
    if unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_NORMAL) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Other targets keep the worker's inherited scheduling priority throughout.
#[cfg(not(windows))]
pub(super) fn restore() -> std::io::Result<()> {
    Ok(())
}

/// Shared workers keep their inherited priority on systems without a reversible hint.
#[cfg(not(windows))]
pub(super) fn lower() -> std::io::Result<()> {
    Ok(())
}

/// Whether the calling thread runs below normal priority, as [`lower`] leaves it.
#[cfg(all(test, windows))]
pub(super) fn is_lowered() -> bool {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_NORMAL,
    };
    // SAFETY: the pseudo-handle is valid for the current thread and must not be closed.
    unsafe { GetThreadPriority(GetCurrentThread()) < THREAD_PRIORITY_NORMAL }
}

/// The test runner may already be niced, so compare the worker with the process leader.
#[cfg(all(test, any(target_os = "linux", target_os = "android")))]
pub(super) fn is_lowered() -> bool {
    // SAFETY: zero selects the calling thread and the process ID selects its leader.
    unsafe {
        libc::getpriority(libc::PRIO_PROCESS, 0)
            > libc::getpriority(libc::PRIO_PROCESS, std::process::id())
    }
}

/// Whether the calling thread runs below normal priority, as [`lower`] leaves it.
#[cfg(all(test, target_os = "macos"))]
pub(super) fn is_lowered() -> bool {
    let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
    let mut relative = 0;
    // SAFETY: the output pointers stay valid throughout the call on this thread.
    let status =
        unsafe { libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut relative) };
    status == 0 && relative < 0
}
