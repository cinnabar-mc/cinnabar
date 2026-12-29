//! A loopback control surface for driving a developer build of the client: the wire
//! protocol, its token-authenticated server and controller, and the recording primitives.

pub mod camera;
pub mod client;
pub mod clock;
pub mod endpoint;
pub mod input;
pub mod protocol;
pub mod recorder;
pub mod server;
pub mod sidecar;
pub mod wav;

/// Names the endpoint file a client should publish; unset leaves the control server off.
pub const ENDPOINT_ENV: &str = "CINNABAR_DEVELOPER_CONTROL";
/// `WIDTHxHEIGHT` in physical pixels for the window, at scale factor 1.
pub const WINDOW_SIZE_ENV: &str = "CINNABAR_WINDOW_SIZE";
/// Optional scale factor for a sized developer surface, including Retina rendering tests.
pub const WINDOW_SCALE_ENV: &str = "CINNABAR_WINDOW_SCALE_FACTOR";
/// `1` creates the window hidden, for headless capture.
pub const HIDDEN_WINDOW_ENV: &str = "CINNABAR_HIDDEN_WINDOW";
/// Enables placeholder sign-in captures in a hidden developer client.
pub const SIGN_IN_FIXTURE_ENV: &str = "CINNABAR_SIGN_IN_FIXTURE";
/// Endpoint files live here under the install's `.local` data root.
pub const ENDPOINT_DIR: &str = "developer-control";

/// Parses `WIDTHxHEIGHT`.
pub fn parse_size(value: &str) -> Option<[u32; 2]> {
    let (width, height) = value.trim().split_once(['x', 'X'])?;
    let size = [width.parse().ok()?, height.parse().ok()?];
    valid_size(size).then_some(size)
}

/// Whether a window can take this physical size.
pub fn valid_size(size: [u32; 2]) -> bool {
    size.iter().all(|side| (16..=16_384).contains(side))
}

/// Whether a `host[:port]` address names this machine.
pub fn is_loopback(address: &str) -> bool {
    // A bare IPv6 address ends in what looks like a port.
    if address
        .parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
    {
        return true;
    }
    let host = match address.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => address,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    #[test]
    fn loopback_addresses_name_this_machine() {
        for address in [
            "127.0.0.1:19132",
            "127.0.0.1",
            "localhost:19132",
            "[::1]:19132",
            "[::1]",
            "::1",
        ] {
            assert!(super::is_loopback(address), "{address}");
        }
        for address in ["zeqa.net:19132", "10.0.0.2:19132", "2001:db8::1", "::2"] {
            assert!(!super::is_loopback(address), "{address}");
        }
    }

    #[test]
    fn sizes_parse_within_bounds() {
        assert_eq!(super::parse_size("1920x1080"), Some([1920, 1080]));
        assert_eq!(super::parse_size("0x1080"), None);
        assert_eq!(super::parse_size("1920"), None);
    }
}
