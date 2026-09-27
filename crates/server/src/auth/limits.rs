//! Rate limits for the credential endpoints (SPEC §11, ADR-029): per client IP for login, setup,
//! invite acceptance and password reset, plus a per-(username, IP prefix) backoff for login that
//! slows guessing without letting anyone lock the DM out from their own network.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroU32;
use std::time::Duration;

use axum::extract::{ConnectInfo, FromRequestParts};
use axum::http::request::Parts;
use governor::clock::{Clock, DefaultClock};
use governor::{DefaultKeyedRateLimiter, Quota, RateLimiter};
use ipnet::IpNet;

use crate::app::AppState;
use crate::http::ApiError;

#[derive(Debug, Clone, Copy)]
pub struct RateLimitConfig {
    pub per_ip: Quota,
    pub per_account: Quota,
}

fn nonzero(n: u32) -> NonZeroU32 {
    NonZeroU32::new(n).unwrap_or(NonZeroU32::MIN)
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            // 30 attempts per minute per address, in bursts of up to 10.
            per_ip: Quota::per_minute(nonzero(30)).allow_burst(nonzero(10)),
            // 5 quick login attempts per account and network, then one per minute.
            per_account: Quota::with_period(Duration::from_secs(60))
                .unwrap_or_else(|| Quota::per_minute(nonzero(1)))
                .allow_burst(nonzero(5)),
        }
    }
}

impl RateLimitConfig {
    /// Effectively unlimited, for tests that exercise other behavior.
    pub fn relaxed() -> Self {
        let quota = Quota::per_second(nonzero(10_000)).allow_burst(nonzero(10_000));
        Self {
            per_ip: quota,
            per_account: quota,
        }
    }
}

#[derive(Debug)]
pub struct RateLimits {
    per_ip: DefaultKeyedRateLimiter<IpNet>,
    per_account: DefaultKeyedRateLimiter<String>,
    clock: DefaultClock,
}

impl RateLimits {
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            per_ip: RateLimiter::keyed(config.per_ip),
            per_account: RateLimiter::keyed(config.per_account),
            clock: DefaultClock::default(),
        }
    }

    pub fn check_ip(&self, ip: IpAddr) -> Result<(), ApiError> {
        self.per_ip
            .check_key(&client_key(ip))
            .map_err(|not_until| ApiError::rate_limited(not_until.wait_time_from(self.clock.now()).as_secs()))
    }

    pub fn check_account(&self, username: &str, ip: IpAddr) -> Result<(), ApiError> {
        let key = format!("{}|{}", username.to_ascii_lowercase(), network_prefix(ip));
        self.per_account
            .check_key(&key)
            .map_err(|not_until| ApiError::rate_limited(not_until.wait_time_from(self.clock.now()).as_secs()))
    }

    /// Drops idle keys; called periodically so the maps cannot grow without bound.
    pub fn housekeeping(&self) {
        self.per_ip.retain_recent();
        self.per_account.retain_recent();
        self.per_ip.shrink_to_fit();
        self.per_account.shrink_to_fit();
    }
}

/// /24 for IPv4, /64 for IPv6: one household or small network.
fn network_prefix(ip: IpAddr) -> IpNet {
    truncate(ip, 24, 64)
}

/// The per-client key: one IPv4 address, or one IPv6 /64 (a single subscriber usually controls a
/// whole /64, so per-address IPv6 keys would be free to rotate).
fn client_key(ip: IpAddr) -> IpNet {
    truncate(ip, 32, 64)
}

fn truncate(ip: IpAddr, v4_prefix: u8, v6_prefix: u8) -> IpNet {
    // IPv4 clients of a dual-stack socket arrive as `::ffff:a.b.c.d`; treat them as IPv4.
    let ip = ip.to_canonical();
    let prefix = if ip.is_ipv4() { v4_prefix } else { v6_prefix };
    IpNet::new(ip, prefix).map_or_else(|_| IpNet::from(ip), |net| net.trunc())
}

/// The client's address. Forwarding headers count only when the direct peer is a trusted proxy,
/// and then the rightmost untrusted hop is used (the leftmost entries are client-controlled).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let Some(ConnectInfo(peer)) = parts.extensions.get::<ConnectInfo<SocketAddr>>().copied() else {
            return Ok(Self(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
        };
        Ok(Self(client_ip(
            peer.ip(),
            &parts.headers,
            &state.config.trusted_proxies,
        )))
    }
}

