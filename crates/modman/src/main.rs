//! `loreforge-modman`: the module manager's server and its command line (ADR-152, ADR-163).
//!
//! In the container, `docker compose exec module-manager loreforge-modman <command>`:
//! `status`, `preflight sourcebooks`, `install assistant --model <name>`, `uninstall sourcebooks
//! [--delete-library] [--delete-models]`, for the modules the accepted release lists.
//!
//! Two commands work on what the manager remembers and have no counterpart in its API, so that
//! only whoever runs the server can use them: `try` runs a module that isn't published, from an
//! image built on this server, and `release --forget` lets the manager accept an older release.

use std::io::Read;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use loreforge_modman::auth::Token;
use loreforge_modman::docker::{DockerCli, Project};
use loreforge_modman::listed::{Patience, host_target};
use loreforge_modman::manager::{Gpu, Manager, Settings};
use loreforge_modman::store::Store;
use loreforge_modman::{api, client, rules};
use loreforge_release::keys::TrustRoots;
use loreforge_release::modules::{Key, Kind};
use serde_json::Value;

#[derive(Parser)]
#[command(
    name = "loreforge-modman",
    version,
    about = "Installs and removes Loreforge's optional modules (ADR-152)"
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the manager (the default).
    Serve,
    /// The container's health check: whether the manager answers.
    Health,
    /// Print the state of every module, or of one.
    Status { module: Option<String> },
    /// Print what installing a module needs: Docker, a GPU, free space.
    Preflight { module: String },
    /// Install a module that the accepted release lists, and follow its progress. A module with a
    /// service of its own needs --token-stdin; the assistant has none.
    Install {
        module: String,
        /// Read the module's token from standard input. Loreforge keeps the one it sends in its
        /// data folder, in <module>.token.
        #[arg(long)]
        token_stdin: bool,
        /// The language model to download, from the Ollama library, for a module that uses one.
        #[arg(long)]
        model: Option<String>,
        /// Start it and return at once.
        #[arg(long)]
        no_wait: bool,
    },
    /// Update a module, and the model server it needs, to what the accepted release lists, and
    /// follow its progress. When a new version doesn't work, the old one comes back.
    Update {
        module: String,
        /// Read the module's token from standard input.
        #[arg(long)]
        token_stdin: bool,
        /// Start it and return at once.
        #[arg(long)]
        no_wait: bool,
    },
    /// Print the release accepted last, whose list says which modules can be installed.
    Release {
        /// Forget it, so that an older one is accepted too. Its modules keep running, and can't be
        /// installed or updated until Loreforge hands over a release again.
        #[arg(long)]
        forget: bool,
    },
    /// Try modules that aren't published: read the whole of modules/release.json, or one entry of
    /// it, from standard input, and offer them with images that were built on this server. They run
    /// by the same rules as every module.
    Try {
        /// The image a module runs: sourcebooks=sourcebooks:try for the whole list (once for each
        /// module), sourcebooks:try for a single entry. Without it the model server runs the image
        /// its entry names; a part of Loreforge itself, such as the assistant, has none.
        #[arg(long, value_name = "[MODULE=]IMAGE")]
        image: Vec<String>,
        /// Stop offering this module. What was installed stays until it is uninstalled or updated.
        #[arg(long, value_name = "MODULE", conflicts_with = "image")]
        remove: Option<String>,
    },
    /// Uninstall a module. The library and the models stay unless asked for, and so does the
    /// model server while another module still uses it.
    Uninstall {
        module: String,
        /// Also delete what was put into the module and what it made from that.
        #[arg(long)]
        delete_library: bool,
        /// Also delete the downloaded models.
        #[arg(long)]
        delete_models: bool,
        /// Start it and return at once.
        #[arg(long)]
        no_wait: bool,
    },
}

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.trim().is_empty())
}

