//! Tells a renderer crash from an unrelated end of the process that left a startup sentinel.

use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use super::owner::Owner;

/// How the process that left a sentinel ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Exit {
    /// It faulted, so the pending backend is at fault.
    Crashed,
    /// The player or the system ended it, which says nothing about the backend.
    Closed,
    /// Nothing reported a cause, or the cause fits both.
    Unknown,
}

/// One `android.app.ApplicationExitInfo` record.
#[derive(Clone, Copy, Debug)]
struct Record {
    reason: i32,
    status: i32,
    timestamp_ms: i64,
}

/// Classifies the exit behind `sentinel`, which must still be on disk. Desktop clients clear
/// their sentinel on every handled exit, so one that remains there is a crash. Android ends apps
/// without notice and is asked for its record of `owner` instead.
pub(super) fn previous(sentinel: &Path, owner: Option<&Owner>) -> Exit {
    if !cfg!(target_os = "android") {
        return Exit::Crashed;
    }
    let written = std::fs::metadata(sentinel)
        .and_then(|file| file.modified())
        .ok();
    let exit = classify(owner.and_then(|owner| record(owner.pid)), written);
    tracing::info!(?exit, "previous renderer startup did not finish");
    exit
}

/// Reads an exit record against the time its sentinel was `written`: an older record belongs to
/// an earlier process that had the same PID.
fn classify(record: Option<Record>, written: Option<SystemTime>) -> Exit {
    const EXIT_SELF: i32 = 1;
    const SIGNALED: i32 = 2;
    const CRASH_NATIVE: i32 = 5;
    const NOT_RESPONDING: i32 = 6;
    const INITIALIZATION_FAILURE: i32 = 7;
    const SIGKILL: i32 = 9;
    const SIGTERM: i32 = 15;

    let written_ms = written
        .and_then(|written| written.duration_since(UNIX_EPOCH).ok())
        .and_then(|written| i64::try_from(written.as_millis()).ok());
    let Some(record) =
        record.filter(|record| written_ms.is_some_and(|written| record.timestamp_ms >= written))
    else {
        return Exit::Unknown;
    };
    match (record.reason, record.status) {
        (CRASH_NATIVE, _) => Exit::Crashed,
        (SIGNALED, SIGKILL | SIGTERM) => Exit::Closed,
        (SIGNALED, _) => Exit::Crashed,
        // A driver may hang or call `exit`; the client's own exits clear the sentinel first.
        (0 | EXIT_SELF | NOT_RESPONDING | INITIALIZATION_FAILURE, _) => Exit::Unknown,
        _ => Exit::Closed,
    }
}

/// Android's newest exit record for `pid`; none before API 30, which lacks the query.
#[cfg(target_os = "android")]
fn record(pid: u32) -> Option<Record> {
    let pid = i32::try_from(pid).ok()?;
    match crate::ownership::android::with_context(|env, context| read_record(env, context, pid)) {
        Ok(record) => record,
        Err(error) => {
            tracing::info!(%error, "Android did not report the previous exit");
            None
        }
    }
}

/// Only Android keeps exit records.
#[cfg(not(target_os = "android"))]
fn record(_pid: u32) -> Option<Record> {
    None
}

/// Calls `ActivityManager.getHistoricalProcessExitReasons` for this app's process `pid`.
#[cfg(target_os = "android")]
fn read_record(
    env: &mut jni::JNIEnv<'_>,
    context: &jni::objects::JObject<'_>,
    pid: i32,
) -> jni::errors::Result<Option<Record>> {
    const LOCAL_FRAME: i32 = 16;
    env.with_local_frame(LOCAL_FRAME, |env| -> jni::errors::Result<_> {
        let service = env.new_string("activity")?;
        let manager = env
            .call_method(
                context,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[(&service).into()],
            )?
            .l()?;
        let own_package = jni::objects::JObject::null();
        let exits = env
            .call_method(
                &manager,
                "getHistoricalProcessExitReasons",
                "(Ljava/lang/String;II)Ljava/util/List;",
                &[(&own_package).into(), pid.into(), 1.into()],
            )?
            .l()?;
        if env.call_method(&exits, "isEmpty", "()Z", &[])?.z()? {
            return Ok(None);
        }
        let exit = env
            .call_method(&exits, "get", "(I)Ljava/lang/Object;", &[0.into()])?
            .l()?;
        Ok(Some(Record {
            reason: env.call_method(&exit, "getReason", "()I", &[])?.i()?,
            status: env.call_method(&exit, "getStatus", "()I", &[])?.i()?,
            timestamp_ms: env.call_method(&exit, "getTimestamp", "()J", &[])?.j()?,
        }))
    })
}

#[cfg(test)]
mod tests;
