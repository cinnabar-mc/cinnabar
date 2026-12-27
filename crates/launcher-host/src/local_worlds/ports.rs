use std::{
    net::{TcpListener, UdpSocket},
    sync::atomic::{AtomicU32, Ordering},
};

use super::world::{WorldError, failed};

pub(crate) const LOCAL_SERVER_HOST: &str = "127.0.0.1";
/// BDS's conventional TCP signaling port, which the container listens on.
pub(crate) const BDS_CONTAINER_HTTP_PORT: u16 = bridge::contract::DEFAULT_BEDROCK_PORT;
pub(crate) const BDS_CONTAINER_UDP_PORT: u16 = 32000;
/// go-nethernet's LAN discovery port, where BDS answers discovery requests.
pub(crate) const LAN_DISCOVERY_PORT: u16 = 7551;
const MAX_PORT: u32 = 65_535;
const DYNAMIC_PORT_START: u32 = 49_152;
const REGISTERED_PORT_START: u32 = 10_000;
const AUTOMATIC_ATTEMPTS: usize = 32;
const STRIDED_ATTEMPTS: u32 = 64;

/// The loopback `host:port` of `port`.
pub(crate) fn loopback(port: u16) -> String {
    format!("{LOCAL_SERVER_HOST}:{port}")
}

/// The loopback LAN discovery endpoint; zero uses the default discovery port.
pub(crate) fn lan_address(port: u16) -> String {
    loopback(if port == 0 { LAN_DISCOVERY_PORT } else { port })
}

/// Reserves the TCP signaling port and the UDP window above it for `players`, or selects one when
/// `port` is zero. The ports are released before the server starts.
pub(crate) fn free_bds_port(players: u32, port: u16) -> Result<u16, WorldError> {
    if !(1..=MAX_PORT - u32::from(BDS_CONTAINER_UDP_PORT) + 1).contains(&players) {
        return Err(failed(format!(
            "player limit {players} does not fit the NetherNet UDP allocation window"
        )));
    }
    if port != 0 {
        if u32::from(port) > MAX_PORT - players + 1 {
            return Err(failed(format!(
                "host port {port} does not fit the NetherNet UDP allocation window for {players} players"
            )));
        }
        return reserve(players, port);
    }
    automatic_bds_port(players, || TcpListener::bind((LOCAL_SERVER_HOST, 0))).or_else(|_| {
        // Sequential OS ephemeral ports can stay trapped inside a 100-port Windows Hyper-V/WinNAT
        // UDP excluded range; step widely across the dynamic range to leave the blocked band.
        static NEXT_SEED: AtomicU32 = AtomicU32::new(0);
        let seed = std::process::id()
            .wrapping_add(NEXT_SEED.fetch_add(1, Ordering::Relaxed).wrapping_mul(17));
        strided_bds_port(players, seed, |candidate| reserve(players, candidate))
    })
}

/// Probes widely spaced candidate ports when sequential OS ephemeral picks all hit a blocked band.
fn strided_bds_port(
    players: u32,
    seed: u32,
    mut try_port: impl FnMut(u16) -> Result<u16, WorldError>,
) -> Result<u16, WorldError> {
    let max_start = MAX_PORT - players + 1;
    let range_start = if max_start >= DYNAMIC_PORT_START + STRIDED_ATTEMPTS {
        DYNAMIC_PORT_START
    } else {
        REGISTERED_PORT_START.min(max_start)
    };
    let span = max_start - range_start + 1;
    let attempts = span.min(STRIDED_ATTEMPTS);
    let step = (span / attempts).max(1);
    let offset = seed % span;
    let mut last_error = None;
    for attempt in 0..attempts {
        let candidate = range_start + (offset + attempt * step) % span;
        let candidate = u16::try_from(candidate).expect("strided candidate fits u16");
        match try_port(candidate) {
            Ok(port) => return Ok(port),
            Err(error) => last_error = Some(error),
        }
    }
    Err(failed(format!(
        "no available loopback NetherNet port range for {players} players: {}",
        last_error.expect("at least one strided candidate was attempted")
    )))
}

