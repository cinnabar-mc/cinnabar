//! Server addresses this client may join, all of them on this machine.

use anyhow::{Context, Result, ensure};
use bridge::contract::DEFAULT_BEDROCK_PORT;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};

/// Resolves a loopback IP, bracketed or not, or `localhost` to a numeric address.
pub fn resolve(host: &str, port: u16) -> Result<SocketAddr> {
    let host = host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    let ip = if host.eq_ignore_ascii_case("localhost") {
        IpAddr::from(Ipv4Addr::LOCALHOST)
    } else {
        host.parse::<IpAddr>().context("local fixtures only")?
    };
    ensure!(ip.is_loopback(), "local fixtures only");
    Ok(SocketAddr::new(ip, port))
}

/// Resolves `host` or `host:port`; as in the graphical client, no port means Bedrock's default.
pub fn parse(address: &str) -> Result<SocketAddr> {
    let address = address.trim();
    if address.parse::<IpAddr>().is_ok() || address.ends_with(']') {
        return resolve(address, DEFAULT_BEDROCK_PORT);
    }
    match address.rsplit_once(':') {
        Some((host, port)) => resolve(host, port.parse().context("invalid port")?),
        None => resolve(address, DEFAULT_BEDROCK_PORT),
    }
}

/// Resolves the server a `scheme://host[:port]` signaling URL names.
pub fn from_url(url: &str) -> Result<SocketAddr> {
    let (_, authority) = url.split_once("://").context("invalid server URL")?;
    parse(authority)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_spellings_resolve_to_numeric_addresses() -> Result<()> {
        let port = DEFAULT_BEDROCK_PORT;
        for (address, expected) in [
            ("127.0.0.1:25565", "127.0.0.1:25565".to_owned()),
            (" LocalHost:25565 ", "127.0.0.1:25565".to_owned()),
            ("localhost", format!("127.0.0.1:{port}")),
            ("127.0.0.2", format!("127.0.0.2:{port}")),
            ("::1", format!("[::1]:{port}")),
            ("[::1]", format!("[::1]:{port}")),
            ("[::1]:25565", "[::1]:25565".to_owned()),
        ] {
            assert_eq!(parse(address)?.to_string(), expected, "{address}");
            assert_eq!(
                from_url(&format!("http://{}", address.trim()))?.to_string(),
                expected
            );
        }
        Ok(())
    }

    /// A name that merely starts like a local one must not pass.
    #[test]
    fn servers_elsewhere_and_malformed_addresses_are_refused() {
        for address in [
            "",
            "0.0.0.0:19132",
            "192.0.2.1:19132",
            "fixture.example",
            "localhost.example:19132",
            "127.0.0.1.example",
            "127.0.0.1:19132@192.0.2.1:19132",
            "localhost:port",
            "localhost:65536",
        ] {
            assert!(parse(address).is_err(), "{address}");
            assert!(from_url(&format!("http://{address}")).is_err(), "{address}");
        }
        assert!(from_url("127.0.0.1:19132").is_err());
    }
}
