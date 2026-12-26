//! Keeps server-side fetches of user-supplied URLs away from the internal network.
//!
//! Every hop is checked twice over: IP literals in the URL (reqwest never sends
//! those to the DNS resolver) and the addresses a hostname resolves to. The
//! connection uses exactly the addresses that were checked, so a DNS answer
//! cannot change between the check and the connection.

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::{redirect, ClientBuilder, Url};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;

const MAX_REDIRECTS: usize = 6;
const BLOCKED: &str = "Este endereço não é permitido.";

/// Decides whether an address may be contacted. Production uses `is_public_ip`.
pub type IpPolicy = fn(IpAddr) -> bool;

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_v4(ip),
        IpAddr::V6(ip) => is_public_v6(ip),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0 // "this network"
        || a >= 224 // multicast, reserved and broadcast
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local() // includes cloud metadata, 169.254.169.254
        || ip.is_documentation()
        || (a == 100 && (64..128).contains(&b)) // carrier-grade NAT, Tailscale
        || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
        || (a == 192 && b == 88 && c == 99) // 6to4 relay
        || (a == 198 && (b == 18 || b == 19))) // benchmarking
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let embedded_v4 = || {
        let o = ip.octets();
        Ipv4Addr::new(o[12], o[13], o[14], o[15])
    };

    // IPv4-mapped (::ffff:0:0/96) and NAT64 (64:ff9b::/96) reach the inner IPv4
    if s[..6] == [0, 0, 0, 0, 0, 0xffff] || s[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
        return is_public_v4(embedded_v4());
    }

    // Only 2000::/3 is global unicast; this drops ::1, fc00::/7, fe80::/10, ff00::/8
    (s[0] & 0xe000) == 0x2000
        && !(s[0] == 0x2001 && s[1] < 0x0200) // protocol assignments, Teredo
        && !(s[0] == 0x2001 && s[1] == 0x0db8) // documentation
        && s[0] != 0x2002 // 6to4, embeds an IPv4
        && !(s[0] == 0x3fff && s[1] < 0x1000) // documentation
}

/// Checks the scheme and, when the host is an IP literal, the address itself.
/// Hostnames are checked at resolution time by `GuardedResolver`.
pub fn check_url(url: &Url, policy: IpPolicy) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("Use um link que comece com http:// ou https://.".to_string());
    }
    let host = url.host_str().ok_or_else(|| "Link inválido.".to_string())?;
    let literal = host.trim_start_matches('[').trim_end_matches(']');
    match literal.parse::<IpAddr>() {
        Ok(ip) if !policy(ip) => Err(BLOCKED.to_string()),
        _ => Ok(()),
    }
}

struct GuardedResolver {
    policy: IpPolicy,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let policy = self.policy;
        Box::pin(async move {
            let allowed: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|addr| policy(addr.ip()))
                .collect();
            if allowed.is_empty() {
                return Err(BLOCKED.into());
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

/// Client builder that applies `policy` to every connection, redirects included.
pub fn guarded_client_builder(policy: IpPolicy) -> ClientBuilder {
    reqwest::Client::builder()
        // A proxy would resolve hostnames itself, skipping the checks
        .no_proxy()
        .dns_resolver(Arc::new(GuardedResolver { policy }))
        .redirect(redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                return attempt.error("too many redirects");
            }
            match check_url(attempt.url(), policy) {
                Ok(()) => attempt.follow(),
                Err(e) => attempt.error(e),
            }
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_addresses() {
        for ip in [
            "0.0.0.0", "10.0.0.1", "100.64.0.1", "100.127.255.255", "127.0.0.1", "127.8.8.8",
            "169.254.169.254", "172.16.0.1", "172.31.255.255", "192.0.0.1", "192.168.1.1",
            "198.18.0.1", "224.0.0.1", "255.255.255.255", "::", "::1", "::127.0.0.1",
            "::ffff:127.0.0.1", "::ffff:192.168.0.1", "64:ff9b::a00:1", "fc00::1", "fd12::1",
            "fe80::1", "fec0::1", "ff02::1", "2001::1", "2001:db8::1", "2002:7f00:1::",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "{ip} should be refused");
        }
        for ip in [
            "1.1.1.1", "8.8.8.8", "100.63.255.255", "100.128.0.1", "172.15.0.1", "172.32.0.1",
            "192.167.0.1", "223.255.255.255", "::ffff:8.8.8.8", "64:ff9b::808:808",
            "2606:4700:4700::1111", "2001:4860:4860::8888", "2800:3f0:4001::1",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "{ip} should be allowed");
        }
    }

    #[test]
    fn checks_urls() {
        for url in [
            "http://127.0.0.1:8080/",
            "http://127.1/",
            "http://2130706433/",
            "http://0x7f000001/",
            "http://0177.0.0.1/",
            "http://127.0.0.1./",
            "http://user@10.0.0.1/",
            "http://[::1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://169.254.169.254/latest/meta-data/",
            "file:///etc/passwd",
            "ftp://example.com/",
        ] {
            let parsed = Url::parse(url).unwrap();
            assert!(check_url(&parsed, is_public_ip).is_err(), "{url} should be refused");
        }
        for url in [
            "https://www.mercadolivre.com.br/produto/p/MLB1",
            "https://loja.example.com:8443/item?id=1",
            "http://8.8.8.8/",
        ] {
            let parsed = Url::parse(url).unwrap();
            assert!(check_url(&parsed, is_public_ip).is_ok(), "{url} should be allowed");
        }
    }
}
