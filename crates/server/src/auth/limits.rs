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
use uuid::Uuid;

use crate::app::AppState;
use crate::http::ApiError;

#[derive(Debug, Clone, Copy)]
pub struct RateLimitConfig {
    pub per_ip: Quota,
    pub per_account: Quota,
    /// Requests to the MCP endpoint per agent token (ADR-144).
    pub per_token: Quota,
    /// Requests to the MCP endpoint per token owner, over all their tokens (ADR-144): minting more
    /// tokens must not multiply the allowance.
    pub per_token_owner: Quota,
    /// Failed agent-token authentications per client address. A bucket of its own, so an agent
    /// retrying a revoked token can't lock the people on its network out of signing in.
    pub per_ip_agent: Quota,
    /// Messages and new conversations in the assistant chat per account (ADR-149). Keyed on the
    /// signed-in account, never on the player a DM views as.
    pub per_chat: Quota,
    /// Client registrations per client address (ADR-151).
    pub per_ip_oauth_register: Quota,
    /// Failed requests to the OAuth token endpoint per client address, and every revocation call.
    pub per_ip_oauth_token: Quota,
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
            // 120 agent requests per minute per token, in bursts of up to 60.
            per_token: Quota::per_minute(nonzero(120)).allow_burst(nonzero(60)),
            // 240 per minute per account over all its tokens, in bursts of up to 120.
            per_token_owner: Quota::per_minute(nonzero(240)).allow_burst(nonzero(120)),
            // As for sign-in: 30 failures per minute per address, in bursts of up to 10.
            per_ip_agent: Quota::per_minute(nonzero(30)).allow_burst(nonzero(10)),
            // 20 chat requests per minute per account, in bursts of up to 5.
            per_chat: Quota::per_minute(nonzero(20)).allow_burst(nonzero(5)),
            // 20 registrations per hour per address, in bursts of up to 10: the allowance is
            // generous because a hosted client's address may be shared by many groups.
            per_ip_oauth_register: Quota::per_hour(nonzero(20)).allow_burst(nonzero(10)),
            // 20 failed token requests per minute per address, in bursts of up to 20.
            per_ip_oauth_token: Quota::per_minute(nonzero(20)).allow_burst(nonzero(20)),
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
            per_token: quota,
            per_token_owner: quota,
            per_ip_agent: quota,
            per_chat: quota,
            per_ip_oauth_register: quota,
            per_ip_oauth_token: quota,
        }
    }
}

#[derive(Debug)]
pub struct RateLimits {
    per_ip: DefaultKeyedRateLimiter<IpNet>,
    per_account: DefaultKeyedRateLimiter<String>,
    per_token: DefaultKeyedRateLimiter<Uuid>,
    per_token_owner: DefaultKeyedRateLimiter<Uuid>,
    per_ip_agent: DefaultKeyedRateLimiter<IpNet>,
    per_chat: DefaultKeyedRateLimiter<Uuid>,
    per_ip_oauth_register: DefaultKeyedRateLimiter<IpNet>,
    per_ip_oauth_token: DefaultKeyedRateLimiter<IpNet>,
    clock: DefaultClock,
}

