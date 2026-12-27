//! Short-lived probes own their descendants, including wrappers that leave stdout open.

use std::{
    io::{self, Read},
    process::{Child, Command, ExitStatus},
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use crossbeam_channel::Receiver;

use super::{CHILDREN, PARENT_ENV, POLL, Process, Spawned};

#[derive(Debug)]
pub(super) struct Tree {
    #[cfg(windows)]
    _job: std::os::windows::io::OwnedHandle,
}

/// Captures at most `limit` bytes from a piped command and reaps it on cancellation or timeout.
pub(crate) fn output(
    command: &mut Command,
    cancel: &Receiver<()>,
    timeout: Duration,
    limit: usize,
) -> anyhow::Result<Vec<u8>> {
    let deadline = Instant::now() + timeout;
    command.env(PARENT_ENV, std::process::id().to_string());
    let child = CHILDREN.start(Duration::ZERO, false, || {
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            super::seal_inherited_sockets();
            let child = command.process_group(0).spawn()?;
            Ok(Process::Os(child, Some(Tree {})))
        }
        #[cfg(windows)]
        windows::spawn(command)
    })?;
    let result = collect(&child, cancel, deadline, limit);
    if result.is_err() {
        child.kill();
        child.stop(Duration::ZERO);
    }
    result
}

/// A wrapper can leave stdout open in a descendant, so read only the bytes already in the pipe.
fn collect(
    child: &Spawned,
    cancel: &Receiver<()>,
    deadline: Instant,
    limit: usize,
) -> anyhow::Result<Vec<u8>> {
    let mut stdout = child.take_stdout().context("missing probe stdout")?;
    let mut bytes = Vec::new();
    let timeout = crossbeam_channel::at(deadline);
    loop {
        let status = child.try_wait()?;
        #[cfg(unix)]
        let ready = rustix::io::ioctl_fionread(&stdout)?;
        #[cfg(windows)]
        let ready = windows::available(&stdout)?;
        ensure!(
            ready <= (limit - bytes.len()) as u64,
            "probe output exceeds {limit} bytes"
        );
        (&mut stdout).take(ready).read_to_end(&mut bytes)?;
        if let Some(status) = status {
            ensure!(status.success(), "probe exited with {status}");
            return Ok(bytes);
        }
        crossbeam_channel::select! {
            recv(cancel) -> _ => return Err(io::Error::from(io::ErrorKind::Interrupted).into()),
            recv(timeout) -> _ => return Err(io::Error::from(io::ErrorKind::TimedOut).into()),
            default(POLL) => {}
        }
    }
}

/// Retire the whole tree on the first reap, including when the registry polls before the caller.
pub(super) fn try_wait(
    child: &mut Child,
    tree: &mut Option<Tree>,
) -> io::Result<Option<ExitStatus>> {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
        let pid = Pid::from_child(child);
        // Keep the leader waitable until the signal so its group ID cannot be reused.
        let flags = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        // Darwin may return CLD_STOPPED even with WEXITED.
        if !rustix::io::retry_on_intr(|| waitid(WaitId::Pid(pid), flags))?
            .is_some_and(|status| status.exited() || status.killed() || status.dumped())
        {
            return Ok(None);
        }
        let _ = kill_process_group(pid, Signal::KILL);
    }
    let status = child.try_wait()?;
    if status.is_some() {
        *tree = None;
    }
    Ok(status)
}

#[cfg(windows)]
mod windows {
    use std::{
        os::windows::{
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
            process::CommandExt,
        },
        process::ChildStdout,
    };
    use windows_sys::Win32::{
        Foundation::{ERROR_BROKEN_PIPE, INVALID_HANDLE_VALUE},
        System::{Diagnostics::ToolHelp::*, JobObjects::*, Pipes::PeekNamedPipe, Threading::*},
    };

    use super::{Child, Command, Process, Tree, io};

