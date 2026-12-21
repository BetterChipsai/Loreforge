//! The Sourcebooks switch (ADR-147, ADR-153): whether the module is on, kept in the shared `modules`
//! table (ADR-144) under [`KEY`]. While it is off, every `/api/v1/rag` route answers 404, as in a
//! build without the module.
//!
//! - A row decides: `installed` is on, any other state is off. `installing` and `uninstalling` say
//!   that the module manager is at work; the installer settles them when its job ends.
//! - Without a row, the module is on exactly when `RAG_URL` and `RAG_TOKEN` are set by hand, so an
//!   install set up by hand before the switch existed keeps its module. One the manager installs
//!   always has a row.

use sqlx::{SqliteConnection, SqliteExecutor};

use super::Gateway;
use crate::repo::modules;

/// The module's key in the `modules` table.
pub const KEY: &str = "sourcebooks";

pub use crate::module_manager::{INSTALLING, UNINSTALLING, waiting};

/// Whether Sourcebooks is on. Read it for every use: the row changes by itself when an install or
/// uninstall ends.
pub async fn enabled(exec: impl SqliteExecutor<'_>, gateway: &Gateway) -> Result<bool, sqlx::Error> {
    Ok(decide(
        modules::find_state(exec, KEY).await?.as_deref(),
        gateway.is_manual(),
    ))
}

/// The model Sourcebooks answers with: the one the Assistant uses (the DM's pick, or the host's
/// `ASSISTANT_MODEL`), with its thinking (ADR-161). The service has none of its own.
pub async fn model(state: &crate::app::AppState) -> Result<super::client::RagModel, sqlx::Error> {
    let tuning = crate::chat::module::load_inputs(state).await?.tuning_now();
    Ok(super::client::RagModel {
        think: tuning.think.request_value(),
        name: tuning.model,
    })
}

/// Switches Sourcebooks on or off: the row decides from now on.
pub async fn set_enabled(conn: &mut SqliteConnection, enabled: bool, now: i64) -> Result<(), sqlx::Error> {
    let state = if enabled { "installed" } else { "not_installed" };
    modules::set_state(conn, KEY, state, now).await
}

fn decide(stored: Option<&str>, manual: bool) -> bool {
    match stored {
        Some(state) => state == "installed",
        None => manual,
    }
}

#[cfg(test)]
mod tests {
    use super::{decide, waiting};
    use crate::repo::modules::STATES;

    #[test]
    fn a_row_decides_and_without_one_the_configuration_does() {
        for manual in [false, true] {
            assert_eq!(decide(None, manual), manual);
            for state in STATES {
                assert_eq!(decide(Some(state), manual), state == "installed", "{state}");
            }
        }
    }

    #[test]
    fn only_installing_and_uninstalling_wait_for_the_manager() {
        assert!(!waiting(None));
        for state in STATES {
            assert_eq!(
                waiting(Some(state)),
                matches!(state, "installing" | "uninstalling"),
                "{state}"
            );
        }
    }
}
