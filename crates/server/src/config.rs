//! Runtime configuration from environment variables (SPEC §2). Invalid values fail fast at startup
//! with a message that names the variable.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use ipnet::IpNet;
use loreforge_domain::admin::UpdateCheckMode;
use tracing_subscriber::EnvFilter;
use url::Url;

/// The database file inside `DATA_DIR`. A fixed storage identifier: it must never follow the
/// product name, or a rename would silently start from an empty database.
pub const DATABASE_FILE: &str = "loreforge.db";

/// Every environment variable the server reads.
pub const ENV_VARS: &[&str] = &[
    "DATA_DIR",
    "BIND_ADDR",
    "PUBLIC_URL",
    "MAX_UPLOAD_MB",
    "MAX_MAP_UPLOAD_MB",
    "SESSION_TTL_DAYS",
    "TRUSTED_PROXIES",
    "LOG_FORMAT",
    "RUST_LOG",
    "UPDATE_CHECK",
];

/// The environment variables of optional modules compiled in (feature `rag`).
#[cfg(feature = "rag")]
const MODULE_ENV_VARS: &[&str] = crate::rag::config::ENV_VARS;
#[cfg(not(feature = "rag"))]
const MODULE_ENV_VARS: &[&str] = &[];

#[derive(Debug, Clone)]
pub struct Config {
    pub data_dir: PathBuf,
    pub bind_addr: SocketAddr,
    /// The externally visible URL, e.g. `https://wiki.example.com`. Used for links and the CSRF
    /// Origin check.
    pub public_url: Url,
    /// `public_url` serialized as an origin (`scheme://host[:port]`), compared against `Origin`.
    pub public_origin: String,
    pub max_upload_bytes: u64,
    pub max_map_upload_bytes: u64,
    pub session_ttl: Duration,
    /// Reverse proxies whose `X-Forwarded-For` header is trusted (ADR-029).
    pub trusted_proxies: Vec<IpNet>,
    pub log_format: LogFormat,
    /// Validated `RUST_LOG` directives (default `info`).
    pub log_filter: String,
    /// `UPDATE_CHECK`: whether and when the server asks GitHub for a newer release (ADR-139).
    pub update_check: UpdateCheckMode,
    /// The Sourcebooks module: `None` unless `RAG_URL` and `RAG_TOKEN` are set.
    #[cfg(feature = "rag")]
    pub rag: Option<crate::rag::config::RagSettings>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Pretty,
    Json,
}

#[derive(Debug, thiserror::Error)]
#[error("{var}: {problem}")]
pub struct ConfigError {
    pub var: &'static str,
    pub problem: String,
}

impl ConfigError {
    fn new(var: &'static str, problem: impl Into<String>) -> Self {
        Self {
            var,
            problem: problem.into(),
        }
    }
}

const MB: u64 = 1024 * 1024;

/// The data directory when `DATA_DIR` is unset.
const DEFAULT_DATA_DIR: &str = "./data";

/// The listen address when `BIND_ADDR` is unset: loopback. The container image sets 0.0.0.0:8080
/// explicitly (ADR-048).
const DEFAULT_BIND_ADDR: &str = "127.0.0.1:8080";

/// `BIND_ADDR` alone, for `loreforge healthcheck`. The probe reads no other variable, so a value
/// that only a newer version accepts (an installed update runs a newer binary than the image's)
/// can't fail the image binary's container health check.
pub fn bind_addr_from_env() -> Result<SocketAddr, ConfigError> {
    require_unicode("BIND_ADDR")?;
    bind_addr_from_lookup(|key| std::env::var(key).ok())
}

/// `BIND_ADDR` from any key lookup, with the same default and parsing as [`Config::from_lookup`].
pub fn bind_addr_from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<SocketAddr, ConfigError> {
    parse_bind_addr(present(get("BIND_ADDR")))
}

/// `DATA_DIR` alone, for the update launcher, which runs before the full configuration is read:
/// a newer version it starts may accept settings this one refuses.
pub fn data_dir_from_env() -> Result<PathBuf, ConfigError> {
    require_unicode("DATA_DIR")?;
    Ok(data_dir_from_lookup(|key| std::env::var(key).ok()))
}

