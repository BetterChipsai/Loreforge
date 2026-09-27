//! First run (SPEC §3): while no account exists, the server logs a one-time setup URL. Only its
//! token's hash is kept, in memory; a restart issues a new one.

use std::sync::Mutex;

use crate::auth::tokens::Token;

#[derive(Debug, Default)]
pub struct SetupGate {
    token_hash: Mutex<Option<[u8; 32]>>,
}

impl SetupGate {
    /// Issues a fresh setup token and returns it (to be logged).
    pub fn arm(&self) -> Token {
        let token = Token::generate();
        *self.lock() = Some(token.hash());
        token
    }

    pub fn matches(&self, hash: &[u8; 32]) -> bool {
        self.lock().as_ref() == Some(hash)
    }

    pub fn disarm(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<[u8; 32]>> {
        // The guarded value is a plain hash; a poisoned lock still holds a consistent value.
        self.token_hash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
