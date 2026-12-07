//! The inputs the gateway accepts, checked the same way for the routes and the agent tools.

use super::client::{invalid_message, invalid_query};
use super::ids;
use crate::http::ApiError;

pub const MAX_QUERY: usize = 200;
pub const MAX_PICK: u8 = 10;
pub const MAX_MESSAGE: usize = 2000;

/// A lookup's query (trimmed, 1..=200 characters) and its pick (1..=10).
pub fn lookup(q: &str, pick: Option<u8>) -> Result<(&str, Option<u8>), ApiError> {
    let q = q.trim();
    if !(1..=MAX_QUERY).contains(&q.chars().count()) || pick.is_some_and(|p| !(1..=MAX_PICK).contains(&p)) {
        return Err(invalid_query());
    }
    Ok((q, pick))
}

/// A chat message (trimmed, 1..=2000 characters).
pub fn message(text: &str) -> Result<&str, ApiError> {
    let text = text.trim();
    if !(1..=MAX_MESSAGE).contains(&text.chars().count()) {
        return Err(invalid_message());
    }
    Ok(text)
}

/// An entity id; anything else is a 404, as for a missing one.
pub fn entity(id: &str) -> Result<&str, ApiError> {
    if ids::is_entity_id(id) {
        Ok(id)
    } else {
        Err(ApiError::not_found())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_trims_and_bounds_q() {
        assert_eq!(lookup("  ash  ", None).ok(), Some(("ash", None)));
        assert!(lookup("   ", None).is_err());
        assert!(lookup(&"a".repeat(200), None).is_ok());
        assert!(lookup(&"a".repeat(201), None).is_err());
        assert!(lookup(&"é".repeat(200), None).is_ok());
    }

    #[test]
    fn lookup_refuses_pick_zero_and_eleven() {
        assert!(lookup("ash", Some(0)).is_err());
        assert!(lookup("ash", Some(11)).is_err());
        assert!(lookup("ash", Some(1)).is_ok());
        assert!(lookup("ash", Some(10)).is_ok());
    }

    #[test]
    fn message_bounds() {
        assert!(message("").is_err());
        assert!(message("  ").is_err());
        assert_eq!(message(" hi ").ok(), Some("hi"));
        assert!(message(&"a".repeat(2000)).is_ok());
        assert!(message(&"a".repeat(2001)).is_err());
    }

    #[test]
    fn entity_ids_follow_the_contract() {
        assert!(entity("ash-wyrmling-p12").is_ok());
        for bad in ["", "Bad_Id!", "-x", "A", &"a".repeat(201)] {
            assert!(entity(bad).is_err(), "{bad}");
        }
    }
}
