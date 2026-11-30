use std::ffi::OsString;
use std::panic::{self, AssertUnwindSafe};
use std::process::ExitCode;
use std::time::Duration;

use clap::{CommandFactory, FromArgMatches};
use loreforge_server::cli::{Cli, Command};
use loreforge_server::config::{self, Config};
use loreforge_server::serve_lock::{self, Acquired};
use loreforge_server::update::launcher::Mode;
use loreforge_server::update::start::{self, Launch};
use loreforge_server::{commands, openapi, telemetry, update, version};

/// How long the runtime's blocking threads get once a command has finished. Dropping the runtime
/// instead would wait for `spawn_blocking` work (a stuck file or stdin read) without a bound.
const RUNTIME_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

/// What `main` does once a command has finished and the runtime has shut down.
enum Outcome {
    Exit(ExitCode),
}

/// A plain `main` that builds the runtime itself: the command runs on it, and the runtime has shut
/// down (within [`RUNTIME_SHUTDOWN_TIMEOUT`]) before `main` acts on the outcome.
///
/// The update launcher runs first, on the raw arguments, before they are parsed, the configuration
/// is read or logging starts: it may start an installed newer version instead, which may know
/// commands and settings this binary doesn't (ADR-141).
fn main() -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let mode = Mode::from_args(&args);
    // `serve`'s hold on DATA_DIR/.serve.lock. It is taken before the launcher looks at
    // DATA_DIR/updates, and lives out here, not in the command, so it is let go only once the
    // runtime has shut down: until then a request the drain stopped waiting for, or blocking work,
    // may still use the data directory. An exec releases it, and the version started takes it.
    let mut held = None;
    if mode == Mode::Serve {
        match lock_data_dir() {
            Ok(lock) => held = Some(lock),
            Err(code) => return code,
        }
    }
    match start::launch(&args, mode) {
        Launch::Continue => {}
        Launch::Exit(code) => return code,
    }

    // `--version` says what the health endpoint says.
    let matches = Cli::command().version(version::current()).get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|err| err.exit());
    let command = cli.command.unwrap_or(Command::Serve);

    match command {
        Command::Openapi => return print_json("the OpenAPI document", &openapi::document()),
        Command::KindsMeta => {
            return print_json("the kinds metadata", &loreforge_domain::kinds::meta());
        }
        Command::Healthcheck => return healthcheck(),
        _ => {}
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(err) => {
            eprintln!("could not start the async runtime: {err}");
            return ExitCode::FAILURE;
        }
    };
    // A panic gets the same bounded shutdown before it carries on: the runtime dropped while
    // unwinding would wait for blocking work without a bound.
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| runtime.block_on(run(command, &mut held))));
    runtime.shutdown_timeout(RUNTIME_SHUTDOWN_TIMEOUT);
    drop(held);
    match outcome {
        Ok(Outcome::Exit(code)) => code,
        Err(panic) => panic::resume_unwind(panic),
    }
}

/// Takes the serve lock of `DATA_DIR`, or says why not (logging hasn't started yet).
fn lock_data_dir() -> Result<Acquired, ExitCode> {
    let data_dir = config::data_dir_from_env().map_err(|err| {
        eprintln!("configuration error: {err}");
        ExitCode::from(2)
    })?;
    serve_lock::acquire(&data_dir).map_err(|err| {
        eprintln!("{err}");
        ExitCode::FAILURE
    })
}

fn print_json(what: &str, value: &impl serde::Serialize) -> ExitCode {
    match serde_json::to_string_pretty(value) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("failed to serialize {what}: {err}");
            ExitCode::FAILURE
        }
    }
}

/// The container health check. It reads only `BIND_ADDR`, never the full configuration, and needs
/// no more than a single-threaded runtime.
fn healthcheck() -> ExitCode {
    let bind_addr = match config::bind_addr_from_env() {
        Ok(addr) => addr,
        Err(err) => {
            eprintln!("configuration error: {err}");
            return ExitCode::from(2);
        }
    };
    let healthy = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .is_ok_and(|runtime| runtime.block_on(commands::healthcheck(bind_addr)));
    if healthy {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Runs `command`. `serve` uses the serve lock in `held`, taking it there first if `main` hasn't;
/// the caller keeps it until the runtime has shut down.
async fn run(command: Command, held: &mut Option<Acquired>) -> Outcome {
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(err) => {
            eprintln!("configuration error: {err}");
            return Outcome::Exit(ExitCode::from(2));
        }
    };

    telemetry::init(
        config.log_format,
        &config.log_filter,
        !matches!(command, Command::Serve | Command::Migrate),
    );
    version::log_override();
    update::keys::log_dev_key();
    #[cfg(unix)]
    if update::start::exec_failed()
        && let Err(err) = update::start::catch_broken_pipes()
    {
        tracing::warn!(error = %err, "could not catch SIGPIPE after the failed exec; a client that goes away may end the process");
    }

    // Account commands talk to a person at a terminal: errors go to stderr as plain text.
    #[cfg(feature = "dev-tools")]
    let interactive = matches!(
        command,
        Command::CreateUser(_)
            | Command::ResetPassword(_)
            | Command::Reindex
            | Command::Backup(_)
            | Command::Restore(_)
            | Command::SeedDemo(_)
    );
    #[cfg(not(feature = "dev-tools"))]
    let interactive = matches!(
        command,
        Command::CreateUser(_)
            | Command::ResetPassword(_)
            | Command::Reindex
            | Command::Backup(_)
            | Command::Restore(_)
    );
    let result = match command {
        Command::Serve => {
            let lock = match held.take() {
                Some(lock) => lock,
                None => match serve_lock::acquire(&config.data_dir) {
                    Ok(lock) => lock,
                    Err(err) => return fatal(err.into(), false),
                },
            };
            commands::serve(config, held.insert(lock)).await
        }
        Command::Migrate => commands::migrate(config).await,
        Command::CreateUser(args) => commands::create_user(config, args).await,
        Command::ResetPassword(args) => commands::reset_password(config, args).await,
        Command::Reindex => commands::reindex(config).await,
        Command::Backup(args) => commands::backup(config, args).await,
        Command::Restore(args) => commands::restore(config, args).await,
        Command::Preflight(args) => commands::preflight(args).await,
        #[cfg(feature = "dev-tools")]
        Command::SeedDemo(args) => loreforge_server::seed::seed_demo(config, args).await,
        Command::Healthcheck | Command::Openapi | Command::KindsMeta => unreachable!("handled above"),
    };
    match result {
        Ok(()) => Outcome::Exit(ExitCode::SUCCESS),
        Err(err) => fatal(err, interactive),
    }
}

/// How a command that failed ends: with its message on stderr for a person at a terminal,
/// otherwise in the log.
fn fatal(err: commands::CommandError, interactive: bool) -> Outcome {
    if interactive {
        eprintln!("{err}");
    } else {
        tracing::error!(error = %err, "fatal error");
    }
    Outcome::Exit(ExitCode::FAILURE)
}
