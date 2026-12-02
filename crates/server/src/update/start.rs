//! The launcher at work (ADR-141): what `main` runs first, before the arguments are parsed, the
//! configuration is read or logging starts. A newer version it starts may have commands, flags and
//! settings this binary doesn't know.
//!
//! [`launch`] reads the invocation and `DATA_DIR/updates` ([`launcher::observe`](super::launcher::observe)), decides
//! ([`launcher::decide`](super::launcher::decide)), carries out the plan's file operations ([`launcher::apply`](super::launcher::apply)), and then
//! either lets `main` go on with this binary, exits with the refusal, or execs the installed
//! release with the same arguments and these variables:
//!
//! - `LOREFORGE_LAUNCHED=1`, `LOREFORGE_LAUNCHER=<this binary>`,
//!   `LOREFORGE_LAUNCHER_FORMAT=<version::LAUNCHER_FORMAT>`, and `LOREFORGE_TRIAL=<version>` for a
//!   trial (frozen: [`launcher`](super::launcher));
//! - in `dev-tools` builds only, `LOREFORGE_DEV_VERSION=<version>`, so a test can install this very
//!   binary as another version, and `LOREFORGE_DEV_LAUNCHER_VERSION` with the value the launcher
//!   itself had ([`restore_launcher_env`] puts it back when the launcher is started again).
//!
//! **What runs is what was verified.** The launcher execs the binary's file as it opened and hashed
//! it ([`super::layout::VerifiedBinary`]), through `/proc/self/fd`, once it has checked that the
//! file is unchanged since (same file, length, modification and change times): a file renamed over
//! the path meanwhile is never run, and one written in place shows. Only a write in the instant
//! between that check and the exec itself could slip through, and only by the server's own user,
//! who can already change the database. Without `/proc`, it execs the path once the path still
//! names that very file.
//!
//! An exec that fails is decided again with that version marked as failed: a trial is then rolled
//! back (`exec_failed`), and anything else runs this binary. The failed exec left SIGPIPE at its
//! default ([`exec_failed`]), which `main` undoes. Only unix can exec; elsewhere this binary always
//! runs itself.
//!
//! **A rollback waits for commands.** Before the plan restores a snapshot, the launcher takes
//! `DATA_DIR/.cli.lock` exclusively ([`super::command_lock`]); while a command still has the
//! database open, it changes nothing and exits, and the next start tries again.

use std::ffi::OsString;
#[cfg(unix)]
use std::io::Write;
use std::process::{Command, ExitCode};
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(unix)]
use super::launcher::{self, Effect, Then};
use super::launcher::{ENV_LAUNCHED, ENV_LAUNCHER, ENV_LAUNCHER_FORMAT, ENV_TRIAL, Mode};
#[cfg(unix)]
use super::layout::{ReleaseVersion, VerifiedBinary};

/// `dev-tools` builds: the `LOREFORGE_DEV_VERSION` a launcher ran with when it started this process
/// (empty when it had none), so a restart can give the launcher back its own.
pub const ENV_DEV_LAUNCHER_VERSION: &str = "LOREFORGE_DEV_LAUNCHER_VERSION";
/// The variable through which a `dev-tools` build reports another version ([`crate::version`]).
pub const ENV_DEV_VERSION: &str = "LOREFORGE_DEV_VERSION";

/// What `main` does after [`launch`].
#[derive(Debug)]
pub enum Launch {
    /// Run this binary's own command.
    Continue,
    /// Exit now: the launcher refused, or couldn't do what it decided.
    Exit(ExitCode),
}

