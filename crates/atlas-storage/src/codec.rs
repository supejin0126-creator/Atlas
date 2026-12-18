//! Safe SQLite encoding, decoding, and domain validation helpers.
//!
//! All numeric, timestamp, path, UUID, and enum-slug conversions are checked
//! explicitly so out-of-range or corrupt rows return structured [`AtlasError`]
//! values instead of silently truncating or panicking.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use chrono::{DateTime, Utc};

use atlas_core::{AtlasError, AtlasResult};

/// Allowed vocabulary study mode slugs (spec.md 12.4).
pub const VALID_STUDY_MODES: &[&str] = &[
    "flashcard",
    "multiple_choice",
    "subjective",
    "random",
    "wrong_review",
];

/// Allowed spaced-repetition schedule status slugs (spec.md 12.6).
pub const VALID_SCHEDULE_STATUSES: &[&str] = &["new", "learning", "due_for_review", "mastered"];

/// Allowed indexing job status slugs (spec.md 6.2 & 8.x).
pub const VALID_INDEX_JOB_STATUSES: &[&str] = &[
    "pending",
    "running",
    "paused",
    "completed",
    "cancelled",
    "failed",
];

/// Formats a UTC timestamp as a fixed-width RFC 3339 string (`YYYY-MM-DDTHH:MM:SS.NNNNNNNNNZ`)
/// so SQLite `TEXT` comparisons (`<=`, `ORDER BY`) match chronological order exactly.
#[must_use]
pub fn format_timestamp(dt: &DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

/// Formats an optional UTC timestamp for SQLite storage.
#[must_use]
pub fn format_opt_timestamp(dt: Option<&DateTime<Utc>>) -> Option<String> {
    dt.map(format_timestamp)
}

/// Parses an RFC 3339 timestamp read from SQLite into UTC.
pub fn parse_timestamp(raw: &str, field: &str) -> AtlasResult<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| AtlasError::Storage(format!("corrupt RFC3339 timestamp in '{field}': {e}")))
}

/// Parses an optional RFC 3339 timestamp read from SQLite into UTC.
pub fn parse_opt_timestamp(raw: Option<String>, field: &str) -> AtlasResult<Option<DateTime<Utc>>> {
    raw.map(|s| parse_timestamp(&s, field)).transpose()
}

/// Validates a local filesystem path as non-empty, NUL-free UTF-8 for SQLite storage.
pub fn path_to_sql<'a>(path: &'a Path, field: &str) -> AtlasResult<&'a str> {
    if path.as_os_str().is_empty() {
        return Err(AtlasError::Validation(format!(
            "path field '{field}' must not be empty"
        )));
    }
    let s = path.to_str().ok_or_else(|| {
        AtlasError::Validation(format!("path field '{field}' must be valid UTF-8"))
    })?;
    if s.trim().is_empty() {
        return Err(AtlasError::Validation(format!(
            "path field '{field}' must not be whitespace-only"
        )));
    }
    if s.contains('\0') {
        return Err(AtlasError::Validation(format!(
            "path field '{field}' must not contain NUL bytes"
        )));
    }
    Ok(s)
}

/// Decodes a SQLite path column into a [`PathBuf`], rejecting corrupt empty/NUL values.
pub fn sql_to_path(raw: String, field: &str) -> AtlasResult<PathBuf> {
    if raw.trim().is_empty() || raw.contains('\0') {
        return Err(AtlasError::Storage(format!(
            "corrupt path value in column '{field}'"
        )));
    }
    Ok(PathBuf::from(raw))
}

/// Converts a `u64` into SQLite `INTEGER` (`i64`) with overflow checking.
pub fn u64_to_i64(value: u64, field: &str) -> AtlasResult<i64> {
    i64::try_from(value).map_err(|_| {
        AtlasError::Validation(format!(
            "integer field '{field}' exceeds SQLite i64 maximum ({value})"
        ))
    })
}

/// Converts an optional `u64` into SQLite `INTEGER` (`i64`) with overflow checking.
pub fn opt_u64_to_i64(value: Option<u64>, field: &str) -> AtlasResult<Option<i64>> {
    value.map(|v| u64_to_i64(v, field)).transpose()
}

/// Converts a SQLite `INTEGER` (`i64`) into `u64`, rejecting negative values.
pub fn i64_to_u64(value: i64, field: &str) -> AtlasResult<u64> {
    u64::try_from(value).map_err(|_| {
        AtlasError::Storage(format!(
            "negative integer value ({value}) in unsigned column '{field}'"
        ))
    })
}

/// Converts an optional SQLite `INTEGER` (`i64`) into `Option<u64>`.
pub fn opt_i64_to_u64(value: Option<i64>, field: &str) -> AtlasResult<Option<u64>> {
    value.map(|v| i64_to_u64(v, field)).transpose()
}

/// Converts a `u32` into SQLite `INTEGER` (`i64`) losslessly.
#[must_use]
pub const fn u32_to_i64(value: u32) -> i64 {
    value as i64
}

