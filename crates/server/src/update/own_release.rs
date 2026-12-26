//! The signed file of the version that runs (ADR-163). It lists the modules that belong to this
//! version, and the module manager installs only what a signed list names, so Loreforge hands it
//! the file as it is.
//!
//! - A version installed in the app has it beside its binary ([`Updates::installed_release`]).
//! - A version that came with the image hasn't: it is downloaded from the version's own release
//!   ([`Updates::download_own_release`]), only when a DM asks, and never with `UPDATE_CHECK=off`.

use loreforge_domain::admin::UpdateCheckMode;
use semver::Version;

use super::github::{self, CheckError, SignedRelease};
use super::launch_state::{self, Stored};
use super::layout::{self, ReleaseVersion};
use super::{CheckFailed, Updates};
use crate::version;

/// What this server has of the running version's signed file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Installed {
    /// It was installed in the app.
    Here(Box<SignedRelease>),
    /// It came with the image, or its files don't verify.
    Not,
    /// It is an update still on trial, which may be rolled back: too early to tell others of it.
    OnTrial,
}

impl Updates {
    /// The signed file of the running version, when that was installed in the app. Reads the data
    /// folder, never the network.
    pub async fn installed_release(&self) -> Installed {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.installed_release_now())
            .await
            .unwrap_or(Installed::Not)
    }

    fn installed_release_now(&self) -> Installed {
        let layout = &self.inner.layout;
        let Some(running) = ReleaseVersion::parse(version::current()) else {
            return Installed::Not;
        };
        if let Ok(Stored::V1(state)) = launch_state::read(layout)
            && state.trial.is_some_and(|trial| trial.version == running)
        {
            return Installed::OnTrial;
        }
        match layout::signed_release(layout, &running, self.source().roots()) {
            Ok(Some(release)) => Installed::Here(Box::new(release)),
            Ok(None) => Installed::Not,
            Err(problem) => {
                tracing::warn!(version = %running, error = %problem, "the signed file of the running version can't be used");
                Installed::Not
            }
        }
    }

    /// The signed file of the running version from its release on GitHub, `None` when that version
    /// isn't published. It never changes, so it is downloaded once.
    pub async fn download_own_release(&self) -> Result<Option<SignedRelease>, CheckFailed> {
        if self.inner.mode == UpdateCheckMode::Off {
            return Err(CheckFailed::Off);
        }
        let (source, generation) = {
            let state = self.state();
            if let Some(release) = &state.own {
                return Ok(Some(release.clone()));
            }
            (state.source.clone(), state.generation)
        };
        let running = Version::parse(version::current())
            .map_err(|err| CheckError::Unavailable(format!("the running version can't be read: {err}")))?;
        let release = github::own_release(&source, &running).await?;
        let mut state = self.state();
        if state.generation == generation {
            state.own.clone_from(&release);
        }
        Ok(release)
    }
}