/// Runs the launcher for `args`, the arguments after the program's name. For `serve`, the caller
/// holds the serve lock already and keeps it: an exec releases it (the file is close-on-exec), and
/// the version started takes it again.
#[cfg(unix)]
pub fn launch(args: &[OsString], mode: Mode) -> Launch {
    let launched = launcher::is_launched(std::env::var_os(ENV_LAUNCHED).as_deref());
    if launcher::bypasses(mode, launched) {
        return Launch::Continue;
    }
    // A configuration this binary can't read: the command fails on it in a moment, or prints help.
    let Ok(data_dir) = crate::config::data_dir_from_env() else {
        return Launch::Continue;
    };
    let Some(image) = ReleaseVersion::parse(crate::version::current()) else {
        return Launch::Continue;
    };
    let layout = super::layout::Layout::new(&data_dir);
    let host = super::manifest::Host::this();
    let roots = super::keys::TrustRoots::embedded();
    // What a started version starts again to restart: this binary, by a path that names it.
    let own_path = std::env::current_exe().ok().or_else(|| {
        std::env::args_os()
            .next()
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
    });
    let mut failed_exec = None;
    // Each failed exec leaves fewer versions to start: three rounds are more than ever needed.
    for _ in 0..3 {
        let (disk, mut binaries) = launcher::observe_binaries(&layout, &image, &roots, &host);
        let inputs = launcher::Inputs {
            mode,
            launched,
            image: image.clone(),
            disk,
            failed_exec: failed_exec.take(),
            now_ms: crate::clock::now_ms(),
        };
        let plan = launcher::decide(&inputs);
        for note in &plan.notes {
            say(note);
        }
        if let Then::Exec { version, .. } = &plan.then
            && own_path.is_none()
        {
            // Not the release's fault: nothing is counted or rolled back for it.
            say(&format!(
                "can't start the installed update {version}: this binary's own path is unknown (is /proc \
                 mounted?), and a started version needs it to restart. Nothing was changed."
            ));
            return Launch::Exit(ExitCode::FAILURE);
        }
        // A restore replaces the database: no command may have it open meanwhile.
        let restores = plan
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::RemoveJournal | Effect::RestoreSnapshot(_)));
        let commands_away = if restores {
            match super::command_lock::try_exclusive(&data_dir) {
                Ok(held) => Some(held),
                Err(super::command_lock::CommandLockError::Held) => {
                    say(
                        "a command still has the database open, so the update can't be rolled back \
                         yet. Nothing was changed; the next start tries again.",
                    );
                    return Launch::Exit(ExitCode::FAILURE);
                }
                Err(err) => {
                    say(&format!(
                        "{err}, so a command started meanwhile isn't kept away from the rollback"
                    ));
                    None
                }
            }
        } else {
            None
        };
        if let Err(err) = launcher::apply(&data_dir, &plan.effects) {
            say(&format!(
                "{err}. Nothing was started; the next start tries again."
            ));
            return Launch::Exit(ExitCode::FAILURE);
        }
        drop(commands_away);
        match plan.then {
            Then::RunSelf => return Launch::Continue,
            Then::Refuse(message) => {
                let _ = writeln!(std::io::stderr(), "{message}");
                return Launch::Exit(ExitCode::FAILURE);
            }
            Then::Exec { version, trial } => {
                let path = layout.binary(&version);
                let err = match (binaries.remove(&version), &own_path) {
                    (Some(binary), Some(own)) => exec(&binary, &path, own.as_os_str(), &version, trial, args),
                    _ => std::io::Error::other("it was not verified"),
                };
                say(&format!(
                    "COULD NOT START THE INSTALLED UPDATE {version} ({}): {err}",
                    path.display()
                ));
                failed_exec = Some(version);
            }
        }
    }
    Launch::Continue
}

/// Elsewhere than on unix nothing is installed in the app: this binary always runs itself.
#[cfg(not(unix))]
pub fn launch(_args: &[OsString], _mode: Mode) -> Launch {
    Launch::Continue
}

/// Whether this process tried to exec an installed release, and that failed.
#[cfg(unix)]
static EXEC_FAILED: AtomicBool = AtomicBool::new(false);

