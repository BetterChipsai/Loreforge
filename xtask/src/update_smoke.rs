//! `cargo xtask update-smoke --docker` (ADR-141, ADR-142): an update installed in the app, in the
//! image, run as in production: as uid 10001, the image's binary as PID 1, `--restart
//! unless-stopped`, the data on a named volume. `cargo xtask ci` runs it after the Docker build;
//! `--quick` skips it.
//!
//! 1. Builds the runtime image (base), then a test image from it whose binary is built with
//!    `dev-tools`, so it reads `LOREFORGE_DEV_UPDATE_SOURCE` and `LOREFORGE_DEV_UPDATE_KEY` and
//!    can report 9.9.9. The release image never has those.
//! 2. Starts the end-to-end tests' fake of GitHub (`web/e2e-updates/fake-github.mjs`, Node) on the
//!    host, publishing the test image's binary as release 9.9.9 with a throwaway key; the
//!    container shares the host's network to reach it.
//! 3. Happy path: a DM checks and installs; the server restarts into 9.9.9 in the same container
//!    (an exec, no container restart) and the account is still there.
//! 4. Rollback: on a fresh volume, the release is a script that passes its preflight and can't
//!    serve. Its trial exits, Docker restarts the container, and after two attempts the launcher
//!    rolls back: the image's version serves again and DMs see `rolledBack`.
//!
//! It needs Linux (host networking), Docker with BuildKit, and Node. Containers, the volume and
//! the fake are removed however it ends.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::{Result, cmd, output, root, run, web};

const BASE_IMAGE: &str = "loreforge:update-smoke-base";
const BUILD_IMAGE: &str = "loreforge:update-smoke-build";
const DEV_IMAGE: &str = "loreforge:update-smoke";
/// The version the fake publishes.
const UPDATE: &str = "9.9.9";
const USERNAME: &str = "gamemaster";
const PASSWORD: &str = "correct horse battery staple";
/// How long a step may take: an install downloads, tests and backs up, then restarts.
const PATIENCE: Duration = Duration::from_secs(300);

/// The test image: the runtime image (base) with a `dev-tools` binary built by the Dockerfile's
/// own build stage, from the same sources and toolchain.
const DEV_DOCKERFILE: &str = r#"# syntax=docker/dockerfile:1.7
FROM loreforge:update-smoke-build AS build
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --profile e2e --locked -p loreforge-server --bin loreforge --features dev-tools \
    && install -m 0755 target/e2e/loreforge /usr/local/bin/loreforge-dev

FROM loreforge:update-smoke-base
USER root
COPY --from=build /usr/local/bin/loreforge-dev /usr/local/bin/loreforge
USER loreforge
"#;

/// A release that passes its preflight and can't serve (as in `tests/update_smoke.rs`).
const FAILING_RELEASE: &str = r#"#!/bin/sh
if [ "$1" = "preflight" ]; then
  echo '{"ok":true,"version":"9.9.9","migrations":0,"unreadable":0,"elapsedMs":1}'
  exit 0
fi
echo "this release can't serve" >&2
exit 1
"#;

fn docker() -> Command {
    cmd("docker", &root())
}

pub fn docker_smoke() -> Result {
    if !cfg!(target_os = "linux") {
        return Err(
            "update-smoke --docker runs on Linux only: its containers reach the fake release server over the host's network"
                .to_owned(),
        );
    }
    let work = root().join("target").join("xtask").join("update-smoke");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(&work).map_err(|err| format!("creating {}: {err}", work.display()))?;
    let image_version = xtask::source::workspace_version(
        &fs::read_to_string(root().join("Cargo.toml")).map_err(|err| format!("reading Cargo.toml: {err}"))?,
    )
    .ok_or("Cargo.toml has no [workspace.package] version")?;

    run(docker().args(["build", "--tag", BASE_IMAGE, "."]))?;
    run(docker().args(["build", "--target", "build", "--tag", BUILD_IMAGE, "."]))?;
    run_with_stdin(docker().args(["build", "--tag", DEV_IMAGE, "-"]), DEV_DOCKERFILE)?;

    let binary = work.join("loreforge");
    extract(DEV_IMAGE, "/usr/local/bin/loreforge", &binary)?;
    let failing = work.join("failing-release");
    fs::write(&failing, FAILING_RELEASE).map_err(|err| format!("writing {}: {err}", failing.display()))?;

    scenario("update", &binary, &image_version, Expect::Updated)?;
    scenario("rollback", &failing, &image_version, Expect::RolledBack)?;
    println!(
        "Update smoke test: {image_version} → {UPDATE} in the image, and a release that can't start rolled back."
    );
    Ok(())
}

