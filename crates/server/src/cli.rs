use clap::{Parser, Subcommand};

/// Self-hosted campaign wiki server.
///
/// Configuration comes from environment variables: DATA_DIR, BIND_ADDR, PUBLIC_URL, MAX_UPLOAD_MB,
/// MAX_MAP_UPLOAD_MB, SESSION_TTL_DAYS, TRUSTED_PROXIES, LOG_FORMAT and RUST_LOG.
#[derive(Debug, Parser)]
#[command(version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Clone, Copy, Subcommand)]
pub enum Command {
    /// Run the web server (the default when no command is given).
    Serve,
    /// Apply pending database migrations and exit.
    Migrate,
    /// Exit successfully if a local server answers its health endpoint (used by the container HEALTHCHECK).
    #[command(hide = true)]
    Healthcheck,
    /// Print the OpenAPI document as JSON (used to generate the web client).
    #[command(hide = true)]
    Openapi,
}
