//! In-world dates (SPEC §5.4): a free-text `display` ("3rd of Mirtul, 1492 DR") plus a `sortKey`
//! that orders dates. Structured input (year, month, day) computes the key; calendar definitions
//! that would give months names and lengths are later work (SPEC §13), so months and days are only
//! bounded numbers here.

use serde::{Deserialize, Serialize};

/// Why an in-world date was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DateError {
    #[error("a date needs a display text of 1–100 characters on one line")]
    InvalidDisplay,
    #[error("years are within ±1,000,000,000, months 1–99 and days 1–99, and a day needs a month")]
    InvalidParts,
}

/// The structured form of a date. Months and days are optional ("the year 1492").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DateParts {
    pub year: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<u8>,
}

impl DateParts {
    const MAX_YEAR: i64 = 1_000_000_000;

    fn check(self) -> Result<Self, DateError> {
        let month_ok = self.month.is_none_or(|month| (1..=99).contains(&month));
        let day_ok = match self.day {
            None => true,
            Some(day) => self.month.is_some() && (1..=99).contains(&day),
        };
        if self.year.abs() <= Self::MAX_YEAR && month_ok && day_ok {
            Ok(self)
        } else {
            Err(DateError::InvalidParts)
        }
    }

    /// `year * 10000 + month * 100 + day`, with a missing month or day counting as 0, so "1492"
    /// sorts before "Mirtul 1492", which sorts before "3 Mirtul 1492".
    pub fn sort_key(self) -> i64 {
        self.year * 10_000 + i64::from(self.month.unwrap_or(0)) * 100 + i64::from(self.day.unwrap_or(0))
    }
}

/// A date in the world's own calendar.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InWorldDate {
    /// Orders dates. Computed from `parts` when they are given.
    pub sort_key: i64,
    /// How the date reads, e.g. "3rd of Mirtul, 1492 DR".
    pub display: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<DateParts>,
}

impl InWorldDate {
    /// Checks and normalizes a date from input: the display text is trimmed, and structured parts
    /// override whatever `sortKey` was sent.
    pub fn validate(mut self) -> Result<Self, DateError> {
        let display = self.display.split_whitespace().collect::<Vec<_>>().join(" ");
        let length = display.chars().count();
        if !(1..=100).contains(&length) || display.chars().any(char::is_control) {
            return Err(DateError::InvalidDisplay);
        }
        self.display = display;
        if let Some(parts) = self.parts {
            self.sort_key = parts.check()?.sort_key();
        }
        Ok(self)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn date(display: &str, parts: Option<DateParts>, sort_key: i64) -> InWorldDate {
        InWorldDate {
            sort_key,
            display: display.to_owned(),
            parts,
        }
    }

    #[test]
    fn parts_compute_the_sort_key() {
        let parts = DateParts {
            year: 1492,
            month: Some(4),
            day: Some(3),
        };
        let checked = date(" 3rd of  Mirtul, 1492 DR ", Some(parts), 7)
            .validate()
            .unwrap();
        assert_eq!(checked.sort_key, 14_920_403);
        assert_eq!(checked.display, "3rd of Mirtul, 1492 DR");
    }

    #[test]
    fn coarser_dates_sort_first() {
        let key = |month, day| {
            DateParts {
                year: 1492,
                month,
                day,
            }
            .sort_key()
        };
        assert!(key(None, None) < key(Some(1), None));
        assert!(key(Some(1), None) < key(Some(1), Some(1)));
        assert!(
            DateParts {
                year: -3,
                month: Some(12),
                day: Some(30)
            }
            .sort_key()
                < key(None, None)
        );
    }

    #[test]
    fn free_text_dates_keep_their_key() {
        assert_eq!(
            date("Before the Sundering", None, -500)
                .validate()
                .unwrap()
                .sort_key,
            -500
        );
    }

    #[test]
    fn bad_dates_are_rejected() {
        assert_eq!(date("", None, 0).validate(), Err(DateError::InvalidDisplay));
        assert_eq!(
            date(&"x".repeat(101), None, 0).validate(),
            Err(DateError::InvalidDisplay)
        );
        let day_without_month = DateParts {
            year: 1,
            month: None,
            day: Some(2),
        };
        assert_eq!(
            date("x", Some(day_without_month), 0).validate(),
            Err(DateError::InvalidParts)
        );
        let month_zero = DateParts {
            year: 1,
            month: Some(0),
            day: None,
        };
        assert_eq!(
            date("x", Some(month_zero), 0).validate(),
            Err(DateError::InvalidParts)
        );
    }
}
