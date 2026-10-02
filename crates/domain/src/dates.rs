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
    #[error("a date without parts needs a sort key within ±10^15")]
    InvalidSortKey,
}

/// The structured form of a date. Months and days are optional ("the year 1492"). They are read as
/// any whole number and checked afterwards, so a month of 300 is an invalid date in the field it
/// was sent for, not a malformed request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DateParts {
    pub year: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub month: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<i64>,
}

impl DateParts {
    const MAX_YEAR: i64 = 1_000_000_000;

    fn check(self) -> Result<Self, DateError> {
        let month_ok = self.month.is_none_or(|month| (1..=99).contains(&month));
        let day_ok = match self.day {
            None => true,
            Some(day) => self.month.is_some() && (1..=99).contains(&day),
        };
        // A range, not `abs()`: `i64::MIN.abs()` overflows.
        let year_ok = (-Self::MAX_YEAR..=Self::MAX_YEAR).contains(&self.year);
        if year_ok && month_ok && day_ok {
            Ok(self)
        } else {
            Err(DateError::InvalidParts)
        }
    }

    /// `year * 10000 + month * 100 + day`, with a missing month or day counting as 0, so "1492"
    /// sorts before "Mirtul 1492", which sorts before "3 Mirtul 1492". Checked parts stay far inside
    /// [`InWorldDate::SORT_KEY_LIMIT`]; unchecked ones saturate instead of overflowing.
    pub fn sort_key(self) -> i64 {
        self.year
            .saturating_mul(10_000)
            .saturating_add(self.month.unwrap_or(0).saturating_mul(100))
            .saturating_add(self.day.unwrap_or(0))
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
    /// The largest sort key a free-text date may carry: below JavaScript's 2^53, so the web app
    /// reads it exactly and can send it back unchanged (the same bound as sheet numbers).
    pub const SORT_KEY_LIMIT: i64 = 1_000_000_000_000_000;

    /// Checks and normalizes a date from input: the display text is trimmed, and structured parts
    /// override whatever `sortKey` was sent. Without parts, the sent key must lie within
    /// ±[`Self::SORT_KEY_LIMIT`].
    pub fn validate(mut self) -> Result<Self, DateError> {
        let display = self.display.split_whitespace().collect::<Vec<_>>().join(" ");
        let length = display.chars().count();
        if !(1..=100).contains(&length) || display.chars().any(char::is_control) {
            return Err(DateError::InvalidDisplay);
        }
        self.display = display;
        match self.parts {
            Some(parts) => self.sort_key = parts.check()?.sort_key(),
            None if !(-Self::SORT_KEY_LIMIT..=Self::SORT_KEY_LIMIT).contains(&self.sort_key) => {
                return Err(DateError::InvalidSortKey);
            }
            None => {}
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
        // Months and days are read as any number and bounded afterwards: a month of 300 is a bad
        // date, not a malformed request.
        let month_300: DateParts =
            serde_json::from_value(serde_json::json!({"year": 1, "month": 300})).unwrap();
        assert_eq!(
            date("x", Some(month_300), 0).validate(),
            Err(DateError::InvalidParts)
        );
        let negative_day: DateParts =
            serde_json::from_value(serde_json::json!({"year": 1, "month": 2, "day": -1})).unwrap();
        assert_eq!(
            date("x", Some(negative_day), 0).validate(),
            Err(DateError::InvalidParts)
        );
        for year in [i64::MIN, i64::MAX, -1_000_000_001, 1_000_000_001] {
            let parts = DateParts {
                year,
                month: None,
                day: None,
            };
            assert_eq!(
                date("x", Some(parts), 0).validate(),
                Err(DateError::InvalidParts),
                "{year}"
            );
        }
    }

    #[test]
    fn free_text_sort_keys_stay_within_what_javascript_reads_exactly() {
        let limit = InWorldDate::SORT_KEY_LIMIT;
        for key in [limit, -limit, 0] {
            assert_eq!(date("Long ago", None, key).validate().unwrap().sort_key, key);
        }
        for key in [limit + 1, -limit - 1, i64::MAX, i64::MIN] {
            assert_eq!(
                date("Long ago", None, key).validate(),
                Err(DateError::InvalidSortKey),
                "{key}"
            );
        }
        // Parts override any sent key, and the keys they give always fit.
        let earliest = DateParts {
            year: -1_000_000_000,
            month: Some(99),
            day: Some(99),
        };
        let checked = date("The first dawn", Some(earliest), i64::MAX)
            .validate()
            .unwrap();
        assert!(checked.sort_key.abs() <= limit, "{}", checked.sort_key);
    }
}