/// `DATA_DIR` from any key lookup, with the same default as [`Config::from_lookup`].
pub fn data_dir_from_lookup(get: impl Fn(&str) -> Option<String>) -> PathBuf {
    PathBuf::from(present(get("DATA_DIR")).unwrap_or_else(|| DEFAULT_DATA_DIR.to_owned()))
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        for &name in ENV_VARS.iter().chain(MODULE_ENV_VARS) {
            require_unicode(name)?;
        }
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Builds the configuration from any key lookup (the environment in production, a map in tests).
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let var = |name: &str| present(get(name));

        let data_dir = data_dir_from_lookup(&get);
        let bind_addr = parse_bind_addr(var("BIND_ADDR"))?;

        let public_url =
            parse_public_url(&var("PUBLIC_URL").unwrap_or_else(|| "http://localhost:8080".to_owned()))?;
        let public_origin = public_url.origin().ascii_serialization();

        let max_upload_mb = parse_int("MAX_UPLOAD_MB", var("MAX_UPLOAD_MB"), 20, 1..=1024)?;
        let max_map_upload_mb = parse_int("MAX_MAP_UPLOAD_MB", var("MAX_MAP_UPLOAD_MB"), 200, 1..=4096)?;
        let session_ttl_days = parse_int("SESSION_TTL_DAYS", var("SESSION_TTL_DAYS"), 30, 1..=365)?;

        let trusted_proxies = match var("TRUSTED_PROXIES") {
            None => Vec::new(),
            Some(list) => list
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(parse_net)
                .collect::<Result<_, _>>()?,
        };

        let log_format = match var("LOG_FORMAT").as_deref() {
            None | Some("pretty") => LogFormat::Pretty,
            Some("json") => LogFormat::Json,
            Some(other) => {
                return Err(ConfigError::new(
                    "LOG_FORMAT",
                    format!("expected \"pretty\" or \"json\", got {other:?}"),
                ));
            }
        };

        let log_filter = var("RUST_LOG").unwrap_or_else(|| "info".to_owned());
        EnvFilter::try_new(&log_filter)
            .map_err(|err| ConfigError::new("RUST_LOG", format!("{err} (got {log_filter:?})")))?;

        let update_check = match var("UPDATE_CHECK") {
            None => UpdateCheckMode::default(),
            Some(raw) => UpdateCheckMode::parse(&raw).ok_or_else(|| {
                ConfigError::new(
                    "UPDATE_CHECK",
                    format!("expected \"off\", \"manual\" or \"daily\", got {raw:?}"),
                )
            })?,
        };

        Ok(Self {
            data_dir,
            bind_addr,
            public_url,
            public_origin,
            max_upload_bytes: max_upload_mb * MB,
            max_map_upload_bytes: max_map_upload_mb * MB,
            session_ttl: Duration::from_secs(session_ttl_days * 24 * 60 * 60),
            trusted_proxies,
            log_format,
            log_filter,
            update_check,
            #[cfg(feature = "rag")]
            rag: crate::rag::config::from_lookup(&var)?,
        })
    }

    pub fn uses_tls(&self) -> bool {
        self.public_url.scheme() == "https"
    }

    /// True when `PUBLIC_URL` points at this machine (localhost or a loopback address).
    pub fn is_loopback(&self) -> bool {
        match self.public_url.host() {
            Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        }
    }

    pub fn database_path(&self) -> PathBuf {
        self.data_dir.join(DATABASE_FILE)
    }
}

fn require_unicode(name: &'static str) -> Result<(), ConfigError> {
    match std::env::var(name) {
        Err(std::env::VarError::NotUnicode(_)) => Err(ConfigError::new(name, "must be valid UTF-8")),
        _ => Ok(()),
    }
}

