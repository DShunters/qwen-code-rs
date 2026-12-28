//! Provider and model selection from settings/environment.

use std::fmt;

use qwen_types::secrets::SecretString;

use crate::{ConfigError, Settings};

/// Default model name used when none is configured.
pub const DEFAULT_MODEL: &str = "qwen-plus";

/// Fully resolved provider configuration (excluding environment-only API keys).
pub struct ResolvedProvider {
    /// Provider identifier.
    pub id: String,
    /// Base URL without trailing `/`.
    pub base_url: String,
    /// Embeddings base URL without trailing `/` (falls back to `base_url`).
    pub embeddings_base_url: String,
    /// Selected model.
    pub model: String,
    /// Embeddings model, if configured.
    pub embeddings_model: Option<String>,
    /// Inline embeddings API key, if configured separately.
    pub embeddings_api_key: Option<SecretString>,
    /// Wire protocol (`openai` supported).
    pub protocol: String,
    /// Inline API key from settings, if present.
    pub api_key: Option<SecretString>,
    /// Candidate environment variables to resolve an API key from.
    pub api_key_env: Vec<String>,
    /// First-payload timeout in milliseconds.
    pub first_payload_timeout_ms: u64,
    /// Stream idle timeout in milliseconds.
    pub stream_idle_timeout_ms: u64,
    /// Whether private endpoints are explicitly allowed.
    pub allow_private_endpoints: bool,
    /// Whether plain HTTP on localhost is explicitly allowed.
    pub allow_insecure_localhost: bool,
}

impl fmt::Debug for ResolvedProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ResolvedProvider")
            .field("id", &self.id)
            .field("base_url", &self.base_url)
            .field("embeddings_base_url", &self.embeddings_base_url)
            .field("model", &self.model)
            .field("embeddings_model", &self.embeddings_model)
            .field(
                "embeddings_api_key",
                &self.embeddings_api_key.as_ref().map(|_| "[REDACTED]"),
            )
            .field("protocol", &self.protocol)
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("api_key_env", &self.api_key_env)
            .field("first_payload_timeout_ms", &self.first_payload_timeout_ms)
            .field("stream_idle_timeout_ms", &self.stream_idle_timeout_ms)
            .field("allow_private_endpoints", &self.allow_private_endpoints)
            .field("allow_insecure_localhost", &self.allow_insecure_localhost)
            .finish()
    }
}

