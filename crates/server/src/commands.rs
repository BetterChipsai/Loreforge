//! Implementations of the CLI subcommands.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use loreforge_domain::accounts::{DisplayName, Role, Username, validate_password};
use loreforge_domain::brand::brand;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use crate::app::{AppState, build_router};
use crate::auth::limits::RateLimitConfig;
use crate::auth::password::Passwords;
use crate::auth::tokens::Token;
use crate::backup::{self, BackupError};
use crate::cli::{BackupArgs, CreateUserArgs, ResetPasswordArgs, RestoreArgs, RoleArg};
use crate::clock::{DAY_MS, now_ms};
use crate::config::Config;
use crate::db::{Db, DbError};
use crate::http::ApiError;
use crate::repo::{resets, sessions, users};
use crate::services::accounts::{NewAccount, insert_account};

#[derive(Debug, thiserror::Error)]
pub enum CommandError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error("could not listen on {addr}: {source}")]
    Bind {
        addr: SocketAddr,
        #[source]
        source: std::io::Error,
    },
    #[error("server error: {0}")]
    Serve(#[source] std::io::Error),
    #[error("{0}")]
    Input(String),
    #[error("database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    #[error("file error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<ApiError> for CommandError {
    fn from(err: ApiError) -> Self {
        Self::Input(err.message().to_owned())
    }
}

impl From<loreforge_domain::accounts::AccountInputError> for CommandError {
    fn from(err: loreforge_domain::accounts::AccountInputError) -> Self {
        Self::Input(err.to_string())
    }
}

/// `loreforge serve`: runs the HTTP server until SIGTERM or Ctrl+C.
pub async fn serve(config: Config) -> Result<(), CommandError> {
    if !config.uses_tls() && !config.is_loopback() {
        tracing::warn!(
            public_url = %config.public_url,
            "PUBLIC_URL uses plain http on a non-local host: session cookies cannot be marked Secure. \
             Serve {} behind TLS (for example with the Caddy setup in the README).",
            brand().product_name
        );
    }

    let db = Db::open(&config.database_path()).await?;
    let shutdown = CancellationToken::new();
    let bind_addr = config.bind_addr;
    let public_url = config.public_url.clone();
    let public_origin = config.public_origin.clone();
    let state = AppState::with_rate_limits(config, db.clone(), shutdown.clone(), rate_limits());

    // First run (SPEC §3): only the logged link can create the first DM account.
    if users::count(&db.reader).await? == 0 {
        let token = state.setup.arm();
        tracing::warn!(
            "No accounts exist yet. Create the first DM account here: {public_origin}/setup#token={}",
            token.raw()
        );
    }
    // Uploads cut off by a crash or shutdown leave their spool files behind; none is in flight now.
    state.assets.clear_spool().await;
    crate::backup::clear_scratch(&state.config.data_dir).await;
    // Map images whose processing was cut off start again; files no image needs go.
    if let Err(err) = crate::maps::resume(&state).await {
        tracing::warn!(code = err.code(), "could not resume map image processing");
    }
    spawn_housekeeping(state.clone());
    let app = build_router(state);

    let listener = TcpListener::bind(bind_addr)
        .await
        .map_err(|source| CommandError::Bind {
            addr: bind_addr,
            source,
        })?;
    tracing::info!(addr = %bind_addr, url = %public_url, "listening");

    let signal = shutdown.clone();
    let result = axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            tracing::info!("shutting down");
            signal.cancel();
        })
        .await;

    shutdown.cancel();
    db.close().await;
    result.map_err(CommandError::Serve)
}

/// The credential rate limits. Builds with the `dev-tools` feature (dev and end-to-end tests, never
/// the release image) can relax them with `LOREFORGE_DEV_RELAXED_RATE_LIMITS=1`, because every
/// browser in an e2e run shares one address.
fn rate_limits() -> RateLimitConfig {
    #[cfg(feature = "dev-tools")]
    if std::env::var_os("LOREFORGE_DEV_RELAXED_RATE_LIMITS").is_some_and(|value| value == "1") {
        tracing::warn!("credential rate limits are relaxed (LOREFORGE_DEV_RELAXED_RATE_LIMITS=1)");
        return RateLimitConfig::relaxed();
    }
    RateLimitConfig::default()
}