/// A set variable's value without surrounding whitespace; blank counts as unset.
fn present(value: Option<String>) -> Option<String> {
    value
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn parse_bind_addr(raw: Option<String>) -> Result<SocketAddr, ConfigError> {
    let raw = raw.unwrap_or_else(|| DEFAULT_BIND_ADDR.to_owned());
    SocketAddr::from_str(&raw).map_err(|_| {
        ConfigError::new(
            "BIND_ADDR",
            format!("expected an address like 0.0.0.0:8080, got {raw:?}"),
        )
    })
}

fn parse_public_url(raw: &str) -> Result<Url, ConfigError> {
    let invalid = |problem: &str| ConfigError::new("PUBLIC_URL", format!("{problem} (got {raw:?})"));
    let url = Url::parse(raw).map_err(|_| invalid("expected a URL like https://wiki.example.com"))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid("must start with http:// or https://"));
    }
    if url.host().is_none() {
        return Err(invalid("must include a host name"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(invalid("must not contain credentials"));
    }
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return Err(invalid(
            "must be an origin without a path, e.g. https://wiki.example.com",
        ));
    }
    Ok(url)
}

fn parse_int(
    var: &'static str,
    raw: Option<String>,
    default: u64,
    range: std::ops::RangeInclusive<u64>,
) -> Result<u64, ConfigError> {
    let Some(raw) = raw else {
        return Ok(default);
    };
    let value: u64 = raw
        .parse()
        .map_err(|_| ConfigError::new(var, format!("expected a whole number, got {raw:?}")))?;
    if !range.contains(&value) {
        return Err(ConfigError::new(
            var,
            format!(
                "must be between {} and {}, got {value}",
                range.start(),
                range.end()
            ),
        ));
    }
    Ok(value)
}

