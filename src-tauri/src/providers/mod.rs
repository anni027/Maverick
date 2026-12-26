//! Unified provider-plugin system.
//!
//! Every backend implements [`Provider`] and the agent loop depends only on
//! that trait, so backends are interchangeable. The built-in backends are the
//! two native HTTP families (OpenAI-compatible and Anthropic-compatible);
//! [`ProviderRegistry`] takes any `Arc<dyn Provider>`.
//!
//! The wire format is the `xai-grok-sampling-types` vocabulary:
//! `ConversationRequest` in, `ConversationResponse` (assistant text +
//! [`ToolCall`](xai_grok_sampling_types::ToolCall)) out.

pub mod anthropic;
pub mod catalog;
pub mod openai;
pub mod provider;
pub mod registry;

pub use anthropic::AnthropicProvider;
pub use catalog::{ModelProfile, model_profile};
pub use openai::OpenAiProvider;
pub use provider::{
    Provider, ProviderCapabilities, ProviderConfig, ProviderInfo, ProviderInfoDto, ProviderKind,
};
pub use registry::ProviderRegistry;

use std::sync::Arc;

/// Defaults for each provider family.
pub fn default_provider_config(id: &str) -> (String, String) {
    match id {
        "openai" => (
            "https://api.openai.com/v1".to_string(),
            "gpt-4o".to_string(),
        ),
        "anthropic" => (
            "https://api.anthropic.com/v1".to_string(),
            "claude-3-5-sonnet-20240620".to_string(),
        ),
        _ => (
            "https://api.openai.com/v1".to_string(),
            "gpt-4o".to_string(),
        ),
    }
}

/// Normalize base URL ensuring correct /v1 prefix for endpoints that require it.
pub fn normalize_base_url(id: &str, base: &str) -> String {
    let trimmed = base.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return default_provider_config(id).0;
    }
    match id {
        "openai" => {
            if trimmed == "https://api.openai.com" || trimmed == "http://api.openai.com" {
                "https://api.openai.com/v1".to_string()
            } else {
                trimmed.to_string()
            }
        }
        "anthropic" => {
            if trimmed == "https://api.anthropic.com" || trimmed == "http://api.anthropic.com" {
                "https://api.anthropic.com/v1".to_string()
            } else {
                trimmed.to_string()
            }
        }
        _ => {
            if trimmed == "http://localhost:11434" || trimmed == "http://127.0.0.1:11434" {
                format!("{trimmed}/v1")
            } else {
                trimmed.to_string()
            }
        }
    }
}

/// Create a provider for an id with optional API key + base_url/model/kind overrides.
/// For unknown ids (custom), creates OpenAI- or Anthropic-compatible based on kind.
pub fn create_provider(
    id: &str,
    api_key: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    kind: Option<String>,
) -> Option<Arc<dyn Provider>> {
    let (def_base, def_model) = default_provider_config(id);
    let raw_base = base_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(def_base);
    let base = normalize_base_url(id, &raw_base);
    let mdl = model.filter(|s| !s.trim().is_empty()).unwrap_or(def_model);
    // For custom ids, respect explicit kind if provided
    let effective_kind = kind.as_deref().unwrap_or(id);
    // The xAI provider was removed: a stale "xai" id must fail loudly
    // (None) rather than fall through and misbuild as OpenAI-compatible.
    if id == "xai" {
        return None;
    }
    // The subprocess/MCP provider runtimes were removed with them: a stored
    // `kind` of "subprocess"/"mcp" must fail loudly instead of silently
    // misbuilding as OpenAI-compatible against a meaningless base URL.
    if matches!(kind.as_deref(), Some("subprocess") | Some("mcp")) {
        return None;
    }
    match id {
        // Built-in OpenAI uses the Responses API (prompt caching + cache key);
        // custom OpenAI-compatible servers stay on ChatCompletions.
        "openai" => Some(Arc::new(OpenAiProvider::new(api_key, base, mdl, true))),
        "anthropic" => Some(Arc::new(AnthropicProvider::new(api_key, base, mdl))),
        _ => {
            if effective_kind == "anthropic" {
                Some(Arc::new(AnthropicProvider::new(api_key, base, mdl)))
            } else {
                // Custom OpenAI-compatible (e.g. ollama, together, groq, local)
                Some(Arc::new(OpenAiProvider::new(api_key, base, mdl, false)))
            }
        }
    }
}

/// Build a ProviderInfo for a provider id + api_key + overrides. Used for registry.
/// `kind` is used for custom providers (`openai`/`anthropic`); for known ids it is ignored.
pub fn provider_info_for(
    id: &str,
    api_key: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    kind: Option<String>,
) -> Option<ProviderInfo> {
    provider_info_for_with_kind(id, api_key, base_url, model, kind)
}