/// Whether this process tried to exec an installed release, and that failed. Before it calls
/// `execve`, std resets SIGPIPE to its default for the program it starts, and doesn't put it back
/// when the exec fails: a process that goes on after that would be ended by a client that goes
/// away mid-response. `main` then catches SIGPIPE ([`catch_broken_pipes`]).
pub fn exec_failed() -> bool {
    #[cfg(unix)]
    {
        EXEC_FAILED.load(Ordering::SeqCst)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// Catches SIGPIPE for the rest of the process (tokio never lets a signal handler go), which comes
/// to what Rust's start-up sets, ignoring it: a write to a closed socket or pipe fails with `EPIPE`
/// and nothing ends. Needs the runtime.
#[cfg(unix)]
pub fn catch_broken_pipes() -> std::io::Result<()> {
    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::pipe()).map(drop)
}

/// The launcher's messages go to stderr: logging hasn't started yet. A stderr that can't be
/// written to stops nothing.
#[cfg(unix)]
fn say(message: &str) {
    let _ = writeln!(
        std::io::stderr(),
        "{} updates: {message}",
        loreforge_domain::brand::brand().product_name
    );
}

/// Replaces this process with `binary`, the file verified as `path` (see the module
/// documentation). Returns only when that failed.
#[cfg(unix)]
fn exec(
    binary: &VerifiedBinary,
    path: &std::path::Path,
    launcher: &std::ffi::OsStr,
    version: &ReleaseVersion,
    trial: bool,
    args: &[OsString],
) -> std::io::Error {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    match binary.unchanged() {
        Ok(true) => {}
        Ok(false) => return std::io::Error::other("it changed after it was verified, so it isn't run"),
        Err(err) => return err,
    }
    let program = if std::path::Path::new("/proc/self/fd").is_dir() {
        if binary.is_script() {
            // Its interpreter opens it again by that name, after the exec closed every file that
            // is close-on-exec. A binary needs no such thing.
            if let Err(err) = rustix::io::fcntl_setfd(binary.file(), rustix::io::FdFlags::empty()) {
                return err.into();
            }
        }
        std::path::PathBuf::from(format!("/proc/self/fd/{}", binary.file().as_raw_fd()))
    } else {
        match binary.is_at(path) {
            Ok(true) => path.to_owned(),
            Ok(false) => {
                return std::io::Error::other("it was replaced after it was verified, so it isn't run");
            }
            Err(err) => return err,
        }
    };
    let mut command = Command::new(program);
    command.args(args);
    if let Some(name) = std::env::args_os().next() {
        command.arg0(name);
    }
    launched_env(&mut command, launcher, version, trial);
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    let err = command.exec();
    EXEC_FAILED.store(true, Ordering::SeqCst);
    // Before anything is written: std has put SIGPIPE back to its default for the program it
    // meant to start, so a stderr whose reader is gone would end this process at the next note.
    catch_broken_pipes_now();
    err
}

/// [`catch_broken_pipes`] before `main` has a runtime: on a throwaway one, since the handler
/// outlives it. When even that fails, nothing else can be done.
#[cfg(unix)]
fn catch_broken_pipes_now() {
    let _ = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .and_then(|runtime| {
            let entered = runtime.enter();
            let caught = catch_broken_pipes();
            drop(entered);
            caught
        });
}

/// The environment of a version the launcher starts (see the module documentation).
pub fn launched_env(
    command: &mut Command,
    launcher: &std::ffi::OsStr,
    version: &impl std::fmt::Display,
    trial: bool,
) {
    launched_env_with(
        command,
        launcher,
        version,
        trial,
        std::env::var_os(ENV_DEV_VERSION),
    );
}

/// [`launched_env`], with the launcher's own `LOREFORGE_DEV_VERSION` given.
#[cfg_attr(not(feature = "dev-tools"), allow(unused_variables))]
fn launched_env_with(
    command: &mut Command,
    launcher: &std::ffi::OsStr,
    version: &impl std::fmt::Display,
    trial: bool,
    own_dev_version: Option<OsString>,
) {
    command
        .env(ENV_LAUNCHED, "1")
        .env(ENV_LAUNCHER, launcher)
        .env(ENV_LAUNCHER_FORMAT, crate::version::LAUNCHER_FORMAT.to_string());
    if trial {
        command.env(ENV_TRIAL, version.to_string());
    } else {
        command.env_remove(ENV_TRIAL);
    }
    #[cfg(feature = "dev-tools")]
    command
        .env(ENV_DEV_LAUNCHER_VERSION, own_dev_version.unwrap_or_default())
        .env(ENV_DEV_VERSION, version.to_string());
}

/// The restart after an install (ADR-141): replaces this process with the image's binary, the
/// launcher (`LOREFORGE_LAUNCHER` when a launcher started this process, else this binary), with
/// the arguments `args` and `argv[0]` this process started with and the launcher's environment
/// ([`restore_launcher_env`]), stdout and stderr flushed first. It decides again, and starts the
/// trial the install committed, or the version that ran. Whatever this process holds (the serve
/// lock, `.cli.lock`) is close-on-exec and let go by the exec. Returns only when the exec failed.
#[cfg(unix)]
pub fn restart(arg0: Option<&std::ffi::OsStr>, args: &[OsString]) -> std::io::Error {
    use std::os::unix::process::CommandExt;

    let launched = launcher::is_launched(std::env::var_os(ENV_LAUNCHED).as_deref());
    let program = std::env::var_os(ENV_LAUNCHER)
        .filter(|path| launched && !path.is_empty())
        .map(std::path::PathBuf::from)
        .map_or_else(std::env::current_exe, Ok);
    let program = match program {
        Ok(program) => program,
        Err(err) => return err,
    };
    let mut command = Command::new(program);
    command.args(args);
    if let Some(arg0) = arg0 {
        command.arg0(arg0);
    }
    restore_launcher_env(&mut command);
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    command.exec()
}

/// Nothing is installed in the app elsewhere than on unix, so nothing restarts into an update.
#[cfg(not(unix))]
pub fn restart(_arg0: Option<&std::ffi::OsStr>, _args: &[OsString]) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "restarting into an update is only supported on unix",
    )
}

