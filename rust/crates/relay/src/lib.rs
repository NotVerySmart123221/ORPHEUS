//! Pure-Rust Overwatch 1.74.0.0.104319 plaintext WFD transport relay and Hero
//! Gallery NPC preview/roster extension (`owwfd_relay.dll`).
//!
//! `unsafe` is strictly denied crate-wide except inside the `DisplayBuilder`
//! native pointer tree walker in [`gallery_policy`] and the Windows DLL/Win32
//! hook boundary in `win_relay`.

pub mod gallery_patch;
pub mod gallery_policy;

#[cfg(windows)]
#[allow(unsafe_code)]
mod win_relay;

/// Parse an IPv4 dotted-quad string (e.g. `"127.0.0.1"` or `"192.168.1.50"`)
/// into host-byte-order `u32` (matching `0x7F00_0001` for `127.0.0.1`).
pub fn parse_ipv4_host_order(text: &str) -> Option<u32> {
    let trimmed = text.trim();
    let mut parts = trimmed.split('.');
    let a: u8 = parts.next()?.parse().ok()?;
    let b: u8 = parts.next()?.parse().ok()?;
    let c: u8 = parts.next()?.parse().ok()?;
    let d: u8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(u32::from_be_bytes([a, b, c, d]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ipv4_host_order() {
        assert_eq!(parse_ipv4_host_order("127.0.0.1"), Some(0x7F00_0001));
        assert_eq!(parse_ipv4_host_order("192.168.1.50"), Some(0xC0A8_0132));
        assert_eq!(parse_ipv4_host_order(" 10.0.0.2 "), Some(0x0A00_0002));
        assert_eq!(parse_ipv4_host_order("localhost"), None);
        assert_eq!(parse_ipv4_host_order("127.0.0.1.2"), None);
    }
}
