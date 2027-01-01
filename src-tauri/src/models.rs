// People Partner - Model Catalog
// Hardcoded catalog of available models per provider
//
// Key responsibilities:
// 1. List available models for each provider
// 2. Provide default model per provider
// 3. Look up model info (context window, max output, tier)

use serde::{Deserialize, Serialize};

// ============================================================================
// Types
// ============================================================================

/// Tier label for display in the UI
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ModelTier {
    Recommended,
    Premium,
    Fast,
}

/// Information about a single model
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub display_name: String,
    pub context_window: usize,
    pub max_output_tokens: u32,
    pub tier: ModelTier,
    pub is_default: bool,
    /// False when the model rejects or ignores a custom `temperature`.
    pub supports_temperature: bool,
}

// ============================================================================
// Catalog
// ============================================================================

/// Date the catalog below was last checked against each provider's model
/// and deprecation pages. Bump it whenever the entries are re-verified.
pub const CATALOG_LAST_VERIFIED: &str = "2027-01-01";

/// Get all available models for a given provider.
///
/// `max_output_tokens` is the cap the app sends, not the model's ceiling.
/// Every model listed here reasons before answering and counts that
/// reasoning against the cap, so the caps leave room for it.
pub fn models_for_provider(provider_id: &str) -> Vec<ModelInfo> {
    match provider_id {
        "anthropic" => vec![
            ModelInfo {
                id: "claude-sonnet-5-6".into(),
                display_name: "Claude Sonnet 5.6".into(),
                context_window: 1_000_000,
                max_output_tokens: 16_000,
                tier: ModelTier::Recommended,
                is_default: true,
                supports_temperature: false,
            },
            // Opus 5.6 is out, but it returns a 400 to any key whose organization
            // has zero data retention. Opus 5.5 has no such rule and is served
            // until at least September 2027, so it stays the Premium choice.
            ModelInfo {
                id: "claude-opus-5-5".into(),
                display_name: "Claude Opus 5.5".into(),
                context_window: 1_000_000,
                max_output_tokens: 16_000,
                tier: ModelTier::Premium,
                is_default: false,
                supports_temperature: false,
            },
            ModelInfo {
                id: "claude-haiku-5-5".into(),
                display_name: "Claude Haiku 5.5".into(),
                context_window: 1_000_000,
                max_output_tokens: 16_000,
                tier: ModelTier::Fast,
                is_default: false,
                supports_temperature: false,
            },
        ],
        "openai" => vec![
            ModelInfo {
                id: "gpt-6.2-sol".into(),
                display_name: "GPT-6.2 Sol".into(),
                context_window: 1_050_000,
                max_output_tokens: 16_000,
                tier: ModelTier::Recommended,
                is_default: true,
                supports_temperature: false,
            },
            ModelInfo {
                id: "gpt-6.3-astra".into(),
                display_name: "GPT-6.3 Astra".into(),
                context_window: 1_050_000,
                max_output_tokens: 16_000,
                tier: ModelTier::Premium,
                is_default: false,
                supports_temperature: false,
            },
            ModelInfo {
                id: "gpt-6-luna".into(),
                display_name: "GPT-6 Luna".into(),
                context_window: 1_050_000,
                max_output_tokens: 16_000,
                tier: ModelTier::Fast,
                is_default: false,
                supports_temperature: false,
            },
        ],
        "gemini" => vec![
            ModelInfo {
                id: "gemini-helium".into(),
                display_name: "Gemini Helium".into(),
                context_window: 1_048_576,
                max_output_tokens: 32_768,
                tier: ModelTier::Recommended,
                is_default: true,
                supports_temperature: false,
            },
            ModelInfo {
                id: "gemini-4-carbon".into(),
                display_name: "Gemini 4 Carbon".into(),
                context_window: 1_048_576,
                max_output_tokens: 32_768,
                tier: ModelTier::Premium,
                is_default: false,
                supports_temperature: false,
            },
            ModelInfo {
                id: "gemini-3.5-flash-lite".into(),
                display_name: "Gemini 3.5 Flash-Lite".into(),
                context_window: 1_048_576,
                max_output_tokens: 16_000,
                tier: ModelTier::Fast,
                is_default: false,
                supports_temperature: false,
            },
        ],
        _ => vec![],
    }
}

