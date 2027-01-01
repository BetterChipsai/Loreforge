//! Runs the Docker CLI. Which commands there are is fixed in [`crate::rules::Op`].

use std::collections::VecDeque;
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt};

/// A compose project name as Compose normalizes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project(String);

impl Project {
    pub fn new(name: &str) -> Option<Self> {
        let mut chars = name.chars();
        let first_ok = chars
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        let rest_ok = chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-');
        (first_ok && rest_ok && name.len() <= 64).then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Project {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A module's secret. It never appears in a command line, a log or a reply.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// 32 to 256 characters from `[A-Za-z0-9._~-]`.
    pub fn new(value: &str) -> Option<Self> {
        let ok = (32..=256).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'-'));
        ok.then(|| Self(value.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// A host folder that replaces a named volume (`MODULE_FOLDERS`). Docker reads the path on the
/// host, so only an absolute Unix path works from inside this container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDir(String);

impl HostDir {
    pub fn new(path: &str) -> Result<Self, String> {
        if !path.starts_with('/') {
            return Err(format!("{path:?} must be an absolute path on the Docker host"));
        }
        if path.chars().any(|c| c == ',' || c == '=' || c.is_control()) {
            return Err(format!(
                "{path:?} may not contain a comma, '=' or control characters"
            ));
        }
        Ok(Self(path.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One command, ready to run.
#[derive(Debug, Clone)]
pub struct Invocation {
    pub kind: &'static str,
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub timeout: Duration,
    pub capture: bool,
}

/// What a command left behind.
#[derive(Debug, Clone, Default)]
pub struct Output {
    /// `None` when it was killed by a signal.
    pub code: Option<i32>,
    /// Standard output, for the commands that capture it.
    pub stdout: String,
    /// Its last lines (both streams), for the error a DM sees.
    pub tail: Vec<String>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error("could not start docker: {0}")]
    Spawn(std::io::Error),
    #[error("docker did not finish in time")]
    Timeout,
    #[error("could not read docker's output: {0}")]
    Read(std::io::Error),
}

/// Called with every line a command prints, for progress.
pub type LineSink<'a> = &'a (dyn Fn(&str) + Send + Sync);

/// Runs commands: the Docker CLI in production, a fake in tests.
pub trait Runner: Send + Sync + 'static {
    fn run(
        &self,
        invocation: &Invocation,
        on_line: LineSink<'_>,
    ) -> impl Future<Output = Result<Output, RunError>> + Send;
}

/// The lines kept for an error.
const TAIL_LINES: usize = 20;
/// The longest line kept.
const LINE_CHARS: usize = 300;
/// The most standard output kept for parsing.
const CAPTURE_BYTES: usize = 4 * 1024 * 1024;

/// The Docker CLI, with a clean environment: only what it needs.
#[derive(Debug, Clone)]
pub struct DockerCli {
    pub program: PathBuf,
    /// `PATH`, `HOME`, `DOCKER_CONFIG`, `DOCKER_HOST`, as this process has them.
    pub base_env: Vec<(String, String)>,
}

impl DockerCli {
    pub fn from_env() -> Self {
        let base_env = ["PATH", "HOME", "DOCKER_CONFIG", "DOCKER_HOST"]
            .into_iter()
            .filter_map(|name| std::env::var(name).ok().map(|value| (name.to_owned(), value)))
            .collect();
        Self {
            program: PathBuf::from("docker"),
            base_env,
        }
    }
}

impl Runner for DockerCli {
    async fn run(&self, invocation: &Invocation, on_line: LineSink<'_>) -> Result<Output, RunError> {
        tracing::debug!(kind = invocation.kind, argv = ?invocation.argv, "docker");
        let mut child = tokio::process::Command::new(&self.program)
            .args(&invocation.argv)
            .env_clear()
            .envs(self.base_env.iter().map(|(k, v)| (k, v)))
            .envs(invocation.env.iter().map(|(k, v)| (k, v)))
            .current_dir(Path::new("/"))
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(RunError::Spawn)?;
        let tail = Arc::new(Mutex::new(VecDeque::with_capacity(TAIL_LINES)));
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let capture = invocation.capture;
        let work = async {
            let (out, err) = tokio::join!(
                pump(stdout, capture, &tail, on_line),
                pump(stderr, false, &tail, on_line)
            );
            let status = child.wait().await.map_err(RunError::Read)?;
            let stdout = out.map_err(RunError::Read)?;
            err.map_err(RunError::Read)?;
            Ok::<_, RunError>((status, stdout))
        };
        let (status, stdout) = tokio::time::timeout(invocation.timeout, work)
            .await
            .map_err(|_| RunError::Timeout)??;
        let tail = tail
            .lock()
            .map(|t| t.iter().cloned().collect())
            .unwrap_or_default();
        Ok(Output {
            code: status.code(),
            stdout,
            tail,
        })
    }
}

/// Reads one stream to its end: every line goes to `on_line` and the tail, and with `capture` the
/// whole text is returned.
async fn pump<R: AsyncRead + Unpin>(
    stream: Option<R>,
    capture: bool,
    tail: &Mutex<VecDeque<String>>,
    on_line: LineSink<'_>,
) -> std::io::Result<String> {
    let Some(mut stream) = stream else {
        return Ok(String::new());
    };
    let mut captured: Vec<u8> = Vec::new();
    let mut line: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = stream.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        if capture && captured.len() < CAPTURE_BYTES {
            captured.extend_from_slice(&buf[..n.min(CAPTURE_BYTES - captured.len())]);
        }
        for &byte in &buf[..n] {
            // Progress bars rewrite their line with a carriage return.
            if byte == b'\n' || byte == b'\r' {
                emit(&mut line, tail, on_line);
            } else if line.len() < 4 * LINE_CHARS {
                line.push(byte);
            }
        }
    }
    emit(&mut line, tail, on_line);
    Ok(String::from_utf8_lossy(&captured).into_owned())
}

fn emit(line: &mut Vec<u8>, tail: &Mutex<VecDeque<String>>, on_line: LineSink<'_>) {
    let text = clean_line(&String::from_utf8_lossy(line));
    line.clear();
    if text.is_empty() {
        return;
    }
    on_line(&text);
    if let Ok(mut tail) = tail.lock() {
        if tail.len() == TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(text);
    }
}

/// A line without terminal escapes or control characters, at most [`LINE_CHARS`] long.
pub fn clean_line(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            // CSI: ESC [ parameters final-byte
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        if c.is_control() {
            continue;
        }
        out.push(c);
    }
    let trimmed = out.trim();
    trimmed.chars().take(LINE_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> Secret {
        Secret::new(&"ab".repeat(32)).expect("valid")
    }

    #[test]
    fn project_names_follow_compose() {
        assert!(Project::new("loreforge").is_some());
        assert!(Project::new("my_wiki-2").is_some());
        for bad in ["", "Loreforge", "-x", "_x", "a b", "a/b", "a;b", "ä"] {
            assert!(Project::new(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn secrets_and_host_dirs_are_checked() {
        assert!(Secret::new(&"a".repeat(31)).is_none());
        assert!(Secret::new(&"a".repeat(32)).is_some());
        assert!(Secret::new(&format!("{}$", "a".repeat(32))).is_none());
        assert!(Secret::new(&format!("{} ", "a".repeat(32))).is_none());
        assert_eq!(format!("{:?}", token()), "Secret(..)");
        assert!(HostDir::new("/srv/books").is_ok());
        for bad in ["books", "./books", "C:\\books", "/a,b", "/a=b", "/a\nb"] {
            assert!(HostDir::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lines_lose_escapes_and_control_characters() {
        assert_eq!(clean_line("\u{1b}[32m 45% done\u{1b}[0m\t"), "45% done");
        assert_eq!(clean_line(&"x".repeat(1000)).len(), LINE_CHARS);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_cli_runner_reads_both_streams_and_keeps_the_tail() {
        let cli = DockerCli {
            program: PathBuf::from("/bin/sh"),
            base_env: vec![("PATH".into(), "/usr/bin:/bin".into())],
        };
        let invocation = Invocation {
            kind: "test",
            argv: vec![
                "-c".into(),
                "printf 'out1\\nout2'; printf 'a 10%%\\rb 50%%\\n' >&2; echo \"$SECRET\" >&2; exit 3".into(),
            ],
            env: vec![("SECRET".into(), "s3".into())],
            timeout: Duration::from_secs(10),
            capture: true,
        };
        let seen = Mutex::new(Vec::new());
        let sink = |line: &str| seen.lock().expect("not poisoned").push(line.to_owned());
        let output = cli.run(&invocation, &sink).await.expect("runs");
        assert_eq!(output.code, Some(3));
        assert_eq!(output.stdout, "out1\nout2");
        let mut lines = seen.lock().expect("not poisoned").clone();
        lines.sort();
        assert_eq!(lines, ["a 10%", "b 50%", "out1", "out2", "s3"]);
        assert_eq!(output.tail.len(), 5);

        let slow = Invocation {
            argv: vec!["-c".into(), "sleep 5".into()],
            timeout: Duration::from_millis(100),
            ..invocation
        };
        assert!(matches!(cli.run(&slow, &sink).await, Err(RunError::Timeout)));
    }
}
