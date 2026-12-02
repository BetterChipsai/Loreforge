//! The Sourcebooks switch (ADR-147): whether the module is on, kept in the shared `modules` table
//! (ADR-144) under [`KEY`]. While it is off, every `/api/v1/rag` route answers 404, as in a build
//! without the module.
//!
//! - A row decides: `installed` is on, any other state is off.
//! - Without a row, the module is on exactly when `RAG_URL` and `RAG_TOKEN` are set, so an install
//!   set up by hand before the switch existed keeps its module.

use sqlx::{SqliteConnection, SqliteExecutor};

use super::Gateway;
use crate::repo::modules;

/// The module's key in the `modules` table.
pub const KEY: &str = "sourcebooks";

/// Whether Sourcebooks is on.
pub async fn enabled(exec: impl SqliteExecutor<'_>, gateway: &Gateway) -> Result<bool, sqlx::Error> {
    Ok(decide(
        modules::find_state(exec, KEY).await?.as_deref(),
        gateway.is_configured(),
    ))
}

/// Switches Sourcebooks on or off: the row decides from now on.
pub async fn set_enabled(conn: &mut SqliteConnection, enabled: bool, now: i64) -> Result<(), sqlx::Error> {
    let state = if enabled { "installed" } else { "not_installed" };
    modules::set_state(conn, KEY, state, now).await
}

fn decide(stored: Option<&str>, configured: bool) -> bool {
    match stored {
        Some(state) => state == "installed",
        None => configured,
    }
}

#[cfg(test)]
mod tests {
    use super::decide;
    use crate::repo::modules::STATES;

    #[test]
    fn a_row_decides_and_without_one_the_configuration_does() {
        for configured in [false, true] {
            assert_eq!(decide(None, configured), configured);
            for state in STATES {
                assert_eq!(decide(Some(state), configured), state == "installed", "{state}");
            }
        }
    }
}