/// Get the default model ID for a provider.
pub fn default_model_for_provider(provider_id: &str) -> Option<&'static str> {
    match provider_id {
        "anthropic" => Some("claude-sonnet-5-6"),
        "openai" => Some("gpt-6.2-sol"),
        "gemini" => Some("gemini-helium"),
        _ => None,
    }
}

/// Look up a specific model's info.
pub fn get_model_info(provider_id: &str, model_id: &str) -> Option<ModelInfo> {
    models_for_provider(provider_id)
        .into_iter()
        .find(|m| m.id == model_id)
}

/// Tier each delisted model had in the last release that offered it.
/// When a catalog refresh drops a model, add it here.
fn delisted_tier(provider_id: &str, model_id: &str) -> Option<ModelTier> {
    match (provider_id, model_id) {
        ("anthropic", "claude-sonnet-4-6") => Some(ModelTier::Recommended),
        ("anthropic", "claude-sonnet-5-5") => Some(ModelTier::Recommended),
        ("anthropic", "claude-opus-4-6") => Some(ModelTier::Premium),
        ("anthropic", "claude-haiku-4-5-20251001") => Some(ModelTier::Fast),
        ("openai", "gpt-4o") => Some(ModelTier::Recommended),
        ("openai", "gpt-4o-mini") => Some(ModelTier::Fast),
        ("openai", "gpt-6.2-astra") => Some(ModelTier::Premium),
        ("gemini", "gemini-2.5-flash") => Some(ModelTier::Recommended),
        ("gemini", "gemini-2.5-pro") => Some(ModelTier::Premium),
        ("gemini", "gemini-4-hydrogen") => Some(ModelTier::Recommended),
        _ => None,
    }
}

/// The model that answers for a saved choice.
///
/// A choice saved before a catalog refresh can name a delisted model. It moves
/// to the current model of the same tier, so someone who picked a low-cost
/// model is not switched to one that bills their own key many times more.
/// `None` for an id the app never offered; callers then use the default.
///
/// The provider factory and the picker both resolve through here, so what the
/// app shows is what it sends.
pub fn current_model(provider_id: &str, saved_id: &str) -> Option<ModelInfo> {
    get_model_info(provider_id, saved_id).or_else(|| {
        let tier = delisted_tier(provider_id, saved_id)?;
        models_for_provider(provider_id)
            .into_iter()
            .find(|m| m.tier == tier)
    })
}