/// Periodic cleanup: idle rate-limit keys every minute; expired sessions and trashed pages older
/// than 30 days every hour.
fn spawn_housekeeping(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        let mut ticks: u64 = 0;
        loop {
            tokio::select! {
                () = state.shutdown.cancelled() => break,
                _ = ticker.tick() => {}
            }
            state.limits.housekeeping();
            ticks += 1;
            if ticks % 60 == 1
                && let Ok(mut conn) = state.db.writer.acquire().await
            {
                match sessions::delete_expired(&mut conn, now_ms()).await {
                    Ok(removed) if removed > 0 => tracing::debug!(removed, "expired sessions removed"),
                    Ok(_) => {}
                    Err(err) => tracing::warn!(error = %err, "could not remove expired sessions"),
                }
            }
            if ticks % 60 == 1 {
                match crate::services::content::purge_expired_trash(&state.db, now_ms()).await {
                    Ok(purged) if purged > 0 => tracing::info!(purged, "expired pages purged from the trash"),
                    Ok(_) => {}
                    Err(err) => tracing::warn!(code = err.code(), "could not purge the trash"),
                }
            }
        }
    });
}

/// `loreforge create-user`: creates an account directly (e.g. the first DM on a headless server).
pub async fn create_user(config: Config, args: CreateUserArgs) -> Result<(), CommandError> {
    // Validate the names before asking for a password.
    Username::parse(&args.username)?;
    let password = read_password(args.password_stdin)?;
    let db = Db::open(&config.database_path()).await?;
    let result = create_account(&db, &args, password).await;
    db.close().await;
    println!("{}", result?);
    Ok(())
}

/// The work of `create-user`, on an open database. Returns the confirmation to print.
pub async fn create_account(
    db: &Db,
    args: &CreateUserArgs,
    password: String,
) -> Result<String, CommandError> {
    let username = Username::parse(&args.username)?;
    let display_name = DisplayName::parse(args.display_name.as_deref().unwrap_or(&args.username))?;
    let role = match args.role {
        RoleArg::Dm => Role::Dm,
        RoleArg::Player => Role::Player,
    };
    validate_password(&password)?;
    let password_hash = Passwords::new().hash(password).await?;

    let mut tx = db.write().await?;
    if role == Role::Player && users::count(&mut *tx).await? == 0 {
        // A player as the only account would leave nobody able to manage the instance, and the
        // setup link stops working once any account exists.
        return Err(CommandError::Input(
            "The first account must be a DM. Run the command again with --role dm.".to_owned(),
        ));
    }
    let user = insert_account(
        &mut tx,
        &NewAccount {
            username,
            display_name,
            role,
            password_hash,
        },
    )
    .await?;
    tx.commit().await?;
    Ok(format!(
        "Created the {} account \"{}\".",
        role.as_str(),
        user.username
    ))
}

/// `loreforge reset-password`: prints a one-time reset link, or sets the password from stdin.
pub async fn reset_password(config: Config, args: ResetPasswordArgs) -> Result<(), CommandError> {
    let username = Username::parse(&args.username)?;
    let password = if args.password_stdin {
        Some(read_password(true)?)
    } else {
        None
    };
    let db = Db::open(&config.database_path()).await?;
    let result = reset_account_password(&db, &config, &username, password).await;
    db.close().await;
    println!("{}", result?);
    Ok(())
}