pub fn provider_info_for_with_kind(
    id: &str,
    api_key: Option<String>,
    base_url: Option<String>,
    model: Option<String>,
    kind: Option<String>,
) -> Option<ProviderInfo> {
    let provider = create_provider(
        id,
        api_key.clone(),
        base_url.clone(),
        model.clone(),
        kind.clone(),
    )?;
    let (def_base, def_model) = default_provider_config(id);
    let raw_base = base_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(def_base);
    let base = normalize_base_url(id, &raw_base);
    let mdl = model
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| def_model);
    // Use the resolved base/model for the displayed config (so UI shows effective values)
    // ("xai" never reaches here: `create_provider` above already returns
    // None for the removed provider.)
    let (kind_enum, name, config) = match id {
        "openai" => (
            ProviderKind::OpenAi,
            "OpenAI".to_string(),
            ProviderConfig::Http {
                base_url: base,
                api_key,
            },
        ),
        "anthropic" => (
            ProviderKind::Anthropic,
            "Anthropic".to_string(),
            ProviderConfig::Http {
                base_url: base,
                api_key,
            },
        ),
        _ => {
            let is_anthropic = kind.as_deref() == Some("anthropic");
            let display_name = if is_anthropic {
                format!("{} (Anthropic-compat)", id)
            } else {
                format!("{} (OpenAI-compat)", id)
            };
            let k = if is_anthropic {
                ProviderKind::Anthropic
            } else {
                ProviderKind::OpenAi
            };
            (
                k,
                display_name,
                ProviderConfig::Http {
                    base_url: base,
                    api_key,
                },
            )
        }
    };
    let _ = mdl;
    Some(ProviderInfo {
        id: id.to_string(),
        name,
        kind: kind_enum,
        provider,
        config,
    })
}

/// Helper for simple provider creation without base_url/model overrides.
pub fn provider_info_for_simple(id: &str, api_key: Option<String>) -> Option<ProviderInfo> {
    provider_info_for(id, api_key, None, None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_provider_config_includes_v1() {
        // The removed "xai" id falls back to the OpenAI-compatible defaults.
        let (xai_base, xai_model) = default_provider_config("xai");
        assert_eq!(xai_base, "https://api.openai.com/v1");
        assert_eq!(xai_model, "gpt-4o");

        let (openai_base, openai_model) = default_provider_config("openai");
        assert_eq!(openai_base, "https://api.openai.com/v1");
        assert_eq!(openai_model, "gpt-4o");

        let (anthropic_base, anthropic_model) = default_provider_config("anthropic");
        assert_eq!(anthropic_base, "https://api.anthropic.com/v1");
        assert_eq!(anthropic_model, "claude-3-5-sonnet-20240620");
    }

    #[test]
    fn test_normalize_base_url() {
        assert_eq!(
            normalize_base_url("openai", "https://api.openai.com"),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            normalize_base_url("openai", "https://api.openai.com/"),
            "https://api.openai.com/v1"
        );
        assert_eq!(
            normalize_base_url("openai", "https://api.openai.com/v1"),
            "https://api.openai.com/v1"
        );
        // Removed provider: no special-casing, passes through untouched.
        assert_eq!(
            normalize_base_url("xai", "https://api.x.ai"),
            "https://api.x.ai"
        );
        assert_eq!(
            normalize_base_url("anthropic", "https://api.anthropic.com"),
            "https://api.anthropic.com/v1"
        );
        assert_eq!(
            normalize_base_url("ollama", "http://localhost:11434"),
            "http://localhost:11434/v1"
        );
        assert_eq!(
            normalize_base_url("ollama", "http://localhost:11434/v1"),
            "http://localhost:11434/v1"
        );
        assert_eq!(
            normalize_base_url("custom", "https://api.together.xyz/v1"),
            "https://api.together.xyz/v1"
        );
    }

    #[tokio::test]
    async fn test_provider_model_reporting() {
        let openai =
            create_provider("openai", None, None, Some("gpt-4o-mini".to_string()), None).unwrap();
        assert_eq!(openai.model(), "gpt-4o-mini");

        let anthropic = create_provider(
            "anthropic",
            None,
            None,
            Some("claude-3-opus".to_string()),
            None,
        )
        .unwrap();
        assert_eq!(anthropic.model(), "claude-3-opus");
    }

    /// Native context windows (§5.6-E) match the sampler configs so
    /// compaction thresholds track the real model.
    #[tokio::test]
    async fn test_provider_context_windows() {
        let openai = create_provider("openai", None, None, None, None).unwrap();
        assert_eq!(openai.context_window(), 128_000);

        let anthropic = create_provider("anthropic", None, None, None, None).unwrap();
        assert_eq!(anthropic.context_window(), 200_000);
    }

    #[test]
    fn test_removed_xai_id_fails_closed() {
        // A stale "xai" id must refuse (None), never misbuild as
        // OpenAI-compatible with the wrong endpoint.
        assert!(create_provider("xai", None, None, None, None).is_none());
        assert!(provider_info_for("xai", None, None, None, None).is_none());
    }
}
