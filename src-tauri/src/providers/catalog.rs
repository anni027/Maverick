//! Model capability catalog.
//!
//! The harness needs two facts per model that no API response tells us on the
//! wire: the context window (which drives the compaction threshold) and
//! whether the model accepts a `reasoning_effort` request field. Kept as one
//! small, testable table so providers do not each hardcode their own numbers
//! and a new slug still gets a sane fallback instead of a wrong constant.

use super::provider::ProviderKind;

/// Facts the harness resolves from a model slug.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelProfile {
    pub context_window: u64,
    pub supports_reasoning_effort: bool,
}

impl ModelProfile {
    const fn new(context_window: u64, supports_reasoning_effort: bool) -> Self {
        Self {
            context_window,
            supports_reasoning_effort,
        }
    }
}

/// Resolve a model slug to its profile. Unknown slugs fall back to the
/// provider kind's window so compaction still has a defensible default.
pub fn model_profile(model: &str, kind: ProviderKind) -> ModelProfile {
    let slug = model.trim().to_ascii_lowercase();
    if slug.starts_with("claude") {
        return ModelProfile::new(200_000, true);
    }
    if slug.starts_with("gpt-5") {
        return ModelProfile::new(400_000, true);
    }
    if slug.starts_with("gpt-4.1") {
        return ModelProfile::new(1_000_000, false);
    }
    if slug.starts_with("gpt-4o") {
        return ModelProfile::new(128_000, false);
    }
    if slug.starts_with("o1") || slug.starts_with("o3") || slug.starts_with("o4") {
        return ModelProfile::new(200_000, true);
    }
    match kind {
        ProviderKind::Anthropic => ModelProfile::new(200_000, true),
        ProviderKind::OpenAi => ModelProfile::new(128_000, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_model_families_resolve() {
        assert_eq!(
            model_profile("claude-sonnet-4-5", ProviderKind::Anthropic).context_window,
            200_000
        );
        assert_eq!(
            model_profile("gpt-4o-mini", ProviderKind::OpenAi).context_window,
            128_000
        );
        assert_eq!(
            model_profile("gpt-4.1-mini", ProviderKind::OpenAi).context_window,
            1_000_000
        );
        assert!(model_profile("o3-mini", ProviderKind::OpenAi).supports_reasoning_effort);
    }

    #[test]
    fn unknown_slug_falls_back_to_provider_default() {
        let openai = model_profile("llama3.2", ProviderKind::OpenAi);
        assert_eq!(openai.context_window, 128_000);
        let anthropic = model_profile("some-future-model", ProviderKind::Anthropic);
        assert_eq!(anthropic.context_window, 200_000);
    }
}