/// Runs `command` with `input` on its standard input.
fn run_with_stdin(command: &mut Command, input: &str) -> Result {
    println!("$ {} < (stdin)", crate::describe(command));
    let mut child = command
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|err| format!("could not start {}: {err}", crate::describe(command)))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(input.as_bytes())
            .map_err(|err| format!("writing to {}: {err}", crate::describe(command)))?;
    }
    let status = child.wait().map_err(|err| err.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{}` exited with {status}", crate::describe(command)))
    }
}

/// Copies `path` out of `image` to `to`.
fn extract(image: &str, path: &str, to: &Path) -> Result {
    let name = format!("loreforge-update-smoke-extract-{}", std::process::id());
    quietly(docker().args(["rm", "--force", &name]));
    run(docker().args(["create", "--name", &name, image]))?;
    let copied = run(docker().args(["cp", &format!("{name}:{path}")]).arg(to));
    quietly(docker().args(["rm", "--force", &name]));
    copied
}

/// Runs a clean-up command, whatever it says.
fn quietly(command: &mut Command) {
    let _ = command.stdout(Stdio::null()).stderr(Stdio::null()).status();
}

fn free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| format!("no free port: {err}"))?;
    listener
        .local_addr()
        .map(|addr| addr.port())
        .map_err(|err| err.to_string())
}

/// The fake of GitHub, publishing one binary as release 9.9.9. Stopped when dropped.
struct Fake {
    child: Child,
    port: u16,
    key: String,
}

impl Fake {
    fn start(binary: &Path) -> Result<Self> {
        let port = free_port()?;
        let mut child = cmd("node", &web())
            .arg("e2e-updates/fake-github.mjs")
            .env("FAKE_GITHUB_PORT", port.to_string())
            .env("LOREFORGE_BIN", binary)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|err| format!("could not start the fake release server: {err}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or("the fake release server has no stdout")?;
        let (sender, keys) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                println!("fake GitHub: {line}");
                if let Some(key) = line.split("release key ").nth(1) {
                    let _ = sender.send(key.trim().to_owned());
                }
            }
        });
        match keys.recv_timeout(Duration::from_secs(60)) {
            Ok(key) => Ok(Self { child, port, key }),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                Err("the fake release server didn't start".to_owned())
            }
        }
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The server's container and its volume. Both removed when dropped.
struct Container {
    name: String,
    volume: String,
}

impl Container {
    /// Starts the test image as production runs it, on a new named volume, serving on `port` of
    /// the host's network and checking `fake` for releases.
    fn start(label: &str, port: u16, fake: &Fake) -> Result<Self> {
        let name = format!("loreforge-update-smoke-{label}-{}", std::process::id());
        let container = Self {
            volume: name.clone(),
            name,
        };
        container.remove();
        let public = format!("http://127.0.0.1:{port}");
        let env = [
            format!("BIND_ADDR=127.0.0.1:{port}"),
            format!("PUBLIC_URL={public}"),
            "UPDATE_CHECK=manual".to_owned(),
            "RUST_LOG=info".to_owned(),
            "LOREFORGE_DEV_RELAXED_RATE_LIMITS=1".to_owned(),
            format!("LOREFORGE_DEV_UPDATE_SOURCE=http://127.0.0.1:{}", fake.port),
            format!("LOREFORGE_DEV_UPDATE_KEY={}", fake.key),
        ];
        let mut command = docker();
        command.args([
            "run",
            "--detach",
            "--name",
            &container.name,
            "--network",
            "host",
            "--restart",
            "unless-stopped",
            "--volume",
            &format!("{}:/data", container.volume),
        ]);
        for value in &env {
            command.args(["--env", value]);
        }
        run(command.arg(DEV_IMAGE))?;
        Ok(container)
    }

    fn remove(&self) {
        quietly(docker().args(["rm", "--force", &self.name]));
        quietly(docker().args(["volume", "rm", "--force", &self.volume]));
    }

    /// The end of the container's log, for a failure.
    fn logs(&self) -> String {
        docker()
            .args(["logs", "--tail", "200", &self.name])
            .output()
            .map(|out| {
                format!(
                    "{}{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                )
            })
            .unwrap_or_default()
    }

    fn restarts(&self) -> Result<u32> {
        output(docker().args(["inspect", "--format", "{{.RestartCount}}", &self.name]))?
            .trim()
            .parse()
            .map_err(|_| "docker inspect gave no restart count".to_owned())
    }

    /// A file inside the container, as its user reads it.
    fn read(&self, path: &str) -> Result<String> {
        output(docker().args(["exec", &self.name, "cat", path]))
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        self.remove();
    }
}

#[derive(Clone, Copy)]
enum Expect {
    Updated,
    RolledBack,
}

fn scenario(label: &str, binary: &Path, image_version: &str, expect: Expect) -> Result {
    println!("\n--- update smoke test: {label}");
    let fake = Fake::start(binary)?;
    let port = free_port()?;
    let container = Container::start(label, port, &fake)?;
    let result = steps(&container, port, image_version, expect);
    if result.is_err() {
        eprintln!("--- the container's log ---\n{}", container.logs());
    }
    result
}

fn steps(container: &Container, port: u16, image_version: &str, expect: Expect) -> Result {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    wait_for(&format!("the server to report {image_version}"), || {
        Ok(health_version(addr)? == image_version)
    })?;

    // As in production: the image's binary is PID 1 and runs as uid 10001.
    let status = container.read("/proc/1/status")?;
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .and_then(|ids| ids.split_whitespace().next());
    if uid != Some("10001") {
        return Err(format!("PID 1 runs as uid {uid:?}, not 10001"));
    }
    let command_line = container.read("/proc/1/cmdline")?;
    if !command_line.starts_with("/usr/local/bin/loreforge\0serve") {
        return Err(format!(
            "PID 1 is {:?}, not the image's loreforge serve",
            command_line.replace('\0', " ")
        ));
    }

    run_with_stdin(
        docker().args([
            "exec",
            "--interactive",
            &container.name,
            "/usr/local/bin/loreforge",
            "create-user",
            "--username",
            USERNAME,
            "--role",
            "dm",
            "--password-stdin",
        ]),
        &format!("{PASSWORD}\n"),
    )?;
    let cookie = sign_in(addr)?;
    let (status, _, body) = call(addr, "POST", "/api/v1/admin/updates/check", Some(&cookie), None)?;
    let checked: Value = serde_json::from_str(&body).unwrap_or_default();
    if status != 200 || checked["available"]["version"] != UPDATE || checked["install"]["supported"] != true {
        return Err(format!(
            "the check found no installable {UPDATE}: {status} {body}"
        ));
    }
    let (status, _, body) = call(
        addr,
        "POST",
        "/api/v1/admin/updates/install",
        Some(&cookie),
        Some(&json!({ "version": UPDATE })),
    )?;
    if status != 202 {
        return Err(format!("the install was refused: {status} {body}"));
    }

    match expect {
        Expect::Updated => {
            wait_for(&format!("the server to report {UPDATE}"), || {
                Ok(health_version(addr)? == UPDATE)
            })?;
            let cookie = sign_in(addr)?;
            let result = last_result(addr, &cookie)?;
            if result["kind"] != "updated" || result["to"] != UPDATE {
                return Err(format!("the last result is {result}, not updated to {UPDATE}"));
            }
            let restarts = container.restarts()?;
            if restarts != 0 {
                return Err(format!(
                    "the container restarted {restarts} times: an update restarts in place"
                ));
            }
        }
        Expect::RolledBack => {
            wait_for("the rollback", || {
                Ok(last_result(addr, &cookie).is_ok_and(|result| result["kind"] == "rolledBack"))
            })?;
            let version = health_version(addr)?;
            if version != image_version {
                return Err(format!("after the rollback the server reports {version}"));
            }
            let restarts = container.restarts()?;
            if restarts < 2 {
                return Err(format!(
                    "the container restarted {restarts} times: the trial should have exited twice"
                ));
            }
        }
    }
    Ok(())
}

/// Polls `done` every half second until it holds, for at most [`PATIENCE`]; errors count as not
/// yet (the server restarts meanwhile).
fn wait_for(what: &str, mut done: impl FnMut() -> Result<bool>) -> Result {
    let started = Instant::now();
    let mut last = String::new();
    while started.elapsed() < PATIENCE {
        match done() {
            Ok(true) => {
                println!("{what}: after {:.0} s", started.elapsed().as_secs_f32());
                return Ok(());
            }
            Ok(false) => {}
            Err(err) => last = err,
        }
        thread::sleep(Duration::from_millis(500));
    }
    Err(format!(
        "timed out waiting for {what} ({} s){}",
        PATIENCE.as_secs(),
        if last.is_empty() {
            String::new()
        } else {
            format!(": {last}")
        }
    ))
}

fn health_version(addr: SocketAddr) -> Result<String> {
    let (status, _, body) = call(addr, "GET", "/api/v1/health", None, None)?;
    let health: Value = serde_json::from_str(&body).map_err(|err| format!("health: {err}: {body}"))?;
    match (status, health["version"].as_str()) {
        (200, Some(version)) => Ok(version.to_owned()),
        _ => Err(format!("health: {status} {body}")),
    }
}

fn sign_in(addr: SocketAddr) -> Result<String> {
    let (status, session, body) = call(
        addr,
        "POST",
        "/api/v1/auth/login",
        None,
        Some(&json!({ "username": USERNAME, "password": PASSWORD })),
    )?;
    match (status, session) {
        (200, Some(session)) => Ok(session),
        _ => Err(format!("signing in: {status} {body}")),
    }
}

/// `lastResult` of the DM's update status.
fn last_result(addr: SocketAddr, cookie: &str) -> Result<Value> {
    let (status, _, body) = call(addr, "GET", "/api/v1/admin/updates", Some(cookie), None)?;
    let view: Value = serde_json::from_str(&body).map_err(|err| format!("{err}: {body}"))?;
    if status != 200 {
        return Err(format!("the update status: {status} {body}"));
    }
    Ok(view["lastResult"].clone())
}

/// One request on a fresh connection, as a browser on `PUBLIC_URL` sends it: the status, the
/// session cookie it set, if any, and the body.
fn call(
    addr: SocketAddr,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Option<String>, String)> {
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|err| format!("{addr}: {err}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .map_err(|err| err.to_string())?;
    let mut head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body.len()
    );
    if let Some(cookie) = cookie {
        head.push_str(&format!("Cookie: {cookie}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(body.as_bytes()))
        .map_err(|err| format!("{addr}: {err}"))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|err| format!("{addr}: {err}"))?;
    let response = String::from_utf8_lossy(&response);
    let (head, body) = response
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("{addr}: no HTTP response"))?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| format!("{addr}: no HTTP status"))?;
    let header = |name: &str| {
        head.lines()
            .filter_map(|line| line.split_once(':'))
            .filter(|(key, _)| key.trim().eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim().to_owned())
            .collect::<Vec<_>>()
    };
    let session = header("set-cookie")
        .iter()
        .filter_map(|value| value.split(';').next())
        .find(|cookie| cookie.starts_with("lf_session="))
        .map(ToOwned::to_owned);
    let chunked = header("transfer-encoding")
        .iter()
        .any(|value| value.eq_ignore_ascii_case("chunked"));
    let body = if chunked { dechunk(body) } else { body.to_owned() };
    Ok((status, session, body))
}

/// A chunked body's content.
fn dechunk(mut body: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = body.split_once("\r\n") {
        let Ok(size) = usize::from_str_radix(size.split(';').next().unwrap_or_default().trim(), 16) else {
            break;
        };
        if size == 0 || rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        body = rest[size..].strip_prefix("\r\n").unwrap_or(&rest[size..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::dechunk;

    #[test]
    fn chunked_bodies_are_joined() {
        assert_eq!(dechunk("5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n"), "hello world");
        assert_eq!(dechunk("garbage"), "");
    }
}
