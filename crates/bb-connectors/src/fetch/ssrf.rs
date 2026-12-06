//! SSRF guard (`fetch-layer.md`, "SSRF guard").
//!
//! URLs can originate from the public (tips) and from fetched pages. A
//! request to a loopback, private, link-local, CGNAT, multicast or metadata
//! address is refused, as is a redirect to one. For host names the check
//! runs inside the transport's DNS resolver, on the very addresses the
//! connection will use; for IP literals it runs here.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use url::{Host, Url};

fn v4_allowed(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    let cgnat = o[0] == 100 && (o[1] & 0xC0) == 64; // 100.64.0.0/10
    let this_net = o[0] == 0; // 0.0.0.0/8
    let ietf_protocol = o[0] == 192 && o[1] == 0 && o[2] == 0; // 192.0.0.0/24
    let benchmark = o[0] == 198 && (o[1] & 0xFE) == 18; // 198.18.0.0/15
    let reserved = o[0] >= 240; // 240.0.0.0/4, incl. broadcast
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local() // 169.254.0.0/16, incl. the metadata address
        || ip.is_multicast()
        || ip.is_unspecified()
        || ip.is_documentation()
        || cgnat
        || this_net
        || ietf_protocol
        || benchmark
        || reserved)
}

fn v6_allowed(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return v4_allowed(v4);
    }
    let seg = ip.segments();
    let unique_local = (seg[0] & 0xFE00) == 0xFC00; // fc00::/7
    let link_local = (seg[0] & 0xFFC0) == 0xFE80; // fe80::/10
    let site_local = (seg[0] & 0xFFC0) == 0xFEC0; // fec0::/10 (deprecated)
    let documentation = seg[0] == 0x2001 && seg[1] == 0x0DB8;
    // NAT64 (64:ff9b::/96) embeds an IPv4 address in the last 32 bits.
    if seg[0] == 0x0064 && seg[1] == 0xFF9B && seg[2..6].iter().all(|s| *s == 0) {
        let [a, b] = seg[6].to_be_bytes();
        let [c, d] = seg[7].to_be_bytes();
        return v4_allowed(Ipv4Addr::new(a, b, c, d));
    }
    !(ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || unique_local
        || link_local
        || site_local
        || documentation)
}

/// Whether an outbound connection to this address is allowed.
#[must_use]
pub fn ip_allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_allowed(v4),
        IpAddr::V6(v6) => v6_allowed(v6),
    }
}

/// Checks the host of a URL before any resolution: IP literals must be
/// public, and names that can only be internal are refused.
#[must_use]
#[allow(clippy::case_sensitive_file_extension_comparisons)] // host suffixes, already lower-case
pub fn host_allowed(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => v4_allowed(ip),
        Some(Host::Ipv6(ip)) => v6_allowed(ip),
        Some(Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            !(name == "localhost"
                || name.ends_with(".localhost")
                || name.ends_with(".local")
                || name.ends_with(".internal")
                || name.ends_with(".lan")
                || name.ends_with(".home.arpa")
                || !name.contains('.'))
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn refuses_internal_addresses() {
        for bad in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "::",
            "fc00::1",
            "fd12:3456::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
        ] {
            assert!(!ip_allowed(ip(bad)), "{bad} must be refused");
        }
    }

    #[test]
    fn allows_public_addresses() {
        for ok in [
            "93.184.216.34",
            "1.1.1.1",
            "100.63.255.255",
            "2606:4700::1111",
            "::ffff:93.184.216.34",
        ] {
            assert!(ip_allowed(ip(ok)), "{ok} must be allowed");
        }
    }

    #[test]
    fn host_checks() {
        let allowed = |u: &str| host_allowed(&Url::parse(u).unwrap());
        assert!(allowed("https://example.com/"));
        assert!(!allowed("https://localhost/"));
        assert!(!allowed("https://intranet/"));
        assert!(!allowed("https://printer.local/"));
        assert!(!allowed("https://127.0.0.1/"));
        assert!(!allowed("https://[::1]/"));
        assert!(!allowed("https://169.254.169.254/latest/meta-data/"));
        assert!(allowed("https://93.184.216.34/"));
    }
}