/// Undoes [`launched_env`] on `command`, which starts the launcher (`LOREFORGE_LAUNCHER`) again,
/// as a restart after an install does: the launcher must decide as the image's binary, with its
/// own version.
pub fn restore_launcher_env(command: &mut Command) {
    restore_launcher_env_with(command, std::env::var_os(ENV_DEV_LAUNCHER_VERSION));
}

/// [`restore_launcher_env`], with this process's `LOREFORGE_DEV_LAUNCHER_VERSION` given.
#[cfg_attr(not(feature = "dev-tools"), allow(unused_variables))]
fn restore_launcher_env_with(command: &mut Command, dev_launcher_version: Option<OsString>) {
    for name in [ENV_LAUNCHED, ENV_LAUNCHER, ENV_LAUNCHER_FORMAT, ENV_TRIAL] {
        command.env_remove(name);
    }
    #[cfg(feature = "dev-tools")]
    if let Some(own) = dev_launcher_version {
        if own.is_empty() {
            command.env_remove(ENV_DEV_VERSION);
        } else {
            command.env(ENV_DEV_VERSION, own);
        }
        command.env_remove(ENV_DEV_LAUNCHER_VERSION);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;
    use std::ffi::OsStr;

    use super::*;

    fn envs(command: &Command) -> BTreeMap<String, Option<String>> {
        command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|value| value.to_string_lossy().into_owned()),
                )
            })
            .collect()
    }

    #[test]
    fn a_started_version_learns_who_started_it_and_whether_it_is_on_trial() {
        let mut command = Command::new("loreforge");
        launched_env_with(
            &mut command,
            OsStr::new("/usr/local/bin/loreforge"),
            &"9.9.9",
            true,
            None,
        );
        let set = envs(&command);
        assert_eq!(set[ENV_LAUNCHED].as_deref(), Some("1"));
        assert_eq!(set[ENV_LAUNCHER].as_deref(), Some("/usr/local/bin/loreforge"));
        assert_eq!(set[ENV_LAUNCHER_FORMAT].as_deref(), Some("1"));
        assert_eq!(set[ENV_TRIAL].as_deref(), Some("9.9.9"));
        #[cfg(feature = "dev-tools")]
        {
            assert_eq!(set[ENV_DEV_VERSION].as_deref(), Some("9.9.9"));
            assert_eq!(set[ENV_DEV_LAUNCHER_VERSION].as_deref(), Some(""));
        }
        #[cfg(not(feature = "dev-tools"))]
        {
            assert!(!set.contains_key(ENV_DEV_VERSION));
            assert!(!set.contains_key(ENV_DEV_LAUNCHER_VERSION));
        }

        let mut command = Command::new("loreforge");
        launched_env_with(
            &mut command,
            OsStr::new("/usr/local/bin/loreforge"),
            &"9.9.9",
            false,
            None,
        );
        assert_eq!(envs(&command)[ENV_TRIAL], None, "removed, not inherited");
    }

    #[test]
    fn a_restart_gives_the_launcher_back_its_own_environment() {
        for own in [None, Some("0.5.0")] {
            let mut command = Command::new("loreforge");
            launched_env_with(
                &mut command,
                OsStr::new("/usr/local/bin/loreforge"),
                &"9.9.9",
                true,
                own.map(OsString::from),
            );
            // What the started version then sees as its own environment.
            let inherited = envs(&command);

            let mut restart = Command::new("/usr/local/bin/loreforge");
            restore_launcher_env_with(
                &mut restart,
                inherited
                    .get(ENV_DEV_LAUNCHER_VERSION)
                    .cloned()
                    .flatten()
                    .map(OsString::from),
            );
            let set = envs(&restart);
            for name in [ENV_LAUNCHED, ENV_LAUNCHER, ENV_LAUNCHER_FORMAT, ENV_TRIAL] {
                assert_eq!(set[name], None, "{name} is removed");
            }
            #[cfg(feature = "dev-tools")]
            {
                // The version the launcher reported is its own again, never the one it started.
                assert_eq!(set[ENV_DEV_VERSION].as_deref(), own, "{own:?}");
                assert_eq!(set[ENV_DEV_LAUNCHER_VERSION], None);
            }
            #[cfg(not(feature = "dev-tools"))]
            assert!(!set.contains_key(ENV_DEV_VERSION));
        }
    }
}