/// Resolves the active provider and model from settings, CLI overrides, and env.
pub fn resolve_provider(
    settings: &Settings,
    model_override: Option<&str>,
    provider_override: Option<&str>,
) -> Result<ResolvedProvider, ConfigError> {
    let requested_model = model_override
        .or(settings.model.name.as_deref())
        .map(str::to_owned);
    let mut model = requested_model;

    let mut provider_id = provider_override.map(str::to_owned);
    if let Some(requested) = model.as_deref()
        && let Some((prefix, rest)) = requested.split_once('/')
        && !prefix.is_empty()
        && settings.providers.contains_key(prefix)
    {
        provider_id.get_or_insert_with(|| prefix.to_string());
        model = Some(rest.to_string());
    }

    // Match a provider by its configured default/listed model.
    if provider_id.is_none()
        && let Some(requested) = model.as_deref()
    {
        if let Some((id, _)) = settings
            .providers
            .iter()
            .find(|(_, provider)| provider.model.as_deref() == Some(requested))
        {
            provider_id = Some(id.clone());
        } else if let Some((id, _)) = settings.providers.iter().find(|(_, provider)| {
            provider
                .models
                .iter()
                .any(|entry| model_entry_matches(entry, requested))
        }) {
            provider_id = Some(id.clone());
        }
    }

    // If only one provider is configured, use it.
    if provider_id.is_none() && settings.providers.len() == 1 {
        provider_id = settings.providers.keys().next().cloned();
    }

    // Environment-only provider fallback (base URL from env, never hardcoded).
    if provider_id.is_none() {
        let env_base = env_first(&["QWEN_BASE_URL", "OPENAI_BASE_URL"]);
        if let Some(base_url) = env_base {
            let id = "env".to_string();
            let env_candidates = env_key_candidates(&id);
            let base_url = base_url.trim_end_matches('/').to_string();
            let embeddings_base_url = env_first(&["QWEN_EMBEDDINGS_BASE_URL"]).map_or_else(
                || base_url.clone(),
                |value| value.trim_end_matches('/').to_string(),
            );
            return Ok(ResolvedProvider {
                id,
                base_url,
                embeddings_base_url,
                model: model.unwrap_or_else(|| DEFAULT_MODEL.to_string()),
                embeddings_model: env_first(&["QWEN_EMBEDDINGS_MODEL"]),
                embeddings_api_key: env_first(&["QWEN_EMBEDDINGS_API_KEY"])
                    .map(|key| SecretString::from(key.trim().to_string())),
                protocol: "openai".to_string(),
                api_key: None,
                api_key_env: env_candidates,
                first_payload_timeout_ms: 60_000,
                stream_idle_timeout_ms: 120_000,
                allow_private_endpoints: env_flag("QWEN_ALLOW_PRIVATE_ENDPOINTS"),
                allow_insecure_localhost: env_flag("QWEN_ALLOW_INSECURE_LOCALHOST"),
            });
        }
        return Err(ConfigError::Provider(
            "no provider configured: add providers.<id>.baseUrl in settings.json, pass --provider, or set QWEN_BASE_URL/OPENAI_BASE_URL".to_string(),
        ));
    }

    let id =
        provider_id.ok_or_else(|| ConfigError::Provider("no provider selected".to_string()))?;
    let provider = settings.providers.get(&id).ok_or_else(|| {
        ConfigError::Provider(format!(
            "provider '{id}' is not configured in settings.providers"
        ))
    })?;
    let base_url = provider
        .base_url
        .clone()
        .or_else(|| env_first(&["QWEN_BASE_URL", "OPENAI_BASE_URL"]))
        .ok_or_else(|| {
            ConfigError::Provider(format!(
                "provider '{id}' has no baseUrl and QWEN_BASE_URL/OPENAI_BASE_URL is unset"
            ))
        })?;
    let protocol = provider
        .protocol
        .clone()
        .unwrap_or_else(|| "openai".to_string())
        .to_ascii_lowercase();
    if protocol != "openai" {
        return Err(ConfigError::Provider(format!(
            "provider '{id}' uses unsupported protocol '{protocol}' (only openai-compatible is implemented)"
        )));
    }
    let selected_model = model
        .or_else(|| provider.model.clone())
        .or_else(|| provider.models.iter().find_map(model_entry_name))
        .unwrap_or_else(|| DEFAULT_MODEL.to_string());

    let api_key = provider
        .api_key
        .as_ref()
        .filter(|key| !key.trim().is_empty())
        .map(|key| SecretString::from(key.clone()));
    let embeddings_base_url = provider
        .embeddings_base_url
        .clone()
        .or_else(|| env_first(&["QWEN_EMBEDDINGS_BASE_URL"]))
        .unwrap_or_else(|| base_url.clone());
    let embeddings_api_key = provider
        .embeddings_api_key
        .as_ref()
        .filter(|key| !key.trim().is_empty())
        .map(|key| SecretString::from(key.clone()))
        .or_else(|| {
            env_first(&["QWEN_EMBEDDINGS_API_KEY"])
                .map(|key| SecretString::from(key.trim().to_string()))
        });
    let embeddings_model = provider
        .embeddings_model
        .clone()
        .or_else(|| env_first(&["QWEN_EMBEDDINGS_MODEL"]));

    Ok(ResolvedProvider {
        api_key_env: env_key_candidates(&id),
        id,
        base_url: base_url.trim_end_matches('/').to_string(),
        embeddings_base_url: embeddings_base_url.trim_end_matches('/').to_string(),
        embeddings_model,
        embeddings_api_key,
        model: selected_model,
        protocol,
        api_key,
        first_payload_timeout_ms: provider.first_payload_timeout_ms.unwrap_or(60_000),
        stream_idle_timeout_ms: provider.stream_idle_timeout_ms.unwrap_or(120_000),
        allow_private_endpoints: provider.allow_private_endpoints.unwrap_or(false),
        allow_insecure_localhost: provider.allow_insecure_localhost.unwrap_or(false),
    })
}