/// Tries bounded ephemeral candidates while checking the complete UDP window.
fn automatic_bds_port(
    players: u32,
    mut bind: impl FnMut() -> std::io::Result<TcpListener>,
) -> Result<u16, WorldError> {
    let mut rejected = Vec::new();
    let mut last_error = None;
    for _ in 0..AUTOMATIC_ATTEMPTS {
        let tcp = bind().map_err(|error| failed(format!("reserve signaling port: {error}")))?;
        match reserve_window(players, &tcp) {
            Ok(port) => return Ok(port),
            Err(error) => last_error = Some(error),
        }
        // Keep rejected candidates occupied so the OS cannot choose the same one again.
        rejected.push(tcp);
    }
    Err(failed(format!(
        "no available loopback NetherNet port range for {players} players: {}",
        last_error.expect("at least one automatic candidate was attempted")
    )))
}

/// Binds the exact signaling port and its UDP window, releasing both before returning.
fn reserve(players: u32, requested: u16) -> Result<u16, WorldError> {
    let tcp = TcpListener::bind((LOCAL_SERVER_HOST, requested))
        .map_err(|error| failed(format!("reserve signaling port: {error}")))?;
    reserve_window(players, &tcp)
}

/// Checks the UDP window while the signaling port remains reserved by the caller.
fn reserve_window(players: u32, tcp: &TcpListener) -> Result<u16, WorldError> {
    let port = tcp
        .local_addr()
        .map_err(|error| failed(error.to_string()))?
        .port();
    if u32::from(port) > MAX_PORT - players + 1 {
        return Err(failed(format!(
            "signaling port {port} does not fit a UDP window for {players} players"
        )));
    }
    let mut udp = Vec::new();
    for offset in 0..players {
        let candidate = u32::from(port) + offset;
        let candidate = u16::try_from(candidate).expect("the UDP window fits the port range");
        match UdpSocket::bind((LOCAL_SERVER_HOST, candidate)) {
            Ok(socket) => udp.push(socket),
            Err(error) => {
                return Err(failed(format!(
                    "reserve UDP transport port {candidate}: {error}"
                )));
            }
        }
    }
    Ok(port)
}

/// Rejects a LAN discovery port that is invalid, overlaps the BDS UDP window or is taken.
pub(crate) fn check_bds_lan_port(
    host_port: u16,
    players: u32,
    lan_port: u16,
) -> Result<(), WorldError> {
    let (lan, host) = (u32::from(lan_port), u32::from(host_port));
    if lan_port == 0 || (host..host + players).contains(&lan) {
        return Err(failed(format!(
            "LAN discovery port {lan_port} is invalid or overlaps the BDS UDP window"
        )));
    }
    match UdpSocket::bind((LOCAL_SERVER_HOST, lan_port)) {
        Ok(_) => Ok(()),
        Err(error) => Err(failed(format!(
            "reserve LAN discovery port {lan_port}: {error}"
        ))),
    }
}

/// `base` alone, or the inclusive range of `count` ports from it.
pub(crate) fn udp_port_range(base: u16, count: u32) -> String {
    if count == 1 {
        base.to_string()
    } else {
        format!("{base}-{}", u32::from(base) + count - 1)
    }
}

/// BDS documents `[ip:]external:internal`; the loopback host keeps Docker's address out of the
/// SDP answer.
pub(crate) fn bds_udp_mapping(external: u16, internal: u16, count: u32) -> String {
    format!(
        "{LOCAL_SERVER_HOST}:{}:{}",
        udp_port_range(external, count),
        udp_port_range(internal, count)
    )
}

#[cfg(test)]
#[path = "ports_tests.rs"]
mod tests;
