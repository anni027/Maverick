//! Native Anthropic provider — drives the real `xai-grok-sampler` actor with
//! the Messages backend (`/v1/messages`, Anthropic-shaped).
//!
//! Prompt-cache breakpoints are applied by the vendored Messages conversion
//! (`xai-grok-sampling-types::conversation::messages::build_messages_request`),
//! so nothing extra is needed here for caching.

use anyhow::Result;
use async_trait::async_trait;
use tokio::sync::mpsc;

use xai_grok_sampler::{RetryPolicy, SamplerActor, SamplerConfig, SamplerHandle, SamplingEvent};
use xai_grok_sampling_types::{ConversationRequest, ConversationResponse};

use super::catalog::model_profile;
use super::provider::{DeltaPump, DeltaSinks, PumpGuard, Provider, ProviderCapabilities, ProviderKind};

pub struct AnthropicProvider {
    handle: SamplerHandle,
    model: String,
    pump: DeltaPump,
    context_window: u64,
    supports_reasoning_effort: bool,
}

impl AnthropicProvider {
    pub fn new(api_key: Option<String>, base_url: String, model: String) -> Self {
        let profile = model_profile(&model, ProviderKind::Anthropic);
        let config = SamplerConfig {
            api_key,
            base_url,
            model: model.clone(),
            api_backend: xai_grok_sampler::ApiBackend::Messages,
            context_window: profile.context_window,
            // xAI-specific field; not used by Anthropic Messages API.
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
        let request_id = xai_grok_sampler::types::RequestId::random();
        let sinks = (text_tx.is_some() || reasoning_tx.is_some()).then_some(DeltaSinks {
            text: text_tx,
            reasoning: reasoning_tx,
        });
        // Drop guard: unregisters on return AND on cancel-drop of this future.
        let _pump_guard = sinks
            .map(|sinks| PumpGuard::register(&self.pump, request_id.as_str(), sinks));
        let collected = self
            .handle
            .submit_and_collect_with_metadata(request_id.clone(), request)
            .await;
        let (response, _stats) = collected
            .result
            .map_err(|e| anyhow::anyhow!("anthropic sampling failed: {e}"))?;
        Ok(response)
    }
}

#[async_trait]
impl Provider for AnthropicProvider {
    fn id(&self) -> &str {
        "anthropic"
    }

    fn name(&self) -> &str {
        "Anthropic"
    }

    fn kind(&self) -> ProviderKind {
        ProviderKind::Anthropic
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