/// The work of `reset-password`, on an open database: sets `new_password` directly, or creates a
/// one-time reset link when it is `None`. Returns the text to print.
pub async fn reset_account_password(
    db: &Db,
    config: &Config,
    username: &Username,
    new_password: Option<String>,
) -> Result<String, CommandError> {
    let user = users::find_by_username(&db.reader, username.as_str())
        .await?
        .ok_or_else(|| {
            CommandError::Input(format!("There is no account named \"{}\".", username.as_str()))
        })?;
    let now = now_ms();

    if let Some(password) = new_password {
        validate_password(&password)?;
        let password_hash = Passwords::new().hash(password).await?;
        let mut tx = db.write().await?;
        users::set_password(&mut tx, user.id, &password_hash, now).await?;
        resets::invalidate_for_user(&mut tx, user.id, now).await?;
        sessions::delete_for_user(&mut tx, user.id).await?;
        tx.commit().await?;
        return Ok(format!(
            "Password changed for \"{}\"; all of their sessions have ended.",
            user.username
        ));
    }

    if !user.active {
        // Reset links only work for active accounts (the web API refuses the same case).
        return Err(CommandError::Input(format!(
            "The account \"{}\" is deactivated. Reactivate it first, then create a reset link.",
            user.username
        )));
    }
    let token = Token::generate();
    let mut tx = db.write().await?;
    resets::invalidate_for_user(&mut tx, user.id, now).await?;
    resets::insert(&mut tx, &token.hash(), user.id, None, now, now + DAY_MS).await?;
    tx.commit().await?;
    Ok(format!(
        "One-time reset link for \"{}\" (valid for 24 hours):\n{}/reset-password#token={}",
        user.username,
        config.public_origin,
        token.raw()
    ))
}

/// A password read as one line of stdin: without its line ending, and without the byte-order mark
/// Windows PowerShell puts in front of text piped to a program.
fn stdin_password(line: &str) -> String {
    line.strip_prefix('\u{feff}')
        .unwrap_or(line)
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

/// Reads a password from the first line of stdin, or prompts twice without echo.
pub(crate) fn read_password(from_stdin: bool) -> Result<String, CommandError> {
    if from_stdin {
        let mut line = String::new();
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|err| CommandError::Input(format!("could not read the password from stdin: {err}")))?;
        return Ok(stdin_password(&line));
    }
    let first = rpassword::prompt_password("New password: ")
        .map_err(|err| CommandError::Input(format!("could not read the password: {err}")))?;
    let second = rpassword::prompt_password("Repeat the password: ")
        .map_err(|err| CommandError::Input(format!("could not read the password: {err}")))?;
    if first != second {
        return Err(CommandError::Input("The passwords do not match.".to_owned()));
    }
    Ok(first)
}

/// `loreforge migrate`: opening the database applies every pending migration.
pub async fn migrate(config: Config) -> Result<(), CommandError> {
    let db = Db::open(&config.database_path()).await?;
    db.close().await;
    tracing::info!(path = %config.database_path().display(), "database is up to date");
    Ok(())
}

/// `loreforge reindex`: rebuilds every viewer's search index and page state from their projections
/// (SPEC §7). Safe while the server runs: each step is a short write transaction, and search only
/// misses pages until their step is done.
pub async fn reindex(config: Config) -> Result<(), CommandError> {
    let db = Db::open(&config.database_path()).await?;
    let pages = crate::services::derive::reindex(&db, now_ms).await?;
    db.close().await;
    println!("Reindexed {pages} page(s) for every viewer.");
    Ok(())
}

/// `loreforge backup`: writes a backup archive to a new file in DATA_DIR/backups, to `--output`,
/// or to stdout (`--output -`). Safe while the server runs (ADR-128).
pub async fn backup(config: Config, args: BackupArgs) -> Result<(), CommandError> {
    let db = Db::open(&config.database_path()).await?;
    let result = write_backup(&db, &config, args.output).await;
    db.close().await;
    eprintln!("{}", result?);
    Ok(())
}

