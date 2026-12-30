use crate::{
    capture::{CaptureSummary, read_capture},
    options::Options,
    outgoing::{Outgoing, OutgoingSummary},
    packs::{PackSummary, read_pack},
    replay::{Burst, ReplayResult, Schedule, plan_bursts, replay_bursts},
};
use anyhow::{Result, bail, ensure};
use bridge::SessionListener;
use futures::StreamExt;
use protocol::session_wire::{SessionHandoff, SessionIdentity, decode_connect};
use serde::Serialize;
use std::{
    fs::{File, OpenOptions},
    future::Future,
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Serialize)]
struct RunReport {
    protocol: i32,
    version: &'static str,
    capture: CaptureSummary,
    packs: Option<Vec<PackSummary>>,
    burst_packets: usize,
    burst_bytes: usize,
    interval_ms: f64,
    original_timing: bool,
    hold_ms: f64,
    started_unix_ms: u128,
    replay_started_unix_ms: u128,
    finished_unix_ms: u128,
    replay: ReplayResult,
    #[serde(skip_serializing_if = "Option::is_none")]
    outgoing: Option<OutgoingSummary>,
    complete: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    end_reason: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    error: String,
}

/// Captures whole-run cancellation in the report and never overwrites previous evidence.
pub async fn run(
    options: Options,
    output: &mut impl Write,
    cancelled: impl Future<Output = ()>,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + options.timeout;
    let captured = read_capture(File::open(&options.capture)?)?;
    let schedule = if options.original_timing {
        Schedule::Original
    } else {
        Schedule::Fixed(options.interval)
    };
    let bursts = plan_bursts(
        &captured.packets,
        options.burst_packets,
        options.burst_bytes,
        schedule,
    )?;
    if options.expect_outgoing.is_some() {
        ensure!(
            !captured.summary.truncated && captured.summary.dropped_packets == 0,
            "cannot assert replies to an incomplete replay"
        );
    }
    let mut outgoing = Outgoing::open(&options)?;
    let mut file = create_private(&options.report)?;
    let mut report = RunReport {
        protocol: protocol::PROTOCOL_VERSION,
        version: protocol::GAME_VERSION,
        capture: captured.summary,
        packs: None,
        burst_packets: options.burst_packets,
        burst_bytes: options.burst_bytes,
        interval_ms: options.interval.as_secs_f64() * 1000.,
        original_timing: options.original_timing,
        hold_ms: options.hold.as_secs_f64() * 1000.,
        started_unix_ms: unix_ms(),
        replay_started_unix_ms: 0,
        finished_unix_ms: 0,
        replay: ReplayResult::default(),
        outgoing: None,
        complete: false,
        end_reason: String::new(),
        error: String::new(),
    };
    let mut result = tokio::select! { biased;
        _ = cancelled => Err(anyhow::anyhow!("context canceled")),
        _ = tokio::time::sleep_until(deadline) => Err(anyhow::anyhow!("context deadline exceeded")),
        result = serve(&options, captured.packets, bursts, &mut report, output, outgoing.as_mut()) => result,
    };
    if let Some(mut outgoing) = outgoing {
        result = result.and(outgoing.finish());
        report.outgoing = Some(outgoing.summary);
        report.complete &= result.is_ok();
    }
    report.finished_unix_ms = unix_ms();
    if let Err(error) = &result {
        report.error = format!("{error:#}");
    }
    serde_json::to_writer_pretty(&mut file, &report)?;
    file.write_all(b"\n")?;
    file.flush()?;
    result
}

/// Answers one Connect, sends startup and archives, and drains client frames until the chosen end.
async fn serve(
    options: &Options,
    packets: Vec<crate::capture::CapturedPacket>,
    bursts: Vec<Burst>,
    report: &mut RunReport,
    output: &mut impl Write,
    mut outgoing: Option<&mut Outgoing>,
) -> Result<()> {
    let mut metadata = Vec::new();
    let mut archives = Vec::new();
    for (index, path) in options.packs.iter().enumerate() {
        let key = options.pack_keys.get(index).map_or("", String::as_str);
        let pack = read_pack(path, key)?;
        metadata.push(pack.metadata);
        archives.push(pack.archive);
        report.packs.get_or_insert_default().push(pack.summary);
    }
    let listener = SessionListener::bind(&options.socket_dir).await?;
    writeln!(
        output,
        "BEDROCK_REPLAY_READY {}",
        options.socket_dir.display()
    )?;
    output.flush()?;
    let mut stream = listener.accept().await?;
    let frame = stream
        .next()
        .await
        .ok_or_else(|| anyhow::anyhow!("client closed before Connect"))??;
    let request = decode_connect(&frame)?;
    ensure!(
        request.protocol == protocol::PROTOCOL_VERSION
            && request.client_data["GameVersion"] == protocol::GAME_VERSION,
        "unsupported replay protocol"
    );
    let handoff = SessionHandoff {
        identity: SessionIdentity {
            display_name: request.client_data["ThirdPartyName"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            xuid: String::new(),
            uuid: String::new(),
        },
        client_cache: false,
        packs_required: false,
        packs: metadata,
        ..SessionHandoff::default()
    };
    let (mut sink, mut reader) = stream.split();
    let receive = async {
        while let Some(frame) = reader.next().await {
            let frame = frame?;
            if let Some(observer) = &mut outgoing {
                observer.observe(frame)?;
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    tokio::pin!(receive);
    report.replay_started_unix_ms = unix_ms();
    tokio::select! { biased;
        result = replay_bursts(&mut sink, &packets, &bursts, handoff, &archives, &mut report.replay) => result?,
        result = &mut receive => { result?; bail!("client closed during replay"); }
    }
    report.complete = report.replay.sha256 == report.capture.replay_sha256
        && report.replay.packets == report.capture.replay_packets;
    ensure!(
        report.complete,
        "replayed packet witness differs from the capture"
    );
    writeln!(
        output,
        "BEDROCK_REPLAY_DELIVERED {} {}",
        report.replay.packets, report.replay.sha256
    )?;
    output.flush()?;
    report.end_reason = tokio::select! { biased;
        result = &mut receive => { result?; "client_exit" },
        _ = tokio::time::sleep(options.hold), if !options.hold.is_zero() => "fixture_end",
    }
    .to_owned();
    Ok(())
}

/// Returns wall-clock report timestamps independently of the monotonic burst schedule.
pub fn unix_ms() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

/// Creates an owner-only evidence file and refuses to replace an existing run.
pub fn create_private(path: &Path) -> Result<File> {
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    Ok(open.open(path)?)
}
