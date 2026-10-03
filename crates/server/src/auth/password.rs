//! Password hashing with argon2id (SPEC §11). Hashing runs on the blocking pool behind a global
//! semaphore so a burst of logins cannot exhaust memory (ADR-029); unknown usernames are verified
//! against a dummy hash so response timing does not reveal which accounts exist.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _};
use argon2::{Algorithm, Argon2, Params, Version};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::http::ApiError;

/// OWASP minimum for argon2id: 19 MiB, 2 iterations, 1 lane.
const MEMORY_KIB: u32 = 19 * 1024;
const ITERATIONS: u32 = 2;
const LANES: u32 = 1;

/// How many hashes may run at once (each needs `MEMORY_KIB`).
const CONCURRENT_HASHES: u32 = 4;
/// How long a request waits for a hashing slot before getting a 429.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(5);

fn argon2() -> Argon2<'static> {
    let params = Params::new(MEMORY_KIB, ITERATIONS, LANES, None).expect("valid argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

#[derive(Debug, Clone)]
pub struct Passwords {
    permits: Arc<Semaphore>,
    /// How many hashes are waiting for a slot.
    queued: Arc<AtomicUsize>,
    dummy_hash: Arc<String>,
}

impl Default for Passwords {
    fn default() -> Self {
        Self::new()
    }
}

impl Passwords {
    pub fn new() -> Self {
        let dummy_hash = argon2()
            .hash_password(b"loreforge-dummy-password-for-timing")
            .expect("argon2 hashing succeeds")
            .to_string();
        Self {
            permits: Arc::new(Semaphore::new(CONCURRENT_HASHES as usize)),
            queued: Arc::new(AtomicUsize::new(0)),
            dummy_hash: Arc::new(dummy_hash),
        }
    }

    /// Takes every hashing slot until the permit is dropped, so other hashes wait (tests: stop a
    /// request between reading a stored hash and checking a password against it).
    pub async fn hold(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        Arc::clone(&self.permits)
            .acquire_many_owned(CONCURRENT_HASHES)
            .await
            .map_err(ApiError::internal)
    }

    /// How many hashes are waiting for a slot.
    pub fn queued(&self) -> usize {
        self.queued.load(Ordering::SeqCst)
    }

    pub async fn hash(&self, password: String) -> Result<String, ApiError> {
        let permit = self.acquire().await?;
        tokio::task::spawn_blocking(move || {
            // The permit lives exactly as long as the hash, even if the request is cancelled.
            let _permit = permit;
            argon2()
                .hash_password(password.as_bytes())
                .map(|hash| hash.to_string())
        })
        .await
        .map_err(ApiError::internal)?
        .map_err(|err| ApiError::internal(err.to_string()))
    }

    /// Verifies `password` against `stored`, or against the dummy hash when there is no account,
    /// so both paths cost the same.
    pub async fn verify(&self, password: String, stored: Option<String>) -> Result<bool, ApiError> {
        let permit = self.acquire().await?;
        let exists = stored.is_some();
        let phc = stored.unwrap_or_else(|| self.dummy_hash.as_str().to_owned());
        let matches = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            PasswordHash::new(&phc)
                .map(|parsed| argon2().verify_password(password.as_bytes(), &parsed).is_ok())
                .unwrap_or(false)
        })
        .await
        .map_err(ApiError::internal)?;
        Ok(exists && matches)
    }

    async fn acquire(&self) -> Result<OwnedSemaphorePermit, ApiError> {
        let _waiting = Waiting::join(&self.queued);
        match tokio::time::timeout(QUEUE_TIMEOUT, Arc::clone(&self.permits).acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            Ok(Err(closed)) => Err(ApiError::internal(closed)),
            Err(_elapsed) => Err(ApiError::busy()),
        }
    }
}

/// Counts one hash as waiting for as long as it lives, also when the request is cancelled.
struct Waiting<'a>(&'a AtomicUsize);

impl<'a> Waiting<'a> {
    fn join(queued: &'a AtomicUsize) -> Self {
        queued.fetch_add(1, Ordering::SeqCst);
        Self(queued)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hashes_verify_and_unknown_accounts_never_match() {
        let passwords = Passwords::new();
        let hash = passwords
            .hash("correct horse battery".into())
            .await
            .expect("hash");
        assert!(hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"));
        assert!(
            passwords
                .verify("correct horse battery".into(), Some(hash.clone()))
                .await
                .expect("verify")
        );
        assert!(
            !passwords
                .verify("wrong password!".into(), Some(hash))
                .await
                .expect("verify")
        );
        // The dummy password itself must not log anyone in.
        assert!(
            !passwords
                .verify("loreforge-dummy-password-for-timing".into(), None)
                .await
                .expect("verify")
        );
    }
}
