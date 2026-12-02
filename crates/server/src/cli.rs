use clap::{Args, Parser, Subcommand, ValueEnum};

/// Self-hosted campaign wiki server.
///
/// Configuration comes from environment variables: DATA_DIR, BIND_ADDR, PUBLIC_URL, MAX_UPLOAD_MB,
/// MAX_MAP_UPLOAD_MB, SESSION_TTL_DAYS, TRUSTED_PROXIES, LOG_FORMAT, RUST_LOG and UPDATE_CHECK
/// (off, manual or daily: whether the server may ask GitHub for a newer release).
#[derive(Debug, Parser)]
#[command(version, about, long_about = None)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Run the web server (the default when no command is given).
    Serve,
    /// Apply pending database migrations and exit.
    Migrate,
    /// Create an account. Passwords are read from stdin (--password-stdin) or prompted for.
    CreateUser(CreateUserArgs),
    /// Reset an account's password: print a one-time reset link, or set a new password directly
    /// with --password-stdin. Either way the account's sessions end.
    ResetPassword(ResetPasswordArgs),
    /// Rebuild every viewer's search index and "what's new" state from scratch.
    Reindex,
    /// Write a backup: one tar archive with a snapshot of the database and every stored image and
    /// map file. Safe while the server runs.
    Backup(BackupArgs),
    /// Restore a backup into an empty data directory (DATA_DIR). Everyone signs in again afterwards,
    /// and invite and password-reset links from before the backup no longer work.
    Restore(RestoreArgs),
    /// Exit successfully if a local server answers its health endpoint (used by the container HEALTHCHECK).
    #[command(hide = true)]
    Healthcheck,
    /// Print the OpenAPI document as JSON (used to generate the web client).
    #[command(hide = true)]
    Openapi,
    /// Print the page kinds' metadata as JSON (used to generate the web app's kind registry).
    #[command(hide = true)]
    KindsMeta,
    /// Migrate and read a copy of the database, and print the result as one JSON line (run by an
    /// update on the release it is about to start).
    #[command(hide = true)]
    Preflight(PreflightArgs),
    /// Fill an empty instance with a demo campaign and demo accounts (development builds only).
    /// Prints one-time sign-in links, or gives every account the password from stdin.
    #[cfg(feature = "dev-tools")]
    SeedDemo(SeedDemoArgs),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum RoleArg {
    Dm,
    Player,
}

#[derive(Debug, Args)]
pub struct CreateUserArgs {
    /// Login name: 3–32 characters, letters a–z, digits, '.', '_' or '-'.
    #[arg(long)]
    pub username: String,
    /// Name shown to others (defaults to the username).
    #[arg(long)]
    pub display_name: Option<String>,
    #[arg(long, value_enum, default_value_t = RoleArg::Player)]
    pub role: RoleArg,
    /// Read the password from the first line of standard input instead of prompting.
    #[arg(long)]
    pub password_stdin: bool,
}

#[cfg(feature = "dev-tools")]
#[derive(Debug, Args)]
pub struct SeedDemoArgs {
    /// Give every demo account the password on the first line of standard input.
    #[arg(long)]
    pub password_stdin: bool,
    /// Seed the large world for the performance check instead: 5,000 pages, 10 players and 3 maps
    /// with 500 pins and 40 areas each.
    #[arg(long)]
    pub perf: bool,
}

#[derive(Debug, Args)]
pub struct BackupArgs {
    /// Where to write the archive; `-` writes it to standard output. Defaults to a new file in
    /// DATA_DIR/backups.
    #[arg(long, short)]
    pub output: Option<std::path::PathBuf>,
}

#[derive(Debug, Args)]
pub struct PreflightArgs {
    /// The database file to migrate and read: a copy, since it is changed in place.
    #[arg(long)]
    pub database: std::path::PathBuf,
}

#[derive(Debug, Args)]
pub struct RestoreArgs {
    /// The backup archive to restore.
    pub archive: std::path::PathBuf,
}

#[derive(Debug, Args)]
pub struct ResetPasswordArgs {
    #[arg(long)]
    pub username: String,
    /// Set the new password from the first line of standard input instead of printing a link.
    #[arg(long)]
    pub password_stdin: bool,
}