async fn write_backup(
    db: &Db,
    config: &Config,
    output: Option<std::path::PathBuf>,
) -> Result<String, CommandError> {
    let data_dir = &config.data_dir;
    let failed = |err: BackupError| CommandError::Input(format!("The backup failed: {err}"));
    if output.as_deref() == Some(std::path::Path::new("-")) {
        let file = tempfile::tempfile_in(data_dir)?;
        let (mut file, manifest) = backup::create(db, data_dir, file).await.map_err(failed)?;
        let mut stdout = std::io::stdout().lock();
        std::io::copy(&mut file, &mut stdout)?;
        std::io::Write::flush(&mut stdout)?;
        return Ok(format!(
            "Backup written to standard output ({}).",
            backup::file_name(&manifest)
        ));
    }
    let (dir, chosen) = match output {
        Some(path) => {
            let dir = match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
                _ => std::path::PathBuf::from("."),
            };
            (dir, Some(path))
        }
        None => (data_dir.join("backups"), None),
    };
    std::fs::create_dir_all(&dir)?;
    let partial = tempfile::Builder::new()
        .prefix(".backup-")
        .suffix(".partial")
        .tempfile_in(&dir)?;
    let (written, manifest) = backup::create(db, data_dir, partial.as_file().try_clone()?)
        .await
        .map_err(failed)?;
    drop(written);
    let target = chosen.unwrap_or_else(|| dir.join(backup::file_name(&manifest)));
    partial.persist_noclobber(&target).map_err(|err| {
        CommandError::Input(format!(
            "Could not save the backup as {}: {}",
            target.display(),
            err.error
        ))
    })?;
    Ok(format!("Backup written to {}", target.display()))
}

/// `loreforge restore <archive>`: unpacks a backup into an empty DATA_DIR (ADR-128).
pub async fn restore(config: Config, args: RestoreArgs) -> Result<(), CommandError> {
    let manifest = backup::restore(&args.archive, &config.data_dir)
        .await
        .map_err(|err| CommandError::Input(format!("The restore failed: {err}")))?;
    let made = crate::clock::datetime(manifest.created_at)
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default();
    println!(
        "Restored the backup made {made} by version {} into {}. Start the server as usual; everyone signs in again. Invite and password reset links from before the backup no longer work, so create new ones if you need them.",
        manifest.version,
        config.data_dir.display()
    );
    Ok(())
}

/// `loreforge healthcheck`: a dependency-free HTTP probe of `/api/v1/health` on the local server.
pub async fn healthcheck(config: &Config) -> bool {
    let target = local_target(config.bind_addr);
    let probe = async {
        let mut stream = TcpStream::connect(target).await.ok()?;
        let request = format!(
            "GET /api/v1/health HTTP/1.1\r\nHost: {target}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.ok()?;
        let mut head = [0_u8; 16];
        stream.read_exact(&mut head).await.ok()?;
        Some(head.starts_with(b"HTTP/1.1 200") || head.starts_with(b"HTTP/1.0 200"))
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(3), probe).await,
        Ok(Some(true))
    )
}

/// Maps a wildcard bind address to the matching loopback address.
pub(crate) fn local_target(bind: SocketAddr) -> SocketAddr {
    match bind {
        SocketAddr::V4(addr) if addr.ip().is_unspecified() => {
            SocketAddr::from((Ipv4Addr::LOCALHOST, addr.port()))
        }
        SocketAddr::V6(addr) if addr.ip().is_unspecified() => {
            SocketAddr::from((Ipv6Addr::LOCALHOST, addr.port()))
        }
        other => other,
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piped_password_loses_its_line_ending_and_a_byte_order_mark() {
        assert_eq!(stdin_password("\u{feff}secret pass\r\n"), "secret pass");
        assert_eq!(stdin_password("secret pass\n"), "secret pass");
        assert_eq!(stdin_password("  spaced  \n"), "  spaced  ");
    }

    #[test]
    fn wildcard_bind_addresses_map_to_loopback() {
        let v4: SocketAddr = "0.0.0.0:8080".parse().expect("valid");
        let v6: SocketAddr = "[::]:9000".parse().expect("valid");
        let specific: SocketAddr = "192.168.1.5:8080".parse().expect("valid");
        assert_eq!(local_target(v4), "127.0.0.1:8080".parse().expect("valid"));
        assert_eq!(local_target(v6), "[::1]:9000".parse().expect("valid"));
        assert_eq!(local_target(specific), specific);
    }
}
