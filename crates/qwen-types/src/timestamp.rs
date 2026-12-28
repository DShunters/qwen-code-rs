//! RFC 3339 timestamp helpers shared by persisted state and logs.

use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

/// Returns the current UTC timestamp.
pub fn now() -> OffsetDateTime {
    OffsetDateTime::now_utc()
}

/// Formats a timestamp as RFC 3339 with a safe fallback for out-of-range values.
pub fn format_rfc3339(timestamp: OffsetDateTime) -> String {
    timestamp
        .format(&Rfc3339)
        .unwrap_or_else(|_| timestamp.unix_timestamp().to_string())
}

/// Returns the current UTC timestamp formatted as RFC 3339.
pub fn now_rfc3339() -> String {
    format_rfc3339(now())
}
