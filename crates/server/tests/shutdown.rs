//! Stopping the server (`commands::serve_until`): requests in flight get the drain time to finish,
//! and no more. The last tests stop the real binary with SIGTERM, as `docker stop` does.

#![allow(clippy::unwrap_used)]

mod common;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use common::{ORIGIN, PASSWORD, TestApp};
use loreforge_server::app::build_router;
use loreforge_server::commands::{Drain, serve_until};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

struct Server {
    addr: SocketAddr,
    stop: oneshot::Sender<()>,
    run: JoinHandle<std::io::Result<Drain>>,
}

async fn start(app: &TestApp, drain: Duration) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let router = build_router(app.state.clone());
    let run = tokio::spawn(serve_until(
        listener,
        router,
        async {
            let _ = stopped.await;
        },
        drain,
    ));
    Server { addr, stop, run }
}

/// Signs in over a real connection and returns the response's status line.
async fn sign_in(addr: SocketAddr, username: &str) -> String {
    let body = json!({ "username": username, "password": PASSWORD }).to_string();
    let request = format!(
        "POST /api/v1/auth/login HTTP/1.1\r\nHost: localhost:8080\r\nOrigin: {ORIGIN}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).await.unwrap();
    response.lines().next().unwrap_or_default().to_owned()
}

/// Starts a sign-in that waits mid-request: every password hashing slot is taken until the
/// returned permit is dropped.
async fn sign_in_held(
    app: &TestApp,
    addr: SocketAddr,
) -> (tokio::sync::OwnedSemaphorePermit, JoinHandle<String>) {
    let held = app.state.passwords.hold().await.unwrap();
    let login = tokio::spawn(sign_in(addr, "gamemaster"));
    tokio::time::timeout(Duration::from_secs(5), async {
        while app.state.passwords.queued() == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .unwrap();
    (held, login)
}

#[tokio::test]
async fn a_request_in_flight_finishes_before_the_server_stops() {
    let app = TestApp::new().await;
    app.setup_dm("gamemaster").await;
    let mut server = start(&app, Duration::from_secs(30)).await;
    let (held, login) = sign_in_held(&app, server.addr).await;

    server.stop.send(()).unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(300), &mut server.run)
            .await
            .is_err(),
        "the server waits for the sign-in"
    );
    assert!(
        TcpStream::connect(server.addr).await.is_err(),
        "a stopping server takes no new connections"
    );

    drop(held);
    assert_eq!(login.await.unwrap(), "HTTP/1.1 200 OK");
    let drained = tokio::time::timeout(Duration::from_secs(5), server.run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(drained, Drain::Finished);
}

#[tokio::test]
async fn the_server_stops_waiting_for_requests_when_the_drain_time_is_up() {
    let app = TestApp::new().await;
    app.setup_dm("gamemaster").await;
    let drain = Duration::from_millis(200);
    let server = start(&app, drain).await;
    let (held, _login) = sign_in_held(&app, server.addr).await;

    let stopped_at = Instant::now();
    server.stop.send(()).unwrap();
    let drained = tokio::time::timeout(Duration::from_secs(5), server.run)
        .await
        .expect("the drain time bounds the wait")
        .unwrap()
        .unwrap();
    assert_eq!(drained, Drain::TimedOut);
    assert!(stopped_at.elapsed() >= drain);
    drop(held);
}

#[tokio::test]
async fn an_idle_server_stops_at_once() {
    let app = TestApp::new().await;
    let server = start(&app, Duration::from_secs(30)).await;
    // A finished request leaves an idle connection behind; it doesn't hold up the stop.
    let mut idle = TcpStream::connect(server.addr).await.unwrap();
    idle.write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: localhost:8080\r\n\r\n")
        .await
        .unwrap();
    let mut head = [0_u8; 12];
    idle.read_exact(&mut head).await.unwrap();
    assert_eq!(&head, b"HTTP/1.1 200");

    server.stop.send(()).unwrap();
    let drained = tokio::time::timeout(Duration::from_secs(5), server.run)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(drained, Drain::Finished);
}

/// What the server logs when it stops waiting for requests in flight.
#[cfg(unix)]
const GAVE_UP: &str = "no longer waiting for them";

#[cfg(unix)]
#[test]
fn sigterm_stops_an_idle_server_at_once() {
    use std::io::{Read, Write};

    use common::process::Server;
    use loreforge_server::commands::DRAIN_TIMEOUT;

    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start(dir.path());
    // A finished request leaves an idle keep-alive connection open; it doesn't hold up the stop.
    let mut idle = std::net::TcpStream::connect(server.addr).unwrap();
    idle.write_all(b"GET /api/v1/health HTTP/1.1\r\nHost: localhost:8080\r\n\r\n")
        .unwrap();
    let mut head = [0_u8; 12];
    idle.read_exact(&mut head).unwrap();
    assert_eq!(&head, b"HTTP/1.1 200");

    server.terminate();
    let status = server
        .wait(DRAIN_TIMEOUT)
        .expect("an idle server stops well before the drain time is up");
    assert!(status.success(), "{status}");
    assert!(!server.log().contains(GAVE_UP));
    assert_lock_free(dir.path());
}

#[cfg(unix)]
#[test]
fn sigterm_stops_waiting_for_a_stuck_request_once_the_drain_time_is_up() {
    use std::io::{Read, Write};

    use common::process::{PUBLIC_URL, Server};
    use loreforge_server::commands::DRAIN_TIMEOUT;

    let dir = tempfile::tempdir().unwrap();
    let mut server = Server::start(dir.path());
    // A sign-in whose body never comes. With `Expect: 100-continue` the server answers once the
    // handler reads the body, so the request is surely in flight when the signal arrives.
    let mut stuck = std::net::TcpStream::connect(server.addr).unwrap();
    write!(
        stuck,
        "POST /api/v1/auth/login HTTP/1.1\r\nHost: 127.0.0.1:8080\r\nOrigin: {PUBLIC_URL}\r\n\
         Content-Type: application/json\r\nContent-Length: 100\r\nExpect: 100-continue\r\n\r\n"
    )
    .unwrap();
    let mut head = [0_u8; 25];
    stuck.read_exact(&mut head).unwrap();
    assert_eq!(&head, b"HTTP/1.1 100 Continue\r\n\r\n");

    let asked = Instant::now();
    server.terminate();
    // The drain, at most 5 s each for closing the database and for the runtime, and slack.
    let bound = DRAIN_TIMEOUT + Duration::from_secs(10 + 20);
    let status = server
        .wait(bound)
        .expect("the drain time bounds how long a stuck request holds up the stop");
    assert!(status.success(), "{status}");
    assert!(asked.elapsed() >= DRAIN_TIMEOUT, "{:?}", asked.elapsed());
    let log = server.log();
    assert!(log.contains(GAVE_UP), "{log}");
    assert_lock_free(dir.path());
}

/// The stopped server let go of its data directory: the next one may start.
#[cfg(unix)]
fn assert_lock_free(data_dir: &std::path::Path) {
    use loreforge_server::serve_lock::{self, Acquired};

    match serve_lock::acquire(data_dir) {
        Ok(Acquired::Locked(lock)) => drop(lock),
        other => panic!("the data directory is still locked: {other:?}"),
    }
}