fn bind_addr() -> Result<SocketAddr, String> {
    let text = env("MODMAN_BIND").unwrap_or_else(|| "0.0.0.0:8090".to_owned());
    text.parse()
        .map_err(|err| format!("MODMAN_BIND {text:?} isn't an address: {err}"))
}

fn token_file() -> PathBuf {
    PathBuf::from(env("MODMAN_TOKEN_FILE").unwrap_or_else(|| "/run/modman/token".to_owned()))
}

fn store() -> Store {
    let dir = env("MODMAN_STATE_DIR").unwrap_or_else(|| "/var/lib/modman".to_owned());
    Store::new(PathBuf::from(dir), TrustRoots::embedded())
}

fn settings() -> Result<Settings, String> {
    let project = match env("MODMAN_PROJECT") {
        Some(name) => Some(Project::new(&name).ok_or_else(|| {
            format!("MODMAN_PROJECT {name:?} isn't a compose project name (a-z, 0-9, '_', '-')")
        })?),
        None => None,
    };
    let gpu = match env("MODMAN_GPU").as_deref().unwrap_or("auto") {
        "auto" => Gpu::Auto,
        "on" => Gpu::On,
        "off" => Gpu::Off,
        other => return Err(format!("MODMAN_GPU must be auto, on or off, not {other:?}")),
    };
    Ok(Settings {
        project,
        hostname: env("HOSTNAME"),
        gpu,
        free_space: Box::new(free_space),
        store: store(),
        folders: rules::folders(&env("MODULE_FOLDERS").unwrap_or_default())
            .map_err(|err| format!("MODULE_FOLDERS: {err}"))?,
        target: host_target(),
        patience: Patience::default(),
    })
}

/// The free space under this container's root, which lies in Docker's data directory: where
/// images and named volumes go.
fn free_space() -> Option<u64> {
    #[cfg(unix)]
    {
        rustix::fs::statvfs("/")
            .ok()
            .map(|stat| stat.f_bavail.saturating_mul(stat.f_frsize))
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("could not start: {err}");
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(cli.command.unwrap_or(Command::Serve))) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::from(2)
        }
    }
}