impl RateLimits {
    pub fn new(config: RateLimitConfig) -> Self {
        Self {
            per_ip: RateLimiter::keyed(config.per_ip),
            per_account: RateLimiter::keyed(config.per_account),
            per_token: RateLimiter::keyed(config.per_token),
            per_token_owner: RateLimiter::keyed(config.per_token_owner),
            per_ip_agent: RateLimiter::keyed(config.per_ip_agent),
            per_chat: RateLimiter::keyed(config.per_chat),
            per_ip_oauth_register: RateLimiter::keyed(config.per_ip_oauth_register),
            per_ip_oauth_token: RateLimiter::keyed(config.per_ip_oauth_token),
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

    /// One request of an agent token; 429 when the token is going too fast.
    /// The owner's shared allowance is checked as well, so many tokens do not add up to more.
    pub fn check_token(&self, token_id: Uuid, owner: Uuid) -> Result<(), ApiError> {
        self.per_token
            .check_key(&token_id)
            .and_then(|()| self.per_token_owner.check_key(&owner))
            .map_err(|not_until| ApiError::rate_limited(not_until.wait_time_from(self.clock.now()).as_secs()))
    }

    /// One failed agent-token authentication from `ip`; 429 when the address fails too often.
    pub fn check_agent_failure(&self, ip: IpAddr) -> Result<(), ApiError> {
        self.per_ip_agent
            .check_key(&client_key(ip))
            .map_err(|not_until| ApiError::rate_limited(not_until.wait_time_from(self.clock.now()).as_secs()))
    }

    /// One client registration from `ip`; 429 when the address registers too often.
    pub fn check_oauth_register(&self, ip: IpAddr) -> Result<(), ApiError> {
        self.per_ip_oauth_register
            .check_key(&client_key(ip))
            .map_err(|not_until| ApiError::rate_limited(not_until.wait_time_from(self.clock.now()).as_secs()))
    }

    /// One failed OAuth token request (or one revocation call) from `ip`; 429 when too many.
    pub fn check_oauth_token_failure(&self, ip: IpAddr) -> Result<(), ApiError> {
        self.per_ip_oauth_token
            .check_key(&client_key(ip))
            .map_err(|not_until| ApiError::rate_limited(not_until.wait_time_from(self.clock.now()).as_secs()))
    }

    /// One chat request of an account (a message or a new conversation); 429 when too fast.
    pub fn check_chat(&self, account: Uuid) -> Result<(), ApiError> {
        self.per_chat
            .check_key(&account)
            .map_err(|not_until| ApiError::rate_limited(not_until.wait_time_from(self.clock.now()).as_secs()))
    }

    /// Drops idle keys; called periodically so the maps cannot grow without bound.
    pub fn housekeeping(&self) {
        self.per_ip.retain_recent();
        self.per_account.retain_recent();
        self.per_token.retain_recent();
        self.per_token_owner.retain_recent();
        self.per_ip_agent.retain_recent();
        self.per_chat.retain_recent();
        self.per_ip_oauth_register.retain_recent();
        self.per_ip_oauth_token.retain_recent();
        self.per_ip.shrink_to_fit();
        self.per_account.shrink_to_fit();
        self.per_token.shrink_to_fit();
        self.per_token_owner.shrink_to_fit();
        self.per_ip_agent.shrink_to_fit();
        self.per_chat.shrink_to_fit();
        self.per_ip_oauth_register.shrink_to_fit();
        self.per_ip_oauth_token.shrink_to_fit();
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
/// and then the rightmost untrusted hop is used (the leftmost entries are client-controlled). A hop
/// that isn't an address (`unknown`, an obfuscated name) ends the scan at the last trusted address,
/// since everything left of it is the client's own words.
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
    // Right to left: later header lines, and later hops within a line, were added closer to us.
    let mut last_trusted = peer;
    for value in headers.get_all("x-forwarded-for").iter().rev() {
        let Ok(value) = value.to_str() else {
            return last_trusted;
        };
        for hop in value.rsplit(',') {
            match parse_hop(hop) {
                None => return last_trusted,
                Some(ip) if !is_trusted(&ip) => return ip,
                Some(ip) => last_trusted = ip,
            }
        }
    }
    peer
}

/// One `X-Forwarded-For` entry: an address, optionally with a port (`203.0.113.5:51234`,
/// `[2001:db8::1]:443`) or in brackets (`[2001:db8::1]`), as different proxies write it.
fn parse_hop(hop: &str) -> Option<IpAddr> {
    let hop = hop.trim();
    let ip = hop
        .parse::<IpAddr>()
        .ok()
        .or_else(|| hop.parse::<SocketAddr>().ok().map(|addr| addr.ip()))
        .or_else(|| hop.strip_prefix('[')?.strip_suffix(']')?.parse().ok())?;
    Some(ip.to_canonical())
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
    fn forwarded_hops_with_a_port_or_brackets_are_read() {
        let trusted: Vec<IpNet> = vec!["172.28.0.10/32".parse().expect("net")];
        let proxy = ip("172.28.0.10");
        // Some proxies append the client with its port, or bracket IPv6 addresses.
        for (header, client) in [
            ("6.6.6.6, 203.0.113.5:51234", "203.0.113.5"),
            ("6.6.6.6, [2001:db8::1]:443", "2001:db8::1"),
            ("6.6.6.6, [2001:db8::1]", "2001:db8::1"),
            ("6.6.6.6, 2001:db8::1", "2001:db8::1"),
            ("6.6.6.6, [::ffff:198.51.100.7]:8080", "198.51.100.7"),
        ] {
            assert_eq!(client_ip(proxy, &xff(header), &trusted), ip(client), "{header}");
        }
    }

    #[test]
    fn an_unreadable_forwarded_hop_stops_the_scan_at_the_last_trusted_address() {
        let trusted: Vec<IpNet> = vec![
            "172.28.0.10/32".parse().expect("net"),
            "10.1.2.3/32".parse().expect("net"),
        ];
        let proxy = ip("172.28.0.10");
        // The proxy didn't know the client: the entries left of it are the client's own words.
        for header in [
            "6.6.6.6, unknown",
            "6.6.6.6, _hidden",
            "6.6.6.6, ",
            "6.6.6.6, 1.2.3",
        ] {
            assert_eq!(client_ip(proxy, &xff(header), &trusted), proxy, "{header}");
        }
        // Behind a second trusted proxy, the scan stops at that proxy.
        assert_eq!(
            client_ip(proxy, &xff("6.6.6.6, unknown, 10.1.2.3"), &trusted),
            ip("10.1.2.3")
        );
        // A later header line is further right than an earlier one.
        let mut headers = xff("6.6.6.6");
        headers.append("x-forwarded-for", HeaderValue::from_static("unknown"));
        assert_eq!(client_ip(proxy, &headers, &trusted), proxy);
        let mut headers = xff("unknown");
        headers.append("x-forwarded-for", HeaderValue::from_static("203.0.113.5"));
        assert_eq!(client_ip(proxy, &headers, &trusted), ip("203.0.113.5"));
        // A value that isn't text counts as unreadable too.
        let mut headers = xff("6.6.6.6");
        headers.append(
            "x-forwarded-for",
            HeaderValue::from_bytes(b"\xff203.0.113.5").expect("header"),
        );
        assert_eq!(client_ip(proxy, &headers, &trusted), proxy);
    }

    #[test]
    fn per_ip_limit_blocks_after_the_burst() {
        let limits = RateLimits::new(RateLimitConfig {
            per_ip: Quota::per_hour(nonzero(1)).allow_burst(nonzero(2)),
            per_account: Quota::per_hour(nonzero(1)).allow_burst(nonzero(1)),
            ..RateLimitConfig::relaxed()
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
    fn failed_agent_tokens_leave_the_sign_in_allowance_alone() {
        let strict = Quota::per_hour(nonzero(1)).allow_burst(nonzero(1));
        let limits = RateLimits::new(RateLimitConfig {
            per_ip: strict,
            per_ip_agent: strict,
            ..RateLimitConfig::relaxed()
        });
        let client = ip("198.51.100.1");
        assert!(limits.check_agent_failure(client).is_ok());
        assert!(limits.check_agent_failure(client).is_err(), "limited");
        // Sign-in from the same address still has its whole allowance, and the other way round.
        assert!(limits.check_ip(client).is_ok());
        assert!(limits.check_agent_failure(ip("198.51.100.2")).is_ok());
        assert!(limits.check_ip(ip("198.51.100.2")).is_ok());
    }

    #[test]
    fn ipv6_clients_are_keyed_by_their_64() {
        let limits = RateLimits::new(RateLimitConfig {
            per_ip: Quota::per_hour(nonzero(1)).allow_burst(nonzero(1)),
            per_account: Quota::per_hour(nonzero(1)).allow_burst(nonzero(1)),
            ..RateLimitConfig::relaxed()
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
            ..RateLimitConfig::relaxed()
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
