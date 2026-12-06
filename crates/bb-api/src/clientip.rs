//! The client's network address behind trusted reverse proxies, and the
//! address key used for rate limiting (`abuse-protection.md`, "Client
//! identity"): the full IPv4 address, or the /64 prefix of an IPv6 address.
//!
//! Raw addresses are never logged and never stored.

use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request};

/// The address of the directly connected peer, from axum's `ConnectInfo`.
pub fn peer_ip<B>(req: &Request<B>) -> Option<IpAddr> {
    req.extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip())
}

fn parse_forwarded_entry(entry: &str) -> Option<IpAddr> {
    let e = entry.trim();
    if e.is_empty() {
        return None;
    }
    if let Ok(ip) = e.parse::<IpAddr>() {
        return Some(ip);
    }
    // "1.2.3.4:5678" or "[2001:db8::1]:5678"
    if let Ok(sa) = e.parse::<SocketAddr>() {
        return Some(sa.ip());
    }
    e.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(|inner| inner.parse::<IpAddr>().ok())
}

/// The client address. With `trusted_proxies = 0` this is the peer and
/// `X-Forwarded-For` is ignored. With `n` trusted proxies in front, each of
/// them appended the address it saw, so the client is the `n`-th entry from
/// the right; anything further left was supplied by the client and is not
/// believed. A missing or short header falls back to the peer.
#[must_use]
pub fn client_ip(headers: &HeaderMap, peer: Option<IpAddr>, trusted_proxies: u8) -> Option<IpAddr> {
    let n = usize::from(trusted_proxies);
    if n == 0 {
        return peer.map(normalise);
    }
    let mut entries: Vec<&str> = Vec::new();
    for value in headers.get_all("x-forwarded-for") {
        if let Ok(text) = value.to_str() {
            entries.extend(text.split(',').map(str::trim).filter(|p| !p.is_empty()));
        }
    }
    let forwarded = entries
        .len()
        .checked_sub(n)
        .and_then(|idx| entries.get(idx))
        .and_then(|entry| parse_forwarded_entry(entry));
    forwarded.or(peer).map(normalise)
}

/// Maps an IPv4-mapped IPv6 address to its IPv4 form.
fn normalise(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        v4 @ IpAddr::V4(_) => v4,
    }
}

/// The rate-limit key of an address: IPv4 in full, IPv6 as its /64.
#[must_use]
pub fn address_key(ip: Option<IpAddr>) -> String {
    match ip.map(normalise) {
        Some(IpAddr::V4(v4)) => format!("4:{v4}"),
        Some(IpAddr::V6(v6)) => {
            let s = v6.segments();
            let prefix = Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0);
            format!("6:{prefix}/64")
        }
        None => "unknown".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[allow(clippy::unnecessary_wraps)] // matches client_ip's return type
    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().unwrap())
    }

    fn xff(values: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in values {
            h.append("x-forwarded-for", HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn spoofed_header_from_a_non_proxy_peer_is_ignored() {
        let h = xff(&["6.6.6.6"]);
        assert_eq!(client_ip(&h, ip("203.0.113.9"), 0), ip("203.0.113.9"));
    }

    #[test]
    fn one_proxy_takes_the_rightmost_entry() {
        let h = xff(&["6.6.6.6, 198.51.100.7"]);
        assert_eq!(client_ip(&h, ip("10.0.0.2"), 1), ip("198.51.100.7"));
        let h = xff(&["6.6.6.6", "198.51.100.7"]);
        assert_eq!(client_ip(&h, ip("10.0.0.2"), 1), ip("198.51.100.7"));
    }

    #[test]
    fn two_proxies_take_the_second_from_the_right() {
        let h = xff(&["6.6.6.6, 198.51.100.7, 10.0.0.3"]);
        assert_eq!(client_ip(&h, ip("10.0.0.2"), 2), ip("198.51.100.7"));
    }

    #[test]
    fn missing_or_short_header_falls_back_to_the_peer() {
        assert_eq!(
            client_ip(&HeaderMap::new(), ip("10.0.0.2"), 1),
            ip("10.0.0.2")
        );
        let h = xff(&["198.51.100.7"]);
        assert_eq!(client_ip(&h, ip("10.0.0.2"), 2), ip("10.0.0.2"));
        let h = xff(&["not-an-address"]);
        assert_eq!(client_ip(&h, ip("10.0.0.2"), 1), ip("10.0.0.2"));
    }

    #[test]
    fn ipv6_addresses_in_one_64_share_a_key() {
        let a = address_key(ip("2001:db8:1:2:aaaa::1"));
        let b = address_key(ip("2001:db8:1:2:bbbb::2"));
        let c = address_key(ip("2001:db8:1:3::1"));
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn ipv4_keys_are_the_full_address_and_mapped_addresses_fold() {
        assert_eq!(address_key(ip("192.0.2.1")), "4:192.0.2.1");
        assert_ne!(address_key(ip("192.0.2.1")), address_key(ip("192.0.2.2")));
        assert_eq!(address_key(ip("::ffff:192.0.2.1")), "4:192.0.2.1");
        assert_eq!(address_key(None), "unknown");
    }

    #[test]
    fn forwarded_entries_with_ports_parse() {
        assert_eq!(
            parse_forwarded_entry("198.51.100.7:4711"),
            ip("198.51.100.7")
        );
        assert_eq!(
            parse_forwarded_entry("[2001:db8::1]:4711"),
            ip("2001:db8::1")
        );
        assert_eq!(parse_forwarded_entry("[2001:db8::1]"), ip("2001:db8::1"));
        assert_eq!(parse_forwarded_entry(""), None);
    }
}
