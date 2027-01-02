//! The real `loreforge` binary as a separate process, for what only `main` shows: how the server
//! stops on a signal, the version it reports, and the serve lock between processes.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How long a server process may take to start. Generous, because the rest of the suite runs at
/// the same time.
pub const PATIENCE: Duration = Duration::from_secs(60);

/// The `PUBLIC_URL` the processes run with, and so the `Origin` a write needs.
pub const PUBLIC_URL: &str = "http://127.0.0.1:8080";

/// The binary on `data_dir`, on a port of its own, logging plain text, with no stdin.
pub fn loreforge(data_dir: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_loreforge"));
    command
        .env("DATA_DIR", data_dir)
        .env("BIND_ADDR", "127.0.0.1:0")
        .env("PUBLIC_URL", PUBLIC_URL)
        .env("RUST_LOG", "info")
        .env("LOG_FORMAT", "pretty")
        .stdin(Stdio::null());
    // Nothing a launcher hands down, or a developer exported, reaches a test's process unasked.
    for inherited in [
        "LOREFORGE_DEV_VERSION",
        "LOREFORGE_DEV_UPDATE_KEY",
        "LOREFORGE_DEV_UPDATE_SOURCE",
        "LOREFORGE_DEV_CLOUD_URL",
        "LOREFORGE_DEV_DISCORD_URL",
        "LOREFORGE_DEV_LAUNCHER_VERSION",
        "UPDATE_CHECK",
        "LOREFORGE_LAUNCHED",
        "LOREFORGE_LAUNCHER",
        "LOREFORGE_LAUNCHER_FORMAT",
        "LOREFORGE_TRIAL",
    ] {
        command.env_remove(inherited);
    }
    command
}

/// `loreforge serve` on `data_dir`, its log (stdout) piped.
pub fn serve_command(data_dir: &Path) -> Command {
    let mut command = loreforge(data_dir);
    command.arg("serve").stdout(Stdio::piped());
    command
}

/// A server process, killed when dropped.
pub struct Server {
    child: Child,
    /// The address it listens on.
    pub addr: SocketAddr,
    lines: Receiver<String>,
    log: Vec<String>,
}

impl Server {
    /// Starts a server on `data_dir` and waits until it listens.
    pub fn start(data_dir: &Path) -> Self {
        Self::start_with(serve_command(data_dir))
    }

    /// Starts `command`, a [`serve_command`], and waits until it listens. A thread keeps reading
    /// its log, so the pipe never fills.
    pub fn start_with(mut command: Command) -> Self {
        let mut child = command.stderr(Stdio::inherit()).spawn().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = send.send(line);
            }
        });
        let mut log = Vec::new();
        let deadline = Instant::now() + PATIENCE;
        let addr = loop {
            match lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) => {
                    let addr = listening_addr(&line);
                    log.push(line);
                    if let Some(addr) = addr {
                        break addr;
                    }
                }
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let why = match err {
                        RecvTimeoutError::Timeout => format!("didn't listen within {PATIENCE:?}"),
                        RecvTimeoutError::Disconnected => "stopped before it listened".to_owned(),
                    };
                    panic!("the server {why}:\n{}", log.join("\n"));
                }
            }
        };
        Self {
            child,
            addr,
            lines,
            log,
        }
    }

    /// Sends SIGTERM, as `docker stop` does.
    #[cfg(unix)]
    pub fn terminate(&self) {
        let status = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(status.success(), "kill -TERM: {status}");
    }

    /// Waits up to `patience` for the process to exit.
    pub fn wait(&mut self, patience: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + patience;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            if Instant::now() > deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Everything the server logged so far, or all of it once it has exited.
    pub fn log(&mut self) -> String {
        let exited = self.child.try_wait().unwrap().is_some();
        loop {
            let next = if exited {
                // The pipe closes soon after the exit; until then the last lines may still come.
                self.lines.recv_timeout(Duration::from_secs(5)).ok()
            } else {
                self.lines.try_recv().ok()
            };
            match next {
                Some(line) => self.log.push(line),
                None => break,
            }
        }
        self.log.join("\n")
    }

    /// Ends the process at once, as a crash or `docker kill` would.
    pub fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The address in the server's `listening addr=…` line.
fn listening_addr(line: &str) -> Option<SocketAddr> {
    if !line.contains(" listening ") {
        return None;
    }
    let (_, rest) = line.split_once(" addr=")?;
    rest.split_whitespace().next()?.parse().ok()
}

/// `GET path` over a fresh connection. Returns the status line and the body.
pub fn get(addr: SocketAddr, path: &str) -> (String, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    let status = head.lines().next().unwrap_or_default().to_owned();
    (status, body.to_owned())
}