async fn run(command: Command) -> Result<ExitCode, String> {
    let port = bind_addr()?.port();
    match command {
        Command::Serve => serve().await,
        Command::Health => {
            let healthy = client::request(port, "GET", "/v1/health", None, None)
                .await
                .is_ok_and(|(status, _)| status == 200);
            Ok(if healthy {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        Command::Status { module } => {
            let path = match &module {
                Some(key) => format!("/v1/modules/{}", path_segment(key)?),
                None => "/v1/modules".to_owned(),
            };
            print_reply(call(port, "GET", &path, None).await?)
        }
        Command::Preflight { module } => {
            let path = format!("/v1/modules/{}/preflight", path_segment(&module)?);
            print_reply(call(port, "GET", &path, None).await?)
        }
        Command::Install {
            module,
            token_stdin,
            model,
            no_wait,
        } => {
            let body = apply_body(token_stdin, model.as_deref())?;
            let key = path_segment(&module)?;
            let reply = call(port, "POST", &format!("/v1/modules/{key}/install"), Some(&body)).await?;
            start_and_follow(port, key, reply, no_wait).await
        }
        Command::Update {
            module,
            token_stdin,
            no_wait,
        } => {
            let body = apply_body(token_stdin, None)?;
            let key = path_segment(&module)?;
            let reply = call(port, "POST", &format!("/v1/modules/{key}/update"), Some(&body)).await?;
            start_and_follow(port, key, reply, no_wait).await
        }
        Command::Release { forget: false } => print_reply(call(port, "GET", "/v1/release", None).await?),
        Command::Release { forget: true } => {
            let there = store()
                .forget()
                .map_err(|err| format!("could not forget the release: {err}"))?;
            println!(
                "{}",
                if there {
                    "forgotten: the next release Loreforge hands over is accepted, whatever its version"
                } else {
                    "no release was accepted yet"
                }
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Try { image, remove } => try_modules(&image, remove.as_deref()),
        Command::Uninstall {
            module,
            delete_library,
            delete_models,
            no_wait,
        } => {
            let body = serde_json::json!({ "deleteLibrary": delete_library, "deleteModels": delete_models })
                .to_string();
            let key = path_segment(&module)?;
            let reply = call(port, "POST", &format!("/v1/modules/{key}/uninstall"), Some(&body)).await?;
            start_and_follow(port, key, reply, no_wait).await
        }
    }
}

/// The body of an install or update, with the module's token when it comes from standard input.
fn apply_body(token_stdin: bool, model: Option<&str>) -> Result<String, String> {
    let mut body = serde_json::Map::new();
    if token_stdin {
        let mut token = String::new();
        std::io::stdin()
            .read_line(&mut token)
            .map_err(|err| format!("could not read the token: {err}"))?;
        body.insert("token".to_owned(), token.trim().into());
    }
    if let Some(model) = model {
        body.insert("model".to_owned(), model.into());
    }
    Ok(Value::Object(body).to_string())
}

fn try_modules(images: &[String], remove: Option<&str>) -> Result<ExitCode, String> {
    if let Some(key) = remove {
        let key = Key::parse(key).ok_or_else(|| format!("{key:?} isn't a module key"))?;
        let there = store()
            .end_trial(&key)
            .map_err(|err| format!("could not remove {key}: {err}"))?;
        println!(
            "{}",
            if there {
                format!("{key} isn't offered any more; uninstall it to stop it")
            } else {
                format!("{key} wasn't being tried")
            }
        );
        return Ok(ExitCode::SUCCESS);
    }
    let entry = std::io::read_to_string(std::io::stdin().take(MAX_ENTRY_BYTES))
        .map_err(|err| format!("could not read the module's entry: {err}"))?;
    // Windows PowerShell may put a byte order mark before what it pipes.
    let entry = entry.trim_start_matches('\u{feff}');
    let trials = if let Ok(list) = serde_json::from_str::<Vec<Value>>(entry) {
        let images = images
            .iter()
            .map(|image| match image.split_once('=') {
                Some((key, image)) => Ok((key.to_owned(), image.to_owned())),
                None => Err(format!("say which module runs it: --image <module>={image}")),
            })
            .collect::<Result<_, _>>()?;
        store().try_list(&list, images)
    } else if let [] | [_] = images {
        store()
            .try_module(entry, images.first().map(String::as_str))
            .map(|trial| vec![trial])
    } else {
        return Err("a single entry runs one image".to_owned());
    }
    .map_err(|err| err.to_string())?;
    for trial in &trials {
        let (key, version) = (&trial.module.key, &trial.module.version);
        println!(
            "{}",
            match trial.module.kind {
                Kind::Service => format!(
                    "{key} {version} is offered; install it in Loreforge or with \
                     `loreforge-modman install {key} --token-stdin`"
                ),
                Kind::Feature => format!("{key} is offered; install it in Loreforge"),
                Kind::ModelServer => {
                    format!("{key} {version} comes with the next install or update of a module that needs it")
                }
            }
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// The most bytes read of a module's entry, or of the whole list.
const MAX_ENTRY_BYTES: u64 = 64 * 1024;

fn path_segment(key: &str) -> Result<&str, String> {
    if !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
    {
        Ok(key)
    } else {
        Err(format!("{key:?} isn't a module key"))
    }
}

async fn call(port: u16, method: &str, path: &str, body: Option<&str>) -> Result<(u16, String), String> {
    let token = Token::read(&token_file()).map_err(|err| format!("could not read the token: {err}"))?;
    client::request(port, method, path, Some(token.expose()), body)
        .await
        .map_err(|err| format!("the manager didn't answer on port {port}: {err}"))
}

fn print_reply((status, body): (u16, String)) -> Result<ExitCode, String> {
    let pretty = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or(body);
    println!("{pretty}");
    Ok(if (200..300).contains(&status) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Prints each step as it changes until the job ends.
async fn start_and_follow(
    port: u16,
    key: &str,
    reply: (u16, String),
    no_wait: bool,
) -> Result<ExitCode, String> {
    let (status, body) = reply;
    if status != 202 {
        return print_reply((status, body));
    }
    let job: Value = serde_json::from_str(&body).map_err(|err| format!("unexpected reply: {err}"))?;
    let id = job["id"].as_u64();
    if no_wait {
        return print_reply((status, body));
    }
    let mut last = String::new();
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let (status, body) = call(port, "GET", &format!("/v1/modules/{key}"), None).await?;
        if status != 200 {
            eprintln!("status: {body}");
            continue;
        }
        let module: Value = serde_json::from_str(&body).map_err(|err| format!("unexpected reply: {err}"))?;
        let job = &module["job"];
        if job["id"].as_u64() != id {
            continue;
        }
        let line = progress_line(job);
        if line != last {
            println!("{line}");
            last = line;
        }
        match job["state"].as_str() {
            Some("succeeded") => {
                println!("done: {key} is {}", module["state"].as_str().unwrap_or("?"));
                return Ok(ExitCode::SUCCESS);
            }
            Some("failed") => {
                let error = &job["error"];
                eprintln!(
                    "failed in {}: {}",
                    error["step"].as_str().unwrap_or("?"),
                    error["code"].as_str().unwrap_or("?")
                );
                for line in error["detail"].as_array().into_iter().flatten() {
                    eprintln!("  {}", line.as_str().unwrap_or_default());
                }
                return Ok(ExitCode::FAILURE);
            }
            _ => {}
        }
    }
}

fn progress_line(job: &Value) -> String {
    let steps: Vec<String> = job["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|step| {
            let name = step["name"].as_str().unwrap_or("?");
            let mark = match step["state"].as_str() {
                Some("done") => "✓",
                Some("running") => "…",
                Some("failed") => "✗",
                Some("skipped") => "-",
                _ => " ",
            };
            match step["percent"].as_u64() {
                Some(percent) => format!("{mark}{name} {percent}%"),
                None => format!("{mark}{name}"),
            }
        })
        .collect();
    steps.join("  ")
}

async fn serve() -> Result<ExitCode, String> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let bind = bind_addr()?;
    let settings = settings()?;
    let group = match env("MODMAN_TOKEN_GID").as_deref().unwrap_or("10001") {
        "none" => None,
        gid => Some(
            gid.parse::<u32>()
                .map_err(|_| format!("MODMAN_TOKEN_GID must be a group number or none, not {gid:?}"))?,
        ),
    };
    let token = Token::load_or_create(&token_file(), group)
        .map_err(|err| format!("could not make or read {}: {err}", token_file().display()))?;
    let manager = Manager::new(DockerCli::from_env(), settings);
    {
        let manager = std::sync::Arc::clone(&manager);
        tokio::spawn(async move {
            if let Err(err) = manager.project().await {
                tracing::warn!(error = %err, "the compose project isn't known yet");
            }
            // An update that was cut off is settled now, or once Docker answers.
            for wait in [0, 10, 60, 600] {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                match manager.tidy().await {
                    Ok(()) => break,
                    Err(err) => tracing::warn!(error = %err, "could not look after the modules"),
                }
            }
        });
    }
    let listener = tokio::net::TcpListener::bind(bind)
        .await
        .map_err(|err| format!("could not listen on {bind}: {err}"))?;
    tracing::info!(%bind, "module manager listening");
    axum::serve(listener, api::router(manager, token))
        .with_graceful_shutdown(shutdown())
        .await
        .map_err(|err| format!("the server stopped: {err}"))?;
    Ok(ExitCode::SUCCESS)
}

async fn shutdown() {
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
        () = ctrl_c => {}
        () = terminate => {}
    }
}
