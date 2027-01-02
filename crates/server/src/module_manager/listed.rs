//! The modules that come with the releases (ADR-163): which ones this Loreforge has pages for, the
//! handover of the signed module list to the manager, and the check before an install or update.
//!
//! - The manager installs only what a signed list names, and checks the signature itself. Loreforge
//!   passes on the signed file of the version that runs, as it was published.
//! - A version installed in the app has its file beside it: the follower hands that over at the
//!   start, once the update is confirmed. For a version that came with the image it is downloaded
//!   when a DM opens the check, never in the background and never with `UPDATE_CHECK=off`.
//! - A module being tried (`loreforge-modman try`) needs no list.
//! - The Assistant and Sourcebooks are such modules too. What sets them apart is here: they have a
//!   switch, and both ask the shared model server for the model the DM picked.

use std::cmp::Ordering;

use loreforge_domain::module_install::{
    ListedModuleView, ModuleCheckView, ModuleInstallerView, ModuleProblem,
};
use semver::Version;
use serde::{Deserialize, Serialize};

use super::{
    Failure, Installer, START_TIMEOUT, STATUS_TIMEOUT, Status, Supplies, model_download, waiting, with_json,
};
use crate::app::AppState;
use crate::http::ApiError;
use crate::repo::modules;
use crate::update::CheckFailed;
use crate::update::github::{CheckError, SignedRelease};
use crate::update::own_release::Installed;
use crate::version;

/// A module that comes with the releases and that this Loreforge has pages for. Its key names it at
/// the manager, in the `modules` table and in the web app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Listed(&'static str);

/// Every one of them. A key the manager or a release names counts for nothing unless it is here.
const LISTED: &[Listed] = &[
    Listed::ASSISTANT,
    #[cfg(feature = "rag")]
    Listed::SOURCEBOOKS,
    Listed::SPEECH,
];

impl Listed {
    /// The Assistant on a model server of its own: no service, only the shared model server.
    pub const ASSISTANT: Self = Self(crate::chat::module::KEY);
    #[cfg(feature = "rag")]
    pub const SOURCEBOOKS: Self = Self(crate::rag::module::KEY);
    /// Speech to text (ADR-164): a service of its own, without a language model or a switch.
    pub const SPEECH: Self = Self(crate::speech::KEY);

    pub const fn key(self) -> &'static str {
        self.0
    }

    #[cfg(feature = "rag")]
    fn is_sourcebooks(self) -> bool {
        self == Self::SOURCEBOOKS
    }

    #[cfg(not(feature = "rag"))]
    fn is_sourcebooks(self) -> bool {
        false
    }

    /// Whether it asks the shared model server for the model the DM picked (ADR-161).
    pub fn uses_language_model(self) -> bool {
        self == Self::ASSISTANT || self.is_sourcebooks()
    }

    /// Whether a DM switches it on and off besides installing it.
    pub fn has_switch(self) -> bool {
        self == Self::ASSISTANT || self.is_sourcebooks()
    }

    /// Whether the host set the service up by hand, so the module works without the manager.
    pub(super) fn is_by_hand(self, state: &AppState) -> bool {
        #[cfg(feature = "rag")]
        if self.is_sourcebooks() {
            return state.rag.is_manual();
        }
        self == Self::ASSISTANT && state.config.assistant.is_some()
    }

    /// What its install or update gets. Made or asked for before the write lock.
    pub async fn supplies(self, state: &AppState) -> Result<Supplies, ApiError> {
        let token = if self == Self::ASSISTANT {
            None
        } else {
            let data_dir = state.config.data_dir.clone();
            let token =
                tokio::task::spawn_blocking(move || super::token::service_token(&data_dir, self.key()))
                    .await
                    .map_err(ApiError::internal)?
                    .map_err(ApiError::internal)?;
            Some(token)
        };
        let model = match self.uses_language_model() {
            true => Some(model_download(state).await?),
            false => None,
        };
        Ok(Supplies { token, model })
    }

    /// The ones this binary knows: [`LISTED`], and in `dev-tools` builds the one
    /// `LOREFORGE_DEV_MODULE` names.
    pub(super) fn known() -> Vec<Self> {
        let known = LISTED.to_vec();
        #[cfg(feature = "dev-tools")]
        let known = known.into_iter().chain(dev::module()).collect();
        known
    }
}

/// `LOREFORGE_DEV_MODULE`: one more module, in `dev-tools` builds only, so a test can install one
/// that no release has.
#[cfg(feature = "dev-tools")]
mod dev {
    use std::sync::OnceLock;