fn parse_net(entry: &str) -> Result<IpNet, ConfigError> {
    if let Ok(net) = IpNet::from_str(entry) {
        return Ok(net);
    }
    IpAddr::from_str(entry).map(IpNet::from).map_err(|_| {
        ConfigError::new(
            "TRUSTED_PROXIES",
            format!("expected IP addresses or CIDR ranges separated by commas, got {entry:?}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Config::from_lookup(|key| map.get(key).cloned())
    }

    #[test]
    fn defaults() {
        let config = config(&[]).expect("defaults are valid");
        assert_eq!(config.data_dir, PathBuf::from("./data"));
        assert_eq!(config.bind_addr.to_string(), "127.0.0.1:8080");
        assert_eq!(config.log_filter, "info");
        assert!(config.database_path().ends_with(DATABASE_FILE));
        assert_eq!(config.public_origin, "http://localhost:8080");
        assert_eq!(config.max_upload_bytes, 20 * MB);
        assert_eq!(config.max_map_upload_bytes, 200 * MB);
        assert_eq!(config.session_ttl, Duration::from_secs(30 * 86_400));
        assert!(config.trusted_proxies.is_empty());
        assert_eq!(config.log_format, LogFormat::Pretty);
        assert_eq!(config.update_check, UpdateCheckMode::Manual);
        assert!(!config.uses_tls());
        assert!(config.is_loopback());
    }

    #[test]
    fn public_url_must_be_an_origin() {
        for bad in [
            "wiki.example.com",
            "ftp://wiki.example.com",
            "https://wiki.example.com/sub",
            "https://user:pw@wiki.example.com",
            "https://wiki.example.com/?q=1",
        ] {
            let err = config(&[("PUBLIC_URL", bad)]).expect_err(bad);
            assert_eq!(err.var, "PUBLIC_URL");
        }
        let ok = config(&[("PUBLIC_URL", "https://Wiki.Example.com:8443/")]).expect("valid");
        assert_eq!(ok.public_origin, "https://wiki.example.com:8443");
        assert!(ok.uses_tls());
        assert!(!ok.is_loopback());
    }

    #[test]
    fn numbers_are_validated() {
        assert_eq!(
            config(&[("MAX_UPLOAD_MB", "0")]).expect_err("zero").var,
            "MAX_UPLOAD_MB"
        );
        assert_eq!(
            config(&[("SESSION_TTL_DAYS", "abc")]).expect_err("nan").var,
            "SESSION_TTL_DAYS"
        );
        let ok = config(&[("MAX_MAP_UPLOAD_MB", "512")]).expect("valid");
        assert_eq!(ok.max_map_upload_bytes, 512 * MB);
    }

    #[test]
    fn trusted_proxies_accept_ips_and_cidrs() {
        let ok = config(&[("TRUSTED_PROXIES", "172.16.0.0/12, 10.0.0.5,::1")]).expect("valid");
        assert_eq!(ok.trusted_proxies.len(), 3);
        assert_eq!(
            config(&[("TRUSTED_PROXIES", "nope")]).expect_err("bad").var,
            "TRUSTED_PROXIES"
        );
    }

    #[test]
    fn rust_log_is_validated() {
        assert_eq!(
            config(&[("RUST_LOG", "info,loreforge_server=debug")])
                .expect("valid")
                .log_filter,
            "info,loreforge_server=debug"
        );
        assert_eq!(
            config(&[("RUST_LOG", "info,[[[")]).expect_err("invalid").var,
            "RUST_LOG"
        );
    }

    fn bind_addr(vars: &[(&str, &str)]) -> Result<SocketAddr, ConfigError> {
        let map: HashMap<&str, &str> = vars.iter().copied().collect();
        bind_addr_from_lookup(|key| map.get(key).map(|value| (*value).to_owned()))
    }

    #[test]
    fn bind_addr_alone_parses_like_the_full_configuration() {
        assert_eq!(
            bind_addr(&[]).expect("default"),
            config(&[]).expect("defaults").bind_addr
        );
        assert_eq!(
            bind_addr(&[("BIND_ADDR", " [::]:9000 ")]).expect("trimmed"),
            "[::]:9000".parse::<SocketAddr>().expect("valid")
        );
        assert_eq!(
            bind_addr(&[("BIND_ADDR", "  ")]).expect("blank is unset"),
            config(&[]).expect("defaults").bind_addr
        );
        let alone = bind_addr(&[("BIND_ADDR", "8080")]).expect_err("no host");
        let full = config(&[("BIND_ADDR", "8080")]).expect_err("no host");
        assert_eq!((alone.var, alone.problem), (full.var, full.problem));
    }

    #[test]
    fn data_dir_alone_reads_like_the_full_configuration() {
        let alone = |vars: &[(&str, &str)]| {
            let map: HashMap<&str, &str> = vars.iter().copied().collect();
            data_dir_from_lookup(|key| map.get(key).map(|value| (*value).to_owned()))
        };
        for vars in [
            &[][..],
            &[("DATA_DIR", "  ")],
            &[("DATA_DIR", " /srv/loreforge ")],
        ] {
            assert_eq!(alone(vars), config(vars).expect("valid").data_dir, "{vars:?}");
        }
        assert_eq!(
            alone(&[("DATA_DIR", " /srv/loreforge ")]),
            PathBuf::from("/srv/loreforge")
        );
    }

    #[test]
    fn update_check_is_validated() {
        for (value, mode) in [
            ("off", UpdateCheckMode::Off),
            ("manual", UpdateCheckMode::Manual),
            ("daily", UpdateCheckMode::Daily),
            (" daily ", UpdateCheckMode::Daily),
            ("  ", UpdateCheckMode::Manual),
        ] {
            assert_eq!(
                config(&[("UPDATE_CHECK", value)]).expect(value).update_check,
                mode,
                "{value:?}"
            );
        }
        for bad in ["Daily", "weekly", "on", "0", "manual,daily"] {
            let err = config(&[("UPDATE_CHECK", bad)]).expect_err(bad);
            assert_eq!(err.var, "UPDATE_CHECK");
            assert!(
                err.problem.contains("\"off\", \"manual\" or \"daily\""),
                "{}",
                err.problem
            );
        }
    }

    #[test]
    fn log_format_is_validated() {
        assert_eq!(
            config(&[("LOG_FORMAT", "json")]).expect("json").log_format,
            LogFormat::Json
        );
        assert_eq!(
            config(&[("LOG_FORMAT", "xml")]).expect_err("xml").var,
            "LOG_FORMAT"
        );
    }
}
