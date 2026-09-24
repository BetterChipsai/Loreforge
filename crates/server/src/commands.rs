//! Implementations of the CLI subcommands.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use loreforge_domain::brand::brand;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

use crate::app::{AppState, build_router};
use crate::config::Config;
use crate::db::{Db, DbError};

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
    let state = AppState::new(config, db.clone(), shutdown.clone());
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

/// `loreforge migrate`: opening the database applies every pending migration.
pub async fn migrate(config: Config) -> Result<(), CommandError> {
    let db = Db::open(&config.database_path()).await?;
    db.close().await;
    tracing::info!(path = %config.database_path().display(), "database is up to date");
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
    fn wildcard_bind_addresses_map_to_loopback() {
        let v4: SocketAddr = "0.0.0.0:8080".parse().expect("valid");
        let v6: SocketAddr = "[::]:9000".parse().expect("valid");
        let specific: SocketAddr = "192.168.1.5:8080".parse().expect("valid");
        assert_eq!(local_target(v4), "127.0.0.1:8080".parse().expect("valid"));
        assert_eq!(local_target(v6), "[::1]:9000".parse().expect("valid"));
        assert_eq!(local_target(specific), specific);
    }
}