    /// The probe cannot start descendants until the job owns it.
    pub(super) fn spawn(command: &mut Command) -> io::Result<Process> {
        let mut child = command
            .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
            .spawn()?;
        match attach(&child) {
            Ok(job) => Ok(Process::Os(child, Some(Tree { _job: job }))),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }

    /// The last job handle closes when the probe exits, ending any remaining descendants.
    fn attach(child: &Child) -> io::Result<OwnedHandle> {
        // SAFETY: The unnamed job handle is checked and owned once. The limit matches its class.
        unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(raw);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
                || AssignProcessToJobObject(raw, child.as_raw_handle()) == 0
            {
                return Err(io::Error::last_os_error());
            }
            resume(child.id())?;
            Ok(job)
        }
    }

    /// A suspended child has a single thread, whose handle std does not expose.
    fn resume(pid: u32) -> io::Result<()> {
        // SAFETY: Both handles are checked and owned once. The snapshot is read into a sized entry.
        unsafe {
            let raw = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if raw == INVALID_HANDLE_VALUE {
                return Err(io::Error::last_os_error());
            }
            let _snapshot = OwnedHandle::from_raw_handle(raw);
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut found = Thread32First(raw, &mut entry);
            while found != 0 {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(
                        THREAD_SUSPEND_RESUME | THREAD_QUERY_LIMITED_INFORMATION,
                        0,
                        entry.th32ThreadID,
                    );
                    if thread.is_null() {
                        return Err(io::Error::last_os_error());
                    }
                    let _thread = OwnedHandle::from_raw_handle(thread);
                    if GetProcessIdOfThread(thread) != pid || ResumeThread(thread) == u32::MAX {
                        return Err(io::Error::last_os_error());
                    }
                    return Ok(());
                }
                found = Thread32Next(raw, &mut entry);
            }
            Err(io::Error::other("missing probe thread"))
        }
    }

    /// A closed pipe has no unread bytes once Windows reports a broken pipe.
    pub(super) fn available(stdout: &ChildStdout) -> io::Result<u64> {
        let mut count = 0;
        // SAFETY: The pipe is borrowed for the call and only the valid count pointer is written.
        if unsafe {
            PeekNamedPipe(
                stdout.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut count,
                std::ptr::null_mut(),
            )
        } == 0
        {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_BROKEN_PIPE as i32) {
                return Err(error);
            }
        }
        Ok(u64::from(count))
    }
}

#[cfg(all(test, unix))]
#[test]
fn a_wrapper_cannot_leave_its_descendant_holding_the_probe_pipes() {
    use rustix::fs::{OFlags, fcntl_setfl};
    use std::process::Stdio;

    let (input, release) = io::pipe().unwrap();
    let (mut lifetime, inherited) = io::pipe().unwrap();
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "exec 3<&0; (read line <&3) & printf ready"])
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(inherited);
    let result = output(
        &mut command,
        &crossbeam_channel::never(),
        test_time::DEFAULT_TIMEOUT,
        5,
    );
    drop(command);
    assert_eq!(result.unwrap(), b"ready");
    fcntl_setfl(&lifetime, OFlags::NONBLOCK).unwrap();
    test_time::eventually("descendant closed stderr", || {
        matches!(lifetime.read(&mut [0]), Ok(0))
    });
    drop(release);
}

#[cfg(all(test, unix))]
#[test]
fn a_stopped_probe_can_continue_and_exit_normally() {
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process, waitid};
    use std::os::unix::process::CommandExt;

    let mut child = Command::new("/bin/sh")
        .args(["-c", "kill -STOP $$; exit 0"])
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = Pid::from_child(&child);
    let flags = WaitIdOptions::STOPPED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    test_time::eventually("probe stopped", || {
        waitid(WaitId::Pid(pid), flags)
            .unwrap()
            .is_some_and(|status| status.stopped())
    });
    let mut tree = Some(Tree {});
    let observed = try_wait(&mut child, &mut tree);
    let _ = kill_process(pid, Signal::CONT);
    let exit = child.wait().unwrap();
    assert!(observed.unwrap().is_none() && tree.is_some());
    assert!(exit.success(), "{exit}");
}