fn env_first(names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        std::env::var(name)
            .ok()
            .filter(|value| !value.trim().is_empty())
    })
}

fn env_flag(name: &str) -> bool {
    std::env::var(name).is_ok_and(|value| matches!(value.as_str(), "1" | "true" | "TRUE" | "yes"))
}

fn env_key_candidates(provider_id: &str) -> Vec<String> {
    let sanitized: String = provider_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_uppercase()
            } else {
                '_'
            }
        })
        .collect();
    let mut candidates = vec![format!("{sanitized}_API_KEY")];
    for name in ["QWEN_API_KEY", "OPENAI_API_KEY", "DASHSCOPE_API_KEY"] {
        if !candidates.iter().any(|candidate| candidate == name) {
            candidates.push(name.to_string());
        }
    }
    candidates
}

fn model_entry_name(entry: &serde_json::Value) -> Option<String> {
    match entry {
        serde_json::Value::String(name) => Some(name.clone()),
        serde_json::Value::Object(map) => map
            .get("id")
            .or_else(|| map.get("name"))
            .and_then(|value| value.as_str())
            .map(str::to_owned),
        _ => None,
    }
}

fn model_entry_matches(entry: &serde_json::Value, requested: &str) -> bool {
    model_entry_name(entry).as_deref() == Some(requested)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderSettings;

    #[test]
    fn selects_provider_by_model_prefix() {
        let mut settings = Settings::default();
        settings.providers.insert(
            "acme".to_string(),
            ProviderSettings {
                base_url: Some("https://api.example.com/v1".to_string()),
                model: Some("m1".to_string()),
                ..ProviderSettings::default()
            },
        );
        let resolved = resolve_provider(&settings, Some("acme/m2"), None).unwrap();
        assert_eq!(resolved.id, "acme");
        assert_eq!(resolved.model, "m2");
        assert_eq!(resolved.base_url, "https://api.example.com/v1");
    }

    #[test]
    fn resolves_separate_embeddings_endpoint() {
        let mut settings = Settings::default();
        settings.providers.insert(
            "default".to_string(),
            ProviderSettings {
                base_url: Some("https://llm.example.com/v1/".to_string()),
                embeddings_base_url: Some("https://embed.example.com/v1/".to_string()),
                embeddings_model: Some("embed-1".to_string()),
                embeddings_api_key: Some("embed-secret".to_string()),
                ..ProviderSettings::default()
            },
        );
        let resolved = resolve_provider(&settings, None, Some("default")).unwrap();
        assert_eq!(resolved.base_url, "https://llm.example.com/v1");
        assert_eq!(resolved.embeddings_base_url, "https://embed.example.com/v1");
        assert_eq!(resolved.embeddings_model.as_deref(), Some("embed-1"));
        assert!(resolved.embeddings_api_key.is_some());
        assert!(!format!("{resolved:?}").contains("embed-secret"));

        let fallback = settings.providers.get_mut("default").unwrap();
        fallback.embeddings_base_url = None;
        let resolved = resolve_provider(&settings, None, Some("default")).unwrap();
        assert_eq!(resolved.embeddings_base_url, "https://llm.example.com/v1");
    }

    #[test]
    fn rejects_unsupported_protocol() {
        let mut settings = Settings::default();
        settings.providers.insert(
            "x".to_string(),
            ProviderSettings {
                base_url: Some("https://x".to_string()),
                protocol: Some("gemini".to_string()),
                ..ProviderSettings::default()
            },
        );
        assert!(resolve_provider(&settings, None, Some("x")).is_err());
    }
}
