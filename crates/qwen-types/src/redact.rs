//! Secret redaction for logs, errors, snapshots, and telemetry.

use std::sync::LazyLock;

use regex::Regex;

static BEARER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(bearer\s+)[A-Za-z0-9._~+/=-]{4,}").ok());
static API_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)((?:api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|token|secret|password)\s*[:=]\s*["']?)[^\s"',}]{4,}"#,
    )
    .ok()
});
static TOKEN_PREFIX_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\b(?:sk|pk|ghp|gho|ghu|ghs|xox[baprs])-[A-Za-z0-9_-]{8,}\b").ok()
});
static AUTH_HEADER_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"(?i)(authorization\s*[:=]\s*["']?(?:bearer\s+|basic\s+|token\s+)?)[^\s"',}]+"#)
        .ok()
});

/// Replaces common credential patterns in `input` with `[REDACTED]`.
///
/// This is defense-in-depth: call sites must still avoid constructing strings
/// containing secrets in the first place.
pub fn redact_secrets(input: &str) -> String {
    let mut out = input.to_string();
    if let Some(re) = AUTH_HEADER_RE.as_ref() {
        out = re.replace_all(&out, "${1}[REDACTED]").into_owned();
    }
    if let Some(re) = BEARER_RE.as_ref() {
        out = re.replace_all(&out, "${1}[REDACTED]").into_owned();
    }
    if let Some(re) = API_KEY_RE.as_ref() {
        out = re.replace_all(&out, "${1}[REDACTED]").into_owned();
    }
    if let Some(re) = TOKEN_PREFIX_RE.as_ref() {
        out = re.replace_all(&out, "[REDACTED]").into_owned();
    }
    out
}

/// Convenience wrapper for `serde_json::Value` string content.
pub fn redact_value(value: &serde_json::Value) -> serde_json::Value {
    match value {
        serde_json::Value::String(text) => serde_json::Value::String(redact_secrets(text)),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(redact_value).collect())
        }
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                let lower = key.to_ascii_lowercase();
                if lower.contains("apikey")
                    || lower.contains("api_key")
                    || lower == "authorization"
                    || lower.contains("token")
                    || lower.contains("secret")
                    || lower.contains("password")
                {
                    out.insert(
                        key.clone(),
                        serde_json::Value::String("[REDACTED]".to_string()),
                    );
                } else {
                    out.insert(key.clone(), redact_value(item));
                }
            }
            serde_json::Value::Object(out)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_common_patterns() {
        let input =
            "Authorization: Bearer abcdef123456 api_key=sk-secret1234567890 password: hunter2";
        let redacted = redact_secrets(input);
        assert!(!redacted.contains("abcdef123456"));
        assert!(!redacted.contains("sk-secret1234567890"));
        assert!(!redacted.contains("hunter2"));
        assert!(redacted.contains("[REDACTED]"));
    }

    #[test]
    fn redacts_json_fields_and_strings() {
        let value = serde_json::json!({
            "api_key": "sk-1234567890abcdef",
            "nested": {"Authorization": "Bearer abcdef123456"},
            "note": "token=abcd1234"
        });
        let redacted = redact_value(&value);
        let text = redacted.to_string();
        assert!(!text.contains("sk-1234567890abcdef"));
        assert!(!text.contains("abcdef123456"));
        assert!(!text.contains("abcd1234"));
        assert!(text.contains("[REDACTED]"));
    }
}