/// Converts a SQLite `INTEGER` (`i64`) into `u32`, rejecting negative or overflowing values.
pub fn i64_to_u32(value: i64, field: &str) -> AtlasResult<u32> {
    u32::try_from(value).map_err(|_| {
        AtlasError::Storage(format!(
            "out-of-range u32 value ({value}) in column '{field}'"
        ))
    })
}

/// Converts a SQLite `INTEGER` (`i64`) into `u8`, rejecting out-of-range values.
pub fn i64_to_u8(value: i64, field: &str) -> AtlasResult<u8> {
    u8::try_from(value).map_err(|_| {
        AtlasError::Storage(format!(
            "out-of-range u8 value ({value}) in column '{field}'"
        ))
    })
}

/// Encodes a boolean as SQLite `INTEGER` (`0` or `1`).
#[must_use]
pub const fn bool_to_sql(value: bool) -> i64 {
    if value {
        1
    } else {
        0
    }
}

/// Decodes a SQLite `INTEGER` boolean (`0` or `1`), rejecting any other value.
pub fn sql_to_bool(value: i64, field: &str) -> AtlasResult<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(AtlasError::Storage(format!(
            "invalid boolean integer ({other}) in column '{field}'"
        ))),
    }
}

/// Parses a strongly-typed UUID domain identifier from a SQLite `TEXT` column.
pub fn parse_id<T>(raw: &str, field: &str) -> AtlasResult<T>
where
    T: FromStr,
    T::Err: fmt::Display,
{
    raw.parse::<T>()
        .map_err(|e| AtlasError::Storage(format!("corrupt UUID in column '{field}': {e}")))
}

/// Parses an optional strongly-typed UUID domain identifier from SQLite.
pub fn parse_opt_id<T>(raw: Option<String>, field: &str) -> AtlasResult<Option<T>>
where
    T: FromStr,
    T::Err: fmt::Display,
{
    raw.map(|s| parse_id::<T>(&s, field)).transpose()
}

/// Validates that a required text field is neither empty nor whitespace-only.
pub fn validate_non_empty<'a>(value: &'a str, field: &str) -> AtlasResult<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(AtlasError::Validation(format!(
            "field '{field}' must not be empty"
        )));
    }
    Ok(trimmed)
}

/// Validates an optional vocabulary difficulty rating (`1..=5`) for SQLite storage.
pub fn validate_difficulty(difficulty: Option<u8>) -> AtlasResult<Option<i64>> {
    match difficulty {
        None => Ok(None),
        Some(d) if (1..=5).contains(&d) => Ok(Some(i64::from(d))),
        Some(other) => Err(AtlasError::Validation(format!(
            "vocabulary difficulty must be in 1..=5, got {other}"
        ))),
    }
}

/// Decodes and validates an optional vocabulary difficulty rating (`1..=5`) from SQLite.
pub fn parse_opt_difficulty(raw: Option<i64>, field: &str) -> AtlasResult<Option<u8>> {
    match raw {
        None => Ok(None),
        Some(v) => {
            let d = i64_to_u8(v, field)?;
            if !(1..=5).contains(&d) {
                return Err(AtlasError::Storage(format!(
                    "corrupt difficulty value ({d}) in column '{field}': expected 1..=5"
                )));
            }
            Ok(Some(d))
        }
    }
}

/// Validates a vocabulary study mode slug against [`VALID_STUDY_MODES`].
pub fn validate_study_mode(mode: &str) -> AtlasResult<&str> {
    if VALID_STUDY_MODES.contains(&mode) {
        Ok(mode)
    } else {
        Err(AtlasError::Validation(format!(
            "invalid study mode '{mode}'; expected one of {}",
            VALID_STUDY_MODES.join(", ")
        )))
    }
}

/// Validates a learning schedule status slug against [`VALID_SCHEDULE_STATUSES`].
pub fn validate_schedule_status(status: &str) -> AtlasResult<&str> {
    if VALID_SCHEDULE_STATUSES.contains(&status) {
        Ok(status)
    } else {
        Err(AtlasError::Validation(format!(
            "invalid learning schedule status '{status}'; expected one of {}",
            VALID_SCHEDULE_STATUSES.join(", ")
        )))
    }
}

/// Validates an indexing job status slug against [`VALID_INDEX_JOB_STATUSES`].
pub fn validate_index_job_status(status: &str) -> AtlasResult<&str> {
    if VALID_INDEX_JOB_STATUSES.contains(&status) {
        Ok(status)
    } else {
        Err(AtlasError::Validation(format!(
            "invalid index job status '{status}'; expected one of {}",
            VALID_INDEX_JOB_STATUSES.join(", ")
        )))
    }
}

/// Maps a [`rusqlite::Error`] into [`AtlasError::Storage`] with operational context.
#[must_use]
pub fn map_sqlite_err(context: &str, err: rusqlite::Error) -> AtlasError {
    AtlasError::Storage(format!("{context}: {err}"))
}

#[cfg(test)]
mod tests {
    use atlas_core::{SoundId, VocabularyId};

    use super::*;

