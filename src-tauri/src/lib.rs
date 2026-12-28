//! `maverick-backend` — the agent runtime for the Maverick chat-first automation app.
//!
//! This crate is the slice of the vendored agent runtime we reuse: a provider-agnostic
//! [`AgentLoop`] that composes the vendored, ACP-free core crates
//! (`xai-chat-state` for the conversation, `xai-grok-tools` for the tool
//! runtime, `xai-grok-sampling-types` for the wire format) with a pluggable
//! [`Provider`] (native LLM or an external agent like Kilo Code / OpenCode).

pub mod agent_event;
pub mod agent_loop;
pub mod commands;
pub mod compaction;
pub mod config;
pub mod duckduckgo;
pub mod email;
pub mod links;
pub mod mcp;
pub mod memory;
pub mod prompts;
pub mod preview_server;
pub mod providers;
pub mod questions;
pub mod session_store;
pub mod skills;
pub mod subagents;
pub mod tools;
pub mod usage;
pub mod workspaces;

pub use workspaces::WorkspaceStore;

pub use agent_event::{AgentEvent, AgentEventSink, PendingBatch, PendingQuestion, PrintSink, QuestionOption, TauriSink};
pub use agent_loop::AgentLoop;
pub use commands::AppState;
pub use compaction::{
    COMPACT_THRESHOLD_TOKENS, COMPACTION_SUMMARY_MARKER, CompactDecision, CompactPolicy,
    TAIL_KEEP_ITEMS, build_checkpoint_history, build_checkpoint_history_with,
    build_checkpoint_summary, should_compact, split_for_checkpoint,
};
pub use config::{
    AgentOverride, BudgetConfig, ConfigManager, ConfigSnapshot, ContextConfig, InteractionConfig,
    MaverickConfig, McpServerConfig, MemoryConfig, MemoryScope, OrchestrationConfig, UiConfig,
    WorkspaceAccess,
};
pub use memory::{MemoryFileScope, MemoryStats, MemoryStore};
pub use prompts::{
    AUTOMATION_BUDGET_REMINDER, AUTOMATION_SYSTEM_ADDENDUM, ORCHESTRATION_SYSTEM_BLOCK,
};
pub use providers::{
    Provider, ProviderCapabilities, ProviderConfig, ProviderInfo, ProviderInfoDto, ProviderKind,
    ProviderRegistry,
};
pub use session_store::{JsonlChatPersistence, SessionManager};
pub use skills::{SkillDto, discover_skills};
pub use subagents::{
    AgentMode, AgentProfile, AgentProfileDto, MAX_CONCURRENT_SUBAGENTS, PLAN_TASKS_TOOL_NAME,
    SUBAGENT_BUDGET_TURNS, SUBAGENT_MAX_DEPTH, SUBAGENT_TIMEOUT_SECS, SUBAGENT_TOOL_NAME,
    SUBAGENTS_BATCH_TOOL_NAME, SubagentArgs, SubagentTask, ToolFilter, apply_orchestration,
    builtin_profiles, load_agent_profiles, parse_plan_tasks_args, parse_subagent_args,
    parse_subagent_batch_args, plan_tasks_tool_spec_with_profiles,
    plan_tasks_tool_spec_with_profiles_and_limit, render_subagent_batch_summary,
    render_subagent_summary, should_auto_swarm, subagent_tool_spec,
    subagent_tool_spec_with_profiles, subagent_tool_spec_with_profiles_and_limit,
    subagents_batch_tool_spec_with_profiles, subagents_batch_tool_spec_with_profiles_and_limit,
};
pub use tools::{add_mcp_server, build_chat_handle, build_tool_bridge};
pub use usage::{UsageLedger, UsageSnapshot};
pub use xai_grok_tools::bridge::ToolBridge;

/// Headless demo: build the loop with a real provider + the real tool bridge,
/// send one user message, and run the agent until it stops.
///
/// This proves the architecture end-to-end without a UI:
/// chat store -> build_request -> provider -> push assistant ->
/// execute tool calls via the real vendored tool runtime -> loop.
/// Requires a configured provider (e.g. OpenAI) — fails gracefully if none set.
pub async fn run_headless_demo() -> anyhow::Result<()> {
    let app_data = std::env::temp_dir().join("maverick-demo");
    let chat = crate::build_chat_handle("demo-session", Some(app_data))?;
    let tools = crate::build_tool_bridge().await?;
    // Use the default provider from config or error if none configured.
    let app_data_dir = std::env::temp_dir().join("maverick-app");
    let cfg = crate::config::MaverickConfig::load(&app_data_dir).unwrap_or_default();
    let (api_key, _base, _model) = (
        cfg.api_key("openai").or_else(|| cfg.api_key("anthropic")),
        String::new(),
        String::new(),
    );
    let Some(key) = api_key else {
        anyhow::bail!(
            "No provider API key configured — set one in Settings (OpenAI/Anthropic) before running headless demo"
        );
    };
    // Prefer OpenAI if available, else Anthropic — resolved above.
    let provider_id = if cfg.api_key("openai").is_some() {
        "openai"
    } else {
        "anthropic"
    };
    let provider = crate::providers::create_provider(provider_id, Some(key), None, None, None)
        .ok_or_else(|| anyhow::anyhow!("Failed to create provider {provider_id}"))?;
    let agent = crate::AgentLoop::new(chat, tools, provider).with_interactive(false);
    let sink: std::sync::Arc<dyn crate::AgentEventSink> = std::sync::Arc::new(crate::PrintSink);
    agent
        .send_user_message_auto("Introduce yourself by running a shell command.", sink)
        .await?;
    Ok(())
}
