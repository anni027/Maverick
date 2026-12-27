//! Native OpenAI provider — drives the real `xai-grok-sampler` actor.
//!
//! The built-in `openai` provider uses the Responses API (server-side prompt
//! caching + `prompt_cache_key` routing). Custom OpenAI-compatible endpoints
//! (Ollama, proxies, gateways) stay on ChatCompletions, which every compatible
//! server implements.

use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::mpsc;

use xai_grok_sampler::{ApiBackend, RetryPolicy, SamplerActor, SamplerConfig, SamplerHandle, SamplingEvent};
use xai_grok_sampling_types::{ConversationRequest, ConversationResponse};

use super::catalog::model_profile;
use super::provider::{DeltaPump, DeltaSinks, PumpGuard, Provider, ProviderCapabilities, ProviderKind};

/// Monotonic counter so two providers built in the same nanosecond still get
/// distinct cache keys.
static CACHE_KEY_SEQ: AtomicU64 = AtomicU64::new(0);

/// Stable per-provider cache-routing key: requests with the same key land on
/// the same prompt-cache shard.
fn next_cache_key() -> String {
    let seq = CACHE_KEY_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("maverick-{nanos:x}-{seq:x}")
}

pub struct OpenAiProvider {
    handle: SamplerHandle,
    model: String,
    pump: DeltaPump,
    responses: bool,
    cache_key: String,
    context_window: u64,
    supports_reasoning_effort: bool,
}

impl OpenAiProvider {
    /// `use_responses` selects the Responses API (the built-in `openai`
    /// provider); plain ChatCompletions is kept for custom OpenAI-compatible
    /// endpoints that may not implement `/v1/responses`.
    pub fn new(
        api_key: Option<String>,
        base_url: String,
        model: String,
        use_responses: bool,
    ) -> Self {
        let backend = if use_responses {
            ApiBackend::Responses
        } else {
            ApiBackend::ChatCompletions
        };
        let profile = model_profile(&model, ProviderKind::OpenAi);
        let config = SamplerConfig {
            api_key,
            base_url,
            model: model.clone(),
            api_backend: backend,
            context_window: profile.context_window,
            // xAI-specific field; OpenAI's Responses API rejects it with HTTP 400.
            stream_tool_calls: false,
            force_http1: false,
            ..Default::default()
        };
        let (event_tx, event_rx) = mpsc::unbounded_channel::<SamplingEvent>();
        let handle = SamplerActor::spawn(config, RetryPolicy::default(), event_tx);
        Self {
            handle,
            model,
            pump: DeltaPump::attach(event_rx),
            responses: use_responses,
            cache_key: next_cache_key(),
            context_window: profile.context_window,
            supports_reasoning_effort: profile.supports_reasoning_effort,
        }
    }

    async fn run_collect(
        &self,
        mut request: ConversationRequest,
        text_tx: Option<mpsc::UnboundedSender<String>>,
        reasoning_tx: Option<mpsc::UnboundedSender<String>>,
    ) -> Result<ConversationResponse> {
        request.model = Some(self.model.clone());
        // Only the Responses mapping forwards the key; setting it elsewhere
        // would be inert wire noise.
        if self.responses {
            request.prompt_cache_key = Some(self.cache_key.clone());
        }
        let request_id = xai_grok_sampler::types::RequestId::random();
        // Drop guard: unregisters on return AND on cancel-drop of this future.
        let sinks = (text_tx.is_some() || reasoning_tx.is_some()).then_some(DeltaSinks {
            text: text_tx,
            reasoning: reasoning_tx,
        });
        let _pump_guard = sinks
            .map(|sinks| PumpGuard::register(&self.pump, request_id.as_str(), sinks));
        let collected = self
            .handle
            .submit_and_collect_with_metadata(request_id.clone(), request)
            .await;
        let (response, _stats) = collected
            .result
            .map_err(|e| anyhow::anyhow!("openai sampling failed: {e}"))?;
        Ok(response)
    }
}

#[async_trait]
impl Provider for OpenAiProvider {
    fn id(&self) -> &str {
        "openai"
    }

    fn name(&self) -> &str {
        "OpenAI"
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::OpenAi
    }

    fn model(&self) -> &str {
        &self.model
    }

    fn context_window(&self) -> u64 {
        self.context_window
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            supports_native_schema: true,
            supports_tools: true,
            supports_reasoning_effort: self.supports_reasoning_effort,
            ..Default::default()
        }
    }

    async fn complete(&self, request: ConversationRequest) -> Result<ConversationResponse> {
        self.run_collect(request, None, None).await
    }

    async fn complete_streaming(
        &self,
        request: ConversationRequest,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> Result<ConversationResponse> {
        self.run_collect(request, Some(delta_tx), None).await
    }

    async fn complete_streaming_with_reasoning(
        &self,
        request: ConversationRequest,
        delta_tx: mpsc::UnboundedSender<String>,
        reasoning_tx: mpsc::UnboundedSender<String>,
    ) -> Result<ConversationResponse> {
        self.run_collect(request, Some(delta_tx), Some(reasoning_tx))
            .await
    }
}