/// `current_model` for an optional saved setting, as an id.
pub fn listed_model(provider_id: &str, saved: Option<String>) -> Option<String> {
    current_model(provider_id, &saved?).map(|m| m.id)
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const PROVIDERS: [&str; 3] = ["anthropic", "openai", "gemini"];

    #[test]
    fn test_anthropic_models() {
        let models = models_for_provider("anthropic");
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "claude-sonnet-5-6");
        assert!(models[0].is_default);
        assert_eq!(models[1].id, "claude-opus-5-5");
        assert!(!models[1].is_default);
        assert_eq!(models[2].id, "claude-haiku-5-5");
    }

    #[test]
    fn test_openai_models() {
        let models = models_for_provider("openai");
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "gpt-6.2-sol");
        assert!(models[0].is_default);
    }

    #[test]
    fn test_gemini_models() {
        let models = models_for_provider("gemini");
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "gemini-helium");
        assert!(models[0].is_default);
    }

    #[test]
    fn test_unknown_provider() {
        let models = models_for_provider("unknown");
        assert!(models.is_empty());
    }

    #[test]
    fn test_default_model_for_provider() {
        assert_eq!(default_model_for_provider("anthropic"), Some("claude-sonnet-5-6"));
        assert_eq!(default_model_for_provider("openai"), Some("gpt-6.2-sol"));
        assert_eq!(default_model_for_provider("gemini"), Some("gemini-helium"));
        assert_eq!(default_model_for_provider("unknown"), None);
    }

    #[test]
    fn test_default_model_matches_catalog_default() {
        // Two sources name the default; they must not drift apart.
        for provider in &PROVIDERS {
            let flagged = models_for_provider(provider)
                .into_iter()
                .find(|m| m.is_default)
                .map(|m| m.id);
            assert_eq!(
                flagged.as_deref(),
                default_model_for_provider(provider),
                "{} default mismatch",
                provider
            );
        }
    }

    #[test]
    fn test_get_model_info_found() {
        let info = get_model_info("anthropic", "claude-opus-5-5").unwrap();
        assert_eq!(info.display_name, "Claude Opus 5.5");
        assert_eq!(info.context_window, 1_000_000);
        assert_eq!(info.max_output_tokens, 16_000);
        assert_eq!(info.tier, ModelTier::Premium);
        assert!(!info.supports_temperature);
    }

    #[test]
    fn test_get_model_info_not_found() {
        assert!(get_model_info("anthropic", "nonexistent").is_none());
        assert!(get_model_info("unknown", "gpt-6.2-sol").is_none());
    }

    #[test]
    fn test_retired_models_are_not_listed() {
        // A saved selection of one of these moves to its successor (see below).
        for (provider, id) in [
            ("anthropic", "claude-sonnet-4-6"),
            ("anthropic", "claude-opus-4-6"),
            ("anthropic", "claude-haiku-4-5-20251001"),
            ("openai", "gpt-4o"),
            ("openai", "gpt-4o-mini"),
            ("gemini", "gemini-2.5-flash"),
            ("gemini", "gemini-2.5-pro"),
            ("anthropic", "claude-sonnet-5-5"),
            ("openai", "gpt-6.2-astra"),
            ("gemini", "gemini-4-hydrogen"),
        ] {
            assert!(get_model_info(provider, id).is_none(), "{} still listed", id);
        }
    }

    #[test]
    fn test_listed_model_keeps_current_and_moves_delisted_within_tier() {
        assert_eq!(
            listed_model("openai", Some("gpt-6-luna".into())).as_deref(),
            Some("gpt-6-luna")
        );
        for (provider, saved, now) in [
            ("openai", "gpt-4o", "gpt-6.2-sol"),
            ("openai", "gpt-4o-mini", "gpt-6-luna"),
            ("anthropic", "claude-sonnet-4-6", "claude-sonnet-5-6"),
            ("anthropic", "claude-sonnet-5-5", "claude-sonnet-5-6"),
            ("anthropic", "claude-opus-4-6", "claude-opus-5-5"),
            ("anthropic", "claude-haiku-4-5-20251001", "claude-haiku-5-5"),
            ("openai", "gpt-6.2-astra", "gpt-6.3-astra"),
            ("gemini", "gemini-2.5-flash", "gemini-helium"),
            ("gemini", "gemini-4-hydrogen", "gemini-helium"),
            ("gemini", "gemini-2.5-pro", "gemini-4-carbon"),
        ] {
            assert_eq!(listed_model(provider, Some(saved.into())).as_deref(), Some(now));
        }
        // An id the app never offered is no choice at all.
        assert_eq!(listed_model("openai", Some("made-up-model".into())), None);
        // A model from another provider is not a valid choice either.
        assert_eq!(listed_model("openai", Some("claude-sonnet-5-6".into())), None);
        assert_eq!(listed_model("openai", None), None);
    }

    #[test]
    fn test_each_provider_has_exactly_one_default() {
        for provider in &PROVIDERS {
            let models = models_for_provider(provider);
            let defaults: Vec<_> = models.iter().filter(|m| m.is_default).collect();
            assert_eq!(defaults.len(), 1, "{} should have exactly one default model", provider);
        }
    }

    #[test]
    fn test_each_provider_has_one_model_per_tier() {
        for provider in &PROVIDERS {
            let models = models_for_provider(provider);
            for tier in [ModelTier::Recommended, ModelTier::Premium, ModelTier::Fast] {
                let n = models.iter().filter(|m| m.tier == tier).count();
                assert_eq!(n, 1, "{} should have one {:?} model", provider, tier);
            }
        }
    }

    #[test]
    fn test_limits_are_reasonable() {
        for provider in &PROVIDERS {
            for model in models_for_provider(provider) {
                assert!(model.context_window >= 100_000, "{} context window too small", model.id);
                // Reasoning counts against the cap, so it needs headroom.
                assert!(model.max_output_tokens >= 16_000, "{} max_output too small", model.id);
            }
        }
    }

    #[test]
    fn test_catalog_last_verified_is_a_date() {
        let parts: Vec<_> = CATALOG_LAST_VERIFIED.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())));
    }
}