    use loreforge_release::modules::Key;

    use super::Listed;

    pub(super) fn module() -> Option<Listed> {
        static MODULE: OnceLock<Option<String>> = OnceLock::new();
        MODULE
            .get_or_init(|| {
                let raw = std::env::var("LOREFORGE_DEV_MODULE").ok()?;
                let key = Key::parse(&raw).map(|key| key.to_string());
                match &key {
                    Some(key) => tracing::warn!(%key, "showing a development module (LOREFORGE_DEV_MODULE)"),
                    None => tracing::warn!(value = %raw, "LOREFORGE_DEV_MODULE is not a module's key; ignoring it"),
                }
                key
            })
            .as_deref()
            .map(Listed)
    }
}

/// The modules this server shows, with or without a manager.
pub fn known(state: &AppState) -> Vec<Listed> {
    state.installer().map_or_else(Listed::known, Installer::listed)
}

/// The module `key` names, or 404.
pub fn find(state: &AppState, key: &str) -> Result<Listed, ApiError> {
    known(state)
        .into_iter()
        .find(|listed| listed.key() == key)
        .ok_or(ApiError::not_found())
}

/// What the manager's status says of a listed module besides what every module has.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ListedStatus {
    installed_version: Option<String>,
    listed_version: Option<String>,
    #[serde(default)]
    update_available: bool,
    problem: Option<String>,
    #[serde(default)]
    trial: bool,
}

pub(super) fn problem(code: &str) -> ModuleProblem {
    match code {
        "manager_too_old" => ModuleProblem::ManagerTooOld,
        "no_image" => ModuleProblem::NoImage,
        "not_listed" => ModuleProblem::NotListed,
        _ => ModuleProblem::Other,
    }
}

fn short(version: Option<String>) -> Option<String> {
    version.map(|version| version.chars().take(40).collect())
}

impl Status {
    /// What a module looks like that the manager doesn't know: nothing of it is there.
    pub(super) fn absent() -> Self {
        let nothing = super::Stored {
            present: false,
            host_folder: false,
        };
        Self {
            state: "not_installed".to_owned(),
            library: nothing,
            models: nothing,
            job: None,
            components: Vec::new(),
            listed: None,
        }
    }

    fn is_trial(&self) -> bool {
        self.listed.as_ref().is_some_and(|listed| listed.trial)
    }

    /// Why the manager can't install or update the module now.
    fn problem(&self) -> Option<ModuleProblem> {
        match &self.listed {
            Some(listed) => listed.problem.as_deref().map(problem),
            None => Some(ModuleProblem::NotListed),
        }
    }
}

/// The manager's module list, beside the version of Loreforge that runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum List {
    /// This version's, or a newer one's: the manager refuses to go back.
    Current,
    Outdated,
    /// The manager is from before there were lists.
    Unknown,
}

#[derive(Deserialize)]
struct ReleaseBody {
    release: Option<Accepted>,
}

#[derive(Deserialize)]
struct Accepted {
    version: String,
}

#[derive(Serialize)]
struct SignedFile<'a> {
    manifest: &'a str,
    signature: &'a str,
}

/// An endpoint an older manager doesn't have.
fn no_endpoint(err: &Failure) -> bool {
    matches!(err, Failure::Refused { code, .. } if code == "not_found")
}

/// Whether a list accepted from `accepted` serves the Loreforge `running`.
fn list_from(accepted: Option<&str>, running: &str) -> List {
    let accepted = accepted.and_then(|version| Version::parse(version).ok());
    match (accepted, Version::parse(running)) {
        (Some(accepted), Ok(running)) if accepted.cmp_precedence(&running) != Ordering::Less => List::Current,
        _ => List::Outdated,
    }
}

impl Installer {
    /// The modules that come with the releases and that this Loreforge has pages for.
    pub fn listed(&self) -> Vec<Listed> {
        self.listed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// One more of them (tests).
    pub fn add_listed(&self, key: &'static str) {
        self.listed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Listed(key));
        self.list_due.store(true, std::sync::atomic::Ordering::Release);
    }

    async fn list(&self) -> Result<List, Failure> {
        let request = self
            .authorized(reqwest::Method::GET, self.endpoint(&["release"]))
            .await?;
        match self.call::<ReleaseBody>(request, STATUS_TIMEOUT).await {
            Ok(body) => Ok(list_from(
                body.release.as_ref().map(|release| release.version.as_str()),
                version::current(),
            )),
            Err(err) if no_endpoint(&err) => Ok(List::Unknown),
            Err(err) => Err(err),
        }
    }