    #[test]
    fn timestamp_roundtrip_and_corruption_rejection() {
        let now = Utc::now();
        let encoded = format_timestamp(&now);
        let decoded = parse_timestamp(&encoded, "created_at").expect("parse rfc3339");
        assert_eq!(decoded, now);

        assert_eq!(
            parse_opt_timestamp(None, "finished_at").expect("none"),
            None
        );
        assert!(matches!(
            parse_timestamp("not-a-timestamp", "created_at"),
            Err(AtlasError::Storage(_))
        ));
    }

    #[test]
    fn path_validation_rejects_empty_whitespace_and_nul() {
        assert_eq!(
            path_to_sql(Path::new("/data/audio/click.mp3"), "file_path").expect("valid path"),
            "/data/audio/click.mp3"
        );
        assert!(matches!(
            path_to_sql(Path::new(""), "file_path"),
            Err(AtlasError::Validation(_))
        ));
        assert!(matches!(
            path_to_sql(Path::new("   "), "file_path"),
            Err(AtlasError::Validation(_))
        ));
        assert!(matches!(
            path_to_sql(Path::new("bad\0path.mp3"), "file_path"),
            Err(AtlasError::Validation(_))
        ));
        assert!(matches!(
            sql_to_path(String::new(), "file_path"),
            Err(AtlasError::Storage(_))
        ));
        assert!(matches!(
            sql_to_path("bad\0row".to_owned(), "file_path"),
            Err(AtlasError::Storage(_))
        ));
    }

    #[test]
    fn checked_integer_and_bool_conversions() {
        assert_eq!(u64_to_i64(42, "size_bytes").expect("u64->i64"), 42);
        assert!(matches!(
            u64_to_i64(u64::MAX, "size_bytes"),
            Err(AtlasError::Validation(_))
        ));

        assert_eq!(i64_to_u64(0, "size_bytes").expect("i64->u64"), 0);
        assert!(matches!(
            i64_to_u64(-1, "size_bytes"),
            Err(AtlasError::Storage(_))
        ));

        assert_eq!(u32_to_i64(u32::MAX), i64::from(u32::MAX));
        assert_eq!(i64_to_u32(10, "streak").expect("i64->u32"), 10);
        assert!(matches!(
            i64_to_u32(-5, "streak"),
            Err(AtlasError::Storage(_))
        ));
        assert!(matches!(
            i64_to_u32(i64::from(u32::MAX) + 1, "streak"),
            Err(AtlasError::Storage(_))
        ));

        assert_eq!(bool_to_sql(false), 0);
        assert_eq!(bool_to_sql(true), 1);
        assert!(!sql_to_bool(0, "is_favorite").expect("0->false"));
        assert!(sql_to_bool(1, "is_favorite").expect("1->true"));
        assert!(matches!(
            sql_to_bool(2, "is_favorite"),
            Err(AtlasError::Storage(_))
        ));
    }

    #[test]
    fn typed_id_parsing_and_validation_helpers() {
        let id = SoundId::new();
        let parsed: SoundId = parse_id(&id.to_string(), "id").expect("parse SoundId");
        assert_eq!(parsed, id);

        assert!(matches!(
            parse_id::<VocabularyId>("not-a-uuid", "vocabulary_id"),
            Err(AtlasError::Storage(_))
        ));
        assert_eq!(
            parse_opt_id::<SoundId>(None, "sound_id").expect("none id"),
            None
        );

        assert_eq!(
            validate_non_empty("  hello  ", "word").expect("ok"),
            "hello"
        );
        assert!(matches!(
            validate_non_empty("   ", "word"),
            Err(AtlasError::Validation(_))
        ));
    }

    #[test]
    fn difficulty_and_slug_validators() {
        for d in 1..=5 {
            assert_eq!(
                validate_difficulty(Some(d)).expect("valid"),
                Some(i64::from(d))
            );
            assert_eq!(
                parse_opt_difficulty(Some(i64::from(d)), "difficulty").expect("valid"),
                Some(d)
            );
        }
        assert_eq!(validate_difficulty(None).expect("none"), None);
        assert!(matches!(
            validate_difficulty(Some(0)),
            Err(AtlasError::Validation(_))
        ));
        assert!(matches!(
            validate_difficulty(Some(6)),
            Err(AtlasError::Validation(_))
        ));
        assert!(matches!(
            parse_opt_difficulty(Some(0), "difficulty"),
            Err(AtlasError::Storage(_))
        ));
        assert!(matches!(
            parse_opt_difficulty(Some(9), "difficulty"),
            Err(AtlasError::Storage(_))
        ));

        for mode in VALID_STUDY_MODES {
            assert_eq!(validate_study_mode(mode).expect("valid mode"), *mode);
        }
        assert!(matches!(
            validate_study_mode("unsupported"),
            Err(AtlasError::Validation(_))
        ));

        for status in VALID_SCHEDULE_STATUSES {
            assert_eq!(validate_schedule_status(status).expect("valid"), *status);
        }
        assert!(matches!(
            validate_schedule_status("unknown"),
            Err(AtlasError::Validation(_))
        ));

        for status in VALID_INDEX_JOB_STATUSES {
            assert_eq!(validate_index_job_status(status).expect("valid"), *status);
        }
        assert!(matches!(
            validate_index_job_status("stuck"),
            Err(AtlasError::Validation(_))
        ));
    }
}