pub fn client_ip(peer: IpAddr, headers: &axum::http::HeaderMap, trusted: &[IpNet]) -> IpAddr {
    // Canonical form first, so IPv4-mapped IPv6 addresses match IPv4 proxy ranges and keys.
    let peer = peer.to_canonical();
    let is_trusted = |ip: &IpAddr| trusted.iter().any(|net| net.contains(ip));
    if !is_trusted(&peer) {
        return peer;
    }
    let hops: Vec<IpAddr> = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|hop| hop.trim().parse::<IpAddr>().ok())
        .map(|hop| hop.to_canonical())
        .collect();
    hops.into_iter().rev().find(|ip| !is_trusted(ip)).unwrap_or(peer)
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue};

    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().expect("ip")
    }

    fn xff(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_str(value).expect("header"));
        headers
    }

    #[test]
    fn forwarded_headers_count_only_from_trusted_proxies() {
        let trusted: Vec<IpNet> = vec!["172.28.0.10/32".parse().expect("net")];
        // Untrusted peer: the header is ignored entirely.
        assert_eq!(
            client_ip(ip("203.0.113.9"), &xff("1.2.3.4"), &trusted),
            ip("203.0.113.9")
        );
        // Trusted proxy: the rightmost untrusted hop wins, spoofed leftmost entries are ignored.
        assert_eq!(
            client_ip(ip("172.28.0.10"), &xff("6.6.6.6, 198.51.100.7"), &trusted),
            ip("198.51.100.7")
        );
        // Trusted proxy without the header: the proxy itself.
        assert_eq!(
            client_ip(ip("172.28.0.10"), &HeaderMap::new(), &trusted),
            ip("172.28.0.10")
        );
    }

    #[test]
    fn per_ip_limit_blocks_after_the_burst() {
        let limits = RateLimits::new(RateLimitConfig {
            per_ip: Quota::per_hour(nonzero(1)).allow_burst(nonzero(2)),
            per_account: Quota::per_hour(nonzero(1)).allow_burst(nonzero(1)),
        });
        let client = ip("198.51.100.1");
        assert!(limits.check_ip(client).is_ok());
        assert!(limits.check_ip(client).is_ok());
        let err = limits.check_ip(client).expect_err("limited");
        assert_eq!(err.code(), "rate_limited");
        assert!(limits.check_ip(ip("198.51.100.2")).is_ok());

        assert!(limits.check_account("Mira", client).is_ok());
        assert!(
            limits.check_account("mira", ip("198.51.100.200")).is_err(),
            "same /24"
        );
        assert!(
            limits.check_account("mira", ip("192.0.2.1")).is_ok(),
            "other network"
        );
    }

    #[test]
    fn ipv6_clients_are_keyed_by_their_64() {
        let limits = RateLimits::new(RateLimitConfig {
            per_ip: Quota::per_hour(nonzero(1)).allow_burst(nonzero(1)),
            per_account: Quota::per_hour(nonzero(1)).allow_burst(nonzero(1)),
        });
        assert!(limits.check_ip(ip("2001:db8:1:2::1")).is_ok());
        assert!(limits.check_ip(ip("2001:db8:1:2::ffff")).is_err(), "same /64");
        assert!(limits.check_ip(ip("2001:db8:1:3::1")).is_ok(), "other /64");
    }

    #[test]
    fn ipv4_mapped_addresses_count_as_ipv4() {
        let limits = RateLimits::new(RateLimitConfig {
            per_ip: Quota::per_hour(nonzero(1)).allow_burst(nonzero(1)),
            per_account: Quota::per_hour(nonzero(1)).allow_burst(nonzero(1)),
        });
        assert!(limits.check_ip(ip("::ffff:198.51.100.1")).is_ok());
        assert!(limits.check_ip(ip("198.51.100.1")).is_err(), "the same client");
        assert!(
            limits.check_ip(ip("::ffff:198.51.100.2")).is_ok(),
            "a different IPv4 client"
        );
        // Mapped clients from different networks must not share one account bucket.
        assert!(
            limits
                .check_account("gamemaster", ip("::ffff:203.0.113.5"))
                .is_ok()
        );
        assert!(limits.check_account("gamemaster", ip("::ffff:192.0.2.5")).is_ok());

        let trusted: Vec<IpNet> = vec!["172.28.0.10/32".parse().expect("net")];
        assert_eq!(
            client_ip(ip("::ffff:172.28.0.10"), &xff("::ffff:198.51.100.7"), &trusted),
            ip("198.51.100.7")
        );
    }
}