    /// Hands `release` over as it was published. Returns what the manager's list is then.
    async fn hand_over(&self, release: &SignedRelease) -> Result<List, Failure> {
        let text = |bytes| {
            std::str::from_utf8(bytes)
                .map_err(|_| Failure::Malformed("the signed release file isn't text".to_owned()))
        };
        let file = SignedFile {
            manifest: text(release.manifest_bytes())?,
            signature: text(release.signature_bytes())?,
        };
        let request = self
            .authorized(reqwest::Method::PUT, self.endpoint(&["release"]))
            .await?;
        let answer = self
            .call::<ReleaseBody>(with_json(request, &file)?, START_TIMEOUT)
            .await;
        match answer {
            Ok(_) => {
                tracing::info!(version = %release.manifest().version, "the module manager has this version's module list");
                Ok(List::Current)
            }
            // It has a newer one: Loreforge went back to an older version.
            Err(Failure::Refused { code, .. }) if code == "release_older" => Ok(List::Current),
            Err(err) if no_endpoint(&err) => Ok(List::Unknown),
            Err(err) => Err(err),
        }
    }
}

/// Hands the running version's list over when it was installed in the app, so its file is here.
/// Returns whether that is settled: `false` means to try again later.
pub(super) async fn hand_over_installed(state: &AppState, installer: &Installer) -> bool {
    let release = match state.updates.installed_release().await {
        Installed::Here(release) => release,
        Installed::Not => return true,
        Installed::OnTrial => return false,
    };
    let handed_over = match installer.list().await {
        Ok(List::Outdated) => installer.hand_over(&release).await,
        settled => settled,
    };
    match handed_over {
        Ok(_) => true,
        // Asking again changes nothing, and the check tells the DM.
        Err(err @ Failure::Refused { .. }) => {
            tracing::warn!(error = %err, "the module manager refused this version's module list");
            true
        }
        Err(err) => {
            tracing::debug!(error = %err, "the module manager can't take the module list yet");
            false
        }
    }
}

/// The signed release that lists this version's modules couldn't be fetched.
fn list_unavailable(reason: String) -> ApiError {
    tracing::warn!(%reason, "this version's module list can't be fetched");
    ApiError::new(
        axum::http::StatusCode::SERVICE_UNAVAILABLE,
        "module_list_unavailable",
        "Loreforge couldn't get the list of this version's modules from GitHub.",
    )
}

/// It was fetched, but it doesn't verify or its list can't be used.
fn list_invalid(reason: &str) -> ApiError {
    tracing::error!(%reason, "this version's module list can't be used");
    ApiError::new(
        axum::http::StatusCode::BAD_GATEWAY,
        "module_list_invalid",
        "The list of this version's modules could not be verified, so nothing is installed from it.",
    )
}

/// Sees to it that the manager has the module list of the version that runs, downloading it if it
/// has to. Returns why it can't.
async fn bring_list(state: &AppState, installer: &Installer) -> Result<Option<ModuleProblem>, ApiError> {
    match installer.list().await.map_err(Failure::into_api)? {
        List::Current => return Ok(None),
        List::Unknown => return Ok(Some(ModuleProblem::ManagerTooOld)),
        List::Outdated => {}
    }
    let release = match state.updates.installed_release().await {
        Installed::Here(release) => *release,
        Installed::Not | Installed::OnTrial => match state.updates.download_own_release().await {
            Ok(Some(release)) => release,
            Ok(None) => return Ok(Some(ModuleProblem::NoRelease)),
            Err(CheckFailed::Off) => return Ok(Some(ModuleProblem::ChecksOff)),
            Err(CheckFailed::Check(CheckError::RateLimited { retry_after_secs })) => {
                return Err(ApiError::rate_limited(retry_after_secs));
            }
            Err(CheckFailed::Check(err @ CheckError::Unverified { .. })) => {
                return Err(list_invalid(&err.to_string()));
            }
            Err(CheckFailed::Check(CheckError::Unavailable(reason))) => return Err(list_unavailable(reason)),
        },
    };
    match installer.hand_over(&release).await {
        Ok(List::Unknown) => Ok(Some(ModuleProblem::ManagerTooOld)),
        Ok(_) => Ok(None),
        Err(Failure::Refused { code, message, .. })
            if matches!(code.as_str(), "release_invalid" | "release_modules_invalid") =>
        {
            Err(list_invalid(&message))
        }
        Err(err) => Err(err.into_api()),
    }
}

/// The check before an install or update: brings the manager this version's module list, unless the
/// module is being tried, and says what the install needs or why it can't be.
pub async fn check(
    state: &AppState,
    installer: &Installer,
    listed: Listed,
) -> Result<ModuleCheckView, ApiError> {
    let mut status = installer.status(listed).await.map_err(Failure::into_api)?;
    let mut problem = None;
    if !status.is_trial() {
        problem = bring_list(state, installer).await?;
        status = installer.status(listed).await.map_err(Failure::into_api)?;
    }
    let problem = problem.or_else(|| status.problem());
    let needs = match problem {
        Some(_) => None,
        None => {
            let model_bytes = match listed.uses_language_model() {
                true => model_download(state).await?.bytes,
                false => None,
            };
            Some(
                installer
                    .preflight(listed, model_bytes)
                    .await
                    .map_err(Failure::into_api)?
                    .into_view(),
            )
        }
    };
    Ok(ModuleCheckView {
        problem,
        version: status
            .listed
            .as_ref()
            .and_then(|l| short(l.listed_version.clone())),
        update_available: status.listed.as_ref().is_some_and(|l| l.update_available),
        needs,
    })
}

/// What a DM sees of a listed module: what the manager shows, with its row settled, and how its
/// versions stand.
pub async fn observe(
    state: &AppState,
    installer: &Installer,
    listed: Listed,
) -> Result<ModuleInstallerView, ApiError> {
    let Some(status) = super::ask(state, installer, listed).await? else {
        return Ok(ModuleInstallerView::unreachable());
    };
    let list = match installer.list().await {
        Ok(list) => list,
        Err(err) => {
            tracing::warn!(error = %err, "the module manager is unavailable");
            return Ok(ModuleInstallerView::unreachable());
        }
    };
    let row = modules::find_state(&state.db.reader, listed.key()).await?;
    let trial = status.is_trial();
    let known = status.listed.clone();
    let problem = match (list, &known) {
        (List::Unknown, _) => Some(ModuleProblem::ManagerTooOld),
        // The check brings the current list, which may well have it.
        (List::Outdated, _) if !trial => None,
        _ => status.problem(),
    };
    let mut view = super::shown(status);
    if view.reachable {
        view.listed = Some(ListedModuleView {
            installed_version: known.as_ref().and_then(|l| short(l.installed_version.clone())),
            listed_version: known.as_ref().and_then(|l| short(l.listed_version.clone())),
            update_available: known.as_ref().is_some_and(|l| l.update_available),
            problem,
            trial,
            list_outdated: list == List::Outdated && !trial,
            in_use: row.as_deref() == Some("installed") || waiting(row.as_deref()),
        });
    }
    Ok(view)
}

/// Why starting an install, update or uninstall of a listed module failed.
pub fn start_failed(err: Failure) -> ApiError {
    match err {
        Failure::Refused { code, message, .. }
            if matches!(
                code.as_str(),
                "unknown_module"
                    | "manager_too_old"
                    | "no_image"
                    | "not_listed"
                    | "not_installed"
                    | "up_to_date"
            ) =>
        {
            tracing::warn!(%code, %message, "the module manager can't do that now");
            ApiError::conflict(
                "module_not_available",
                "This module can't be installed or updated right now. Check it again.",
            )
        }
        err => err.into_api(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_serves_its_own_version_and_older_ones() {
        assert_eq!(list_from(None, "0.3.0"), List::Outdated);
        assert_eq!(list_from(Some("0.2.0"), "0.3.0"), List::Outdated);
        assert_eq!(list_from(Some("0.3.0"), "0.3.0"), List::Current);
        // Loreforge went back; the manager doesn't.
        assert_eq!(list_from(Some("0.10.0"), "0.9.0"), List::Current);
        assert_eq!(list_from(Some("not a version"), "0.3.0"), List::Outdated);
    }

    #[test]
    fn problems_the_manager_names_later_are_still_problems() {
        assert_eq!(problem("no_image"), ModuleProblem::NoImage);
        assert_eq!(problem("moon_phase"), ModuleProblem::Other);
    }

    /// The keys share the `modules` table with the switches of Loreforge's own modules.
    #[test]
    fn keys_are_valid_and_no_other_modules() {
        for listed in LISTED {
            let key = listed.key();
            assert!(loreforge_release::modules::Key::parse(key).is_some(), "{key}");
            assert!(
                ![
                    modules::AGENT_ACCESS,
                    modules::DM_SUGGESTIONS,
                    modules::DISCORD_RECORDER
                ]
                .contains(&key),
                "{key}"
            );
        }
    }
}
