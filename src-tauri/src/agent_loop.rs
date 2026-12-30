//! The provider-agnostic agent loop — the heart of the slice.
//!
//! It is intentionally small and free of any ACP / transport code. It composes
//! three vendored, ACP-free building blocks:
//!   * [`xai_chat_state::ChatStateHandle`] — the conversation store
//!   * [`xai_grok_tools::bridge::ToolBridge`] — the tool runtime / dispatcher
//!   * [`crate::providers::Provider`] — a pluggable model/agent backend
//!
//! The loop: push the user message -> build a `ConversationRequest` with the
//! current tool definitions -> ask the provider for a `ConversationResponse`
//! -> record the assistant turn -> if it emitted tool calls, execute each via
//! the `ToolBridge` and feed the results back -> repeat until the provider
//! returns no tool calls.
//!
//! Turn budget (three states, replacing the old hard bail at turn 16):
//!   1. Normal turns — full tool set, up to the warning turn.
//!      `BudgetWarning` event is emitted so the UI can surface it.
//!   3. Wrap-up turn — no tools are offered (the model is forced into a text
//!      answer) and wrap-up instructions are injected. The loop then ends
//!      naturally when the response carries no tool calls.
//!
//!   A hard ceiling exists only as a last resort if a model emits tool calls
//!   despite being offered none.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use tokio::sync::{Mutex, RwLock};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use xai_chat_state::ChatStateHandle;
use xai_grok_sampling_types::{ConversationItem, ConversationRequest, ReasoningEffort, ToolSpec};
use xai_grok_tools::bridge::ToolBridge;
use xai_grok_tools::implementations::grok_build::todo::{TodoState, TodoStatus};
use xai_grok_tools::types::resources::State;

use crate::agent_event::{AgentEvent, AgentEventSink, PendingBatch};
use crate::compaction::CompactPolicy;
use crate::config::{BudgetConfig, MemoryConfig, MemoryScope};
use crate::memory::{MemoryFileScope, MemoryStore};
use crate::providers::Provider;
use crate::subagents::{
    AgentMode, AgentProfile, PLAN_TASKS_TOOL_NAME, SUBAGENT_MAX_DEPTH,
    SUBAGENT_TIMEOUT_SECS, SUBAGENT_TOOL_NAME, SUBAGENTS_BATCH_TOOL_NAME, SubagentArgs,
    SubagentTask, ToolFilter, edit_scopes_conflict, enforce_subagent_scope_paths,
    load_agent_profiles, parse_plan_tasks_args, parse_subagent_batch_args,
    plan_tasks_tool_spec_with_profiles_and_limit,
    render_subagent_batch_summary, render_subagent_summary, resolve_profile,
    subagent_tool_spec_with_profiles_and_limit, subagents_batch_tool_spec_with_profiles_and_limit,
};

// ─── Turn budget (warn → wrap-up → hard ceiling) ─────────────────────────────
//
// Defaults; the live values come from [`BudgetConfig`] (config file `[budget]`,
// same defaults) so real-run measurements (§5.6-A) can tune them without a
// rebuild. Loops without a config manager (unit tests) use these directly.
// `pub(crate)` so `config.rs` derives its serde defaults from the same source.
pub(crate) const MAX_TURNS: u32 = 40;

/// Injected as a user turn on the wrap-up turn. Terse on purpose — it burns
/// tokens from the same budget it is trying to save.
const WRAP_UP_PROMPT: &str = "WRAP-UP: the tool budget for this segment is exhausted. Summarize what you \
found or completed, update your todo list to reflect current status, and state \
clearly what is left to do next. Do not attempt further tool calls.";

/// Injected as a user turn at the warning turn. Terse on purpose.
const BUDGET_WARNING_PROMPT: &str = "Note: you have roughly 3 tool-call turns remaining before this segment's \
budget runs out. Start wrapping up or checkpoint your progress in todos now. \
If any long-running commands are still active, leave them in the background \
(do not kill them unless stray), record their task_ids in your todos, and \
wrap up this segment.";

/// Marker prepended to failed tool results so the model can distinguish
/// errors from successes without a schema change. Reversible: a proper
/// `ToolResultItem` flag can replace it later without touching the loop.
const TOOL_ERROR_PREFIX: &str = "[TOOL_ERROR] ";

/// Tool results larger than this are head+tail truncated before entering
/// conversation history (8–16 KB range), so a single chatty tool call cannot
/// bloat every subsequent request.
const MAX_TOOL_OUTPUT_BYTES: usize = 12_000;

/// Bridge tools that only observe (recon): calling them never marks the run
/// as acted, so briefing questions asked around them stay cap-free.
/// Everything else — writes, commands, MCP tools, delegation — is an action.
const READONLY_TOOLS: [&str; 8] = [
    "read_file",
    "list_dir",
    "grep",
    "web_fetch",
    "duckduckgo_search",
    "get_task_output",
    "list_emails",
    "read_email",
];

/// Whether dispatching `name` counts as the run acting (ends the briefing
/// phase for question-cap purposes). `ask_user` itself never does.
fn tool_marks_acted(name: &str) -> bool {
    name != crate::questions::ASK_USER_TOOL_NAME && !READONLY_TOOLS.contains(&name)
}

/// Remedy appended to provider errors caused by the model/gateway timing out
/// mid-stream ("Upstream idle timeout", inference idle timeouts). The sampler
/// already retried these, so a surfaced failure means the request is
/// persistently too heavy for the gateway's idle window — the user needs to
/// lighten the next attempt, not just resend blindly.
fn friendly_provider_error(raw: &str) -> String {
    let lower = raw.to_lowercase();
    if lower.contains("upstream idle timeout")
        || lower.contains("inference idle timeout")
        || lower.contains("idle timeout")
    {
        format!(
            "{raw} The model stopped responding mid-stream (the sampler already retried). \
This usually means the request is too heavy for the gateway's idle window: \
try resending, lowering the reasoning-effort tier, compacting context, or switching models."
        )
    } else {
        raw.to_string()
    }
}

/// Hard cap on auto-continued segments per [`AgentLoop::send_user_message_auto`]
/// call. Default; the live value comes from [`BudgetConfig`]. `pub(crate)` so
/// `config.rs` derives its serde default from the same source.
///
/// Applies only when no `[budget].spend_cap_usd` is set; with a cap the run is
/// unbounded (stops on natural finish, the identical-wrap-up guard, the cap,
/// or cancel).
pub(crate) const MAX_SEGMENTS: u32 = 3;

/// Absolute backstop on auto-continued segments when a spend cap is set but
/// the provider never reports cost (so the cap can never trip). Far above any
/// realistic task; simply ends the run instead of looping forever.
const ABSOLUTE_MAX_SEGMENTS: u32 = 500;

/// Min interval between background memory extractions on one loop. The cursor
/// also gates on fresh transcript items, so this is only the backstop.
const MEMORY_EXTRACT_COOLDOWN_SECS: u64 = 600;
/// Transcript tail (chars) fed to the extraction model.
const MEMORY_EXTRACT_TRANSCRIPT_CHARS: usize = 12_000;
/// Transcripts shorter than this are never worth an extraction call.
const MEMORY_EXTRACT_MIN_CHARS: usize = 200;
/// New conversation items required since the last extraction attempt.
const MEMORY_EXTRACT_MIN_NEW_ITEMS: usize = 2;
/// Timeout for the background extraction call — it must never hang the UI.
const MEMORY_EXTRACT_TIMEOUT_SECS: u64 = 60;

/// How long `send_user_message_auto` waits for a previous run to release the
/// run lock before giving up. The UI's Stop button clears its spinner
/// optimistically, so the very next send routinely arrives while the prior run
/// is still unwinding — this wait absorbs that brief overlap. Anything still
/// holding the lock past it is stuck, and a fast error beats hanging the
/// composer forever (`PromptBar` drops input silently while busy).
const RUN_LOCK_WAIT_SECS: u64 = 3;

/// Injected as the user message that opens each auto-continued segment (2..).
/// Terse on purpose.
const CONTINUE_PROMPT: &str = "Your previous segment hit the tool budget and wrapped up. Continue with \
the next pending todo from your list. Do not redo completed work.";

/// Why a [`AgentLoop::send_user_message`] run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutcome {
    /// `true` iff the run ended via the budget wrap-up turn (no tools offered)
    /// rather than the model stopping on its own. Only a budget stop may
    /// trigger an auto-continued segment.
    pub hit_budget: bool,
    /// The wrap-up turn's assistant text (the model's summary), when the run
    /// ended in a wrap-up. Two identical consecutive summaries signal a
    /// broken loop to the segmented runner.
    pub wrap_up_text: Option<String>,
}

/// Throwaway sink for subagent children (§5.6-D): collects assistant text so
/// the parent can fold it into a compact summary. Raw child output never
/// reaches the parent context — only
/// [`render_subagent_summary`](crate::subagents::render_subagent_summary) does.
#[derive(Default)]
struct SummarySink {
    events: std::sync::Mutex<Vec<AgentEvent>>,
}

#[async_trait::async_trait]
impl AgentEventSink for SummarySink {
    async fn on_event(&self, event: AgentEvent) {
        if let Ok(mut events) = self.events.lock() {
            events.push(event);
        }
    }
}

impl SummarySink {
    /// Last assistant text the child produced, if any.
    fn last_text(&self) -> Option<String> {
        self.events.lock().ok()?.iter().rev().find_map(|e| match e {
            AgentEvent::AssistantText { text } => Some(text.clone()),
            _ => None,
        })
    }
}

/// One batched `ask_user` call awaiting answers: the card payload plus the
/// channel the `answer_question` command sends the aligned answers through.
struct PendingEntry {
    batch: PendingBatch,
    tx: tokio::sync::oneshot::Sender<Vec<String>>,
}

/// Tracks active in-flight `edit` subagent scopes (`(slot_id, scope_paths)`)
/// so overlapping/unscoped edits serialize while disjoint ones run concurrently.
type ActiveEditScopes = Arc<Mutex<Vec<(u64, Vec<String>)>>>;

/// Captures child (subagent) events and forwards tagged `SubagentProgress`
/// updates to the parent sink so parallel runs never interleave into one
/// unlabeled stream. Raw `AssistantText` and turn/usage events stay strictly
/// inside the child's [`SummarySink`].
struct SubagentEventSink {
    id: String,
    summary: Arc<SummarySink>,
    parent: Arc<dyn AgentEventSink>,
    current_turn: AtomicU64,
}

impl SubagentEventSink {
    fn new(id: String, summary: Arc<SummarySink>, parent: Arc<dyn AgentEventSink>) -> Self {
        Self {
            id,
            summary,
            parent,
            current_turn: AtomicU64::new(0),
        }
    }

    fn turns_used(&self) -> u32 {
        self.current_turn.load(Ordering::Relaxed) as u32
    }
}

#[async_trait::async_trait]
impl AgentEventSink for SubagentEventSink {
    async fn on_event(&self, event: AgentEvent) {
        match &event {
            AgentEvent::TurnStarted { turn } => {
                self.current_turn.store(u64::from(*turn), Ordering::Relaxed);
            }
            AgentEvent::ThinkingStep { turn, text } => {
                let detail = truncate_output_with(text, 400);
                self.parent
                    .on_event(AgentEvent::SubagentProgress {
                        id: self.id.clone(),
                        turn: *turn,
                        kind: "thinking".to_string(),
                        label: "thinking".to_string(),
                        detail,
                    })
                    .await;
            }
            AgentEvent::ToolCallStarted { name, args } => {
                let detail = truncate_output_with(args, 400);
                self.parent
                    .on_event(AgentEvent::SubagentProgress {
                        id: self.id.clone(),
                        turn: self.turns_used(),
                        kind: "tool_start".to_string(),
                        label: name.clone(),
                        detail,
                    })
                    .await;
            }
            AgentEvent::ToolCallCompleted { name, output } => {
                let detail = truncate_output_with(output, 400);
                self.parent
                    .on_event(AgentEvent::SubagentProgress {
                        id: self.id.clone(),
                        turn: self.turns_used(),
                        kind: "tool_done".to_string(),
                        label: name.clone(),
                        detail,
                    })
                    .await;
            }
            AgentEvent::UsageUpdated {
                turn,
                prompt_tokens,
                completion_tokens,
                total_tokens,
                cost_usd,
                ..
            } => {
                self.parent
                    .on_event(AgentEvent::SubagentUsage {
                        id: self.id.clone(),
                        turn: *turn,
                        prompt_tokens: *prompt_tokens,
                        completion_tokens: *completion_tokens,
                        total_tokens: *total_tokens,
                        cost_usd: *cost_usd,
                    })
                    .await;
            }
            _ => {}
        }
        self.summary.on_event(event).await;
    }
}

// ─── Output shaping helpers ─────────────────────────────────────────────────

/// Head+tail truncate `text` to at most `limit` bytes, preserving the
/// beginning and end of the output. Char-boundary safe: byte slices are
/// walked back/forward to the nearest `char` boundary so multi-byte UTF-8
/// never panics the slice.
fn truncate_output_with(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    let half = limit / 2;
    let head_end = floor_char_boundary(text, half);
    let tail_start = ceil_char_boundary(text, text.len() - half);
    let omitted = tail_start - head_end;
    format!(
        "{}\n... [truncated {omitted} bytes] ...\n{}",
        &text[..head_end],
        &text[tail_start..]
    )
}

fn floor_char_boundary(s: &str, mut index: usize) -> usize {
    while index > 0 && !s.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(s: &str, mut index: usize) -> usize {
    while index < s.len() && !s.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// Best-effort repair for model-emitted tool arguments that are JSON with
/// cosmetic damage: markdown code fences, surrounding prose, or trailing
/// commas before a closing brace/bracket. Applied only after a strict parse
/// fails, and the repaired text must parse — a genuinely malformed call still
/// becomes an error tool result.
fn repair_tool_arguments(raw: &str) -> Option<serde_json::Value> {
    let trimmed = raw.trim();
    let start = trimmed.find(['{', '['])?;
    let end = trimmed.rfind(['}', ']'])?;
    if end <= start {
        return None;
    }
    let candidate = &trimmed[start..=end];
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(candidate) {
        return Some(value);
    }
    let cleaned = strip_trailing_commas(candidate);
    serde_json::from_str::<serde_json::Value>(&cleaned).ok()
}

/// Drop commas that sit right before `}` or `]` (outside string literals).
fn strip_trailing_commas(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut in_string = false;
    let mut escaped = false;
    for (index, &c) in chars.iter().enumerate() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                out.push(c);
            }
            ',' => {
                let next = chars[index + 1..].iter().find(|ch| !ch.is_whitespace());
                if matches!(next, Some('}') | Some(']')) {
                    continue;
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// Prepend [`TOOL_ERROR_PREFIX`] to failed tool results. Idempotent so a
/// nested error can never double the marker.
fn format_tool_result(text: String, is_error: bool) -> String {
    if is_error && !text.starts_with(TOOL_ERROR_PREFIX) {
        format!("{TOOL_ERROR_PREFIX}{text}")
    } else {
        text
    }
}

pub struct AgentLoop {
    chat: ChatStateHandle,
    tools: ToolBridge,
    provider: RwLock<Arc<dyn Provider>>,
    /// Optional config store for compaction policy, per-tool output budgets,
    /// and turn/segment budgets. `None` in unit tests (defaults apply).
    config_manager: Option<Arc<crate::config::ConfigManager>>,
    /// Per-task token/cost ledger (§5.6-B). Shared so a subagent can fold its
    /// spend into the parent while the run is in flight.
    usage: Arc<Mutex<crate::usage::UsageLedger>>,
    /// Cancellation for the in-flight run (§5.6-C). Replaced at the start of
    /// every [`Self::send_user_message_auto`] so a stale cancel never leaks
    /// into the next task. `std` mutex: never held across `.await`.
    cancel: std::sync::Mutex<CancellationToken>,
    /// Delegation depth (§5.6-D): 0 for user sessions, ≥ 1 for subagent
    /// children (which are not offered the `subagent` tool).
    subagent_depth: u32,
    /// File-backed cross-chat memory (global + workspace MEMORY.md).
    /// `None` in unit tests and headless runs without an app-data dir —
    /// memory tools are then unoffered and injection is skipped.
    memory_store: Option<MemoryStore>,
    /// Registry id of the session provider (set at `init_session`), used to
    /// resolve credentials when building the extraction provider.
    provider_id: std::sync::Mutex<String>,
    /// Extraction throttle: (last attempt, transcript length already mined).
    /// `std` mutex: never held across `.await`.
    last_extraction: std::sync::Mutex<(Option<std::time::Instant>, usize)>,
    /// Per-session memory kill-switch (composer Memory toggle). Defaults on;
    /// when off, injection, memory tools, and extraction all skip this loop.
    /// Loop-local: resets when the session is re-initialized.
    memory_enabled: std::sync::Mutex<bool>,
    /// Pending `ask_user` questions: id → card payload + answer channel.
    /// Answered via the `answer_question` command; cancelled entries are
    /// removed so nothing dangles.
    pending_questions: Mutex<HashMap<String, PendingEntry>>,
    /// Monotonic question counter for `q-<n>` ids.
    question_seq: AtomicU64,
    /// Prompt tokens the provider reported for the most recent turn: the
    /// authoritative occupancy signal for compaction (it includes the system
    /// prompt and tool schemas, which the byte estimate does not). Zero until
    /// the first turn reports usage.
    last_prompt_tokens: AtomicU64,
    /// Questions asked in the current run (dynamic per-run cap).
    questions_asked: std::sync::Mutex<u32>,
    /// `ask_user` interactivity. False for headless runs and subagent
    /// children: the tool is unoffered and refused (fail closed).
    interactive: bool,
    /// Whether the run has executed a state-changing tool yet. Briefing
    /// questions asked before the first action skip the per-run cap, so a
    /// thorough brief is never cut off mid-way.
    acted: std::sync::Mutex<bool>,
    /// This session's workspace override (None = global default). Threaded
    /// into every tool call as the working directory, so concurrent sessions
    /// may work in different folders without racing.
    session_workspace: RwLock<Option<PathBuf>>,
    /// Workspace mapping store for the global-default fallback (None in
    /// tests and headless runs without an app-data dir).
    workspace_store: Option<crate::workspaces::WorkspaceStore>,
    /// Session permission policy, consulted before every dispatched tool
    /// call. `None` leaves calls ungated (tests, headless builders).
    permission_guard: Option<crate::tools::PermissionGuard>,
    /// Defense-in-depth tool filter for subagent children (`None` on parent).
    tool_filter: Option<ToolFilter>,
    /// Optional relative path scope guard for parallel `edit` subagents.
    scope_paths: Vec<String>,
    /// Monotonic counter for unique `sa-<n>` subagent run ids.
    subagent_seq: AtomicU64,
    /// Shared write lock serializing conflicting/unscoped `edit` subagents.
    workspace_write_lock: Arc<tokio::sync::Mutex<()>>,
    /// Serializes concurrent `send_message_auto` calls per session. A second
    /// send while one is in flight gets a busy error instead of interleaving
    /// chat history, usage ledger, and sink events.
    run_lock: tokio::sync::Mutex<()>,
}

impl AgentLoop {
    pub fn new(chat: ChatStateHandle, tools: ToolBridge, provider: Arc<dyn Provider>) -> Self {
        Self {
            chat,
            tools,
            provider: RwLock::new(provider),
            config_manager: None,
            usage: Arc::new(Mutex::new(crate::usage::UsageLedger::new())),
            cancel: std::sync::Mutex::new(CancellationToken::new()),
            subagent_depth: 0,
            memory_store: None,
            provider_id: std::sync::Mutex::new(String::new()),
            last_extraction: std::sync::Mutex::new((None, 0)),
            memory_enabled: std::sync::Mutex::new(true),
            pending_questions: Mutex::new(HashMap::new()),
            question_seq: AtomicU64::new(0),
            last_prompt_tokens: AtomicU64::new(0),
            questions_asked: std::sync::Mutex::new(0),
            interactive: true,
            acted: std::sync::Mutex::new(false),
            session_workspace: RwLock::new(None),
            workspace_store: None,
            permission_guard: None,
            tool_filter: None,
            scope_paths: Vec::new(),
            subagent_seq: AtomicU64::new(0),
            workspace_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            run_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Attach the session's permission policy. Without it every tool call
    /// runs ungated.
    pub fn with_permission_guard(mut self, guard: crate::tools::PermissionGuard) -> Self {
        self.permission_guard = Some(guard);
        self
    }

    /// Attach the config store (compaction policy + per-tool output budgets
    /// + turn/segment budgets).
    pub fn with_config_manager(mut self, manager: Arc<crate::config::ConfigManager>) -> Self {
        self.config_manager = Some(manager);
        self
    }

    /// Mark this loop as a subagent child (depth ≥ 1): the `subagent` tool
    /// is withheld from its tool set.
    pub fn with_subagent_depth(mut self, depth: u32) -> Self {
        self.subagent_depth = depth;
        self
    }

    /// Attach a defense-in-depth tool filter (used by subagent profiles).
    pub fn with_tool_filter(mut self, filter: ToolFilter) -> Self {
        self.tool_filter = Some(filter);
        self
    }

    /// Restrict write/exec tool path arguments to these relative prefixes.
    pub fn with_scope_paths(mut self, paths: Vec<String>) -> Self {
        self.scope_paths = crate::subagents::normalize_scope_paths(&paths);
        self
    }

    /// Discover active subagent profiles for this session (local > repo > user >
    /// builtin), with persisted orchestration overrides (model, effort, turns,
    /// tokens, concurrency, enabled) applied on top.
    pub async fn available_profiles(&self) -> Vec<AgentProfile> {
        let app_data = self
            .config_manager
            .as_ref()
            .map(|cm| cm.app_data_dir());
        let ws = self.session_workspace.read().await.clone();
        let mut profiles = load_agent_profiles(app_data, ws.as_deref());
        if let Some(cm) = &self.config_manager {
            let orchestration = cm.orchestration_config().await;
            crate::subagents::apply_orchestration(&mut profiles, &orchestration);
        }
        profiles
    }

    /// Live orchestration policy (global concurrency cap + per-profile limits).
    async fn orchestration_config(&self) -> crate::config::OrchestrationConfig {
        match &self.config_manager {
            Some(manager) => manager.orchestration_config().await,
            None => crate::config::OrchestrationConfig::default(),
        }
    }

    /// Attach the cross-chat memory store. Without it the memory tools are
    /// unoffered, injection is skipped, and extraction is a no-op.
    pub fn with_memory_store(mut self, store: MemoryStore) -> Self {
        self.memory_store = Some(store);
        self
    }

    /// Record the registry provider id for this session (set at
    /// `init_session`, updated on provider hot-swap). Used to resolve
    /// credentials when building the background-extraction provider.
    pub fn set_provider_id(&self, id: &str) {
        if let Ok(mut guard) = self.provider_id.lock() {
            *guard = id.to_string();
        }
    }

    /// The registry provider id recorded by `set_provider_id` (empty until
    /// set). Needed to rebuild a loop without losing the id (session rename).
    pub fn provider_id_label(&self) -> String {
        self.provider_id
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Mark this loop as non-interactive (headless runs): the `ask_user`
    /// tool is unoffered and any call fails closed instead of waiting.
    pub fn with_interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }

    /// Clone of the session's chat-state handle (e.g. to align the system
    /// head with freshly generated prompt blocks). `Arc`-backed, cheap.
    pub fn chat_handle(&self) -> ChatStateHandle {
        self.chat.clone()
    }

    /// Resolve a pending question batch with the user's aligned answers.
    /// Returns true when the batch was still pending (answers delivered).
    pub async fn answer_pending_question(&self, id: &str, answers: Vec<String>) -> bool {
        let entry = self.pending_questions.lock().await.remove(id);
        match entry {
            Some(entry) => entry.tx.send(answers).is_ok(),
            None => false,
        }
    }

    /// Snapshot the currently pending question batches (re-sync after
    /// switching back to a session whose run is waiting on the user).
    pub async fn pending_questions(&self) -> Vec<PendingBatch> {
        self.pending_questions
            .lock()
            .await
            .values()
            .map(|e| e.batch.clone())
            .collect()
    }

    pub async fn set_provider(&self, provider: Arc<dyn Provider>) {
        *self.provider.write().await = provider;
    }

    pub async fn provider(&self) -> Arc<dyn Provider> {
        self.provider.read().await.clone()
    }

    // ─── Unified memory ─────────────────────────────────────────────────────

    /// Per-session kill-switch for the composer's Memory toggle.
    pub fn set_memory_enabled(&self, enabled: bool) {
        if let Ok(mut guard) = self.memory_enabled.lock() {
            *guard = enabled;
        }
    }

    fn is_memory_enabled(&self) -> bool {
        self.memory_enabled.lock().map(|g| *g).unwrap_or(true)
    }

    /// Set this session's workspace override (None = global default).
    /// Applied to the next dispatched tool call (immediate effect).
    pub async fn set_session_workspace(&self, dir: Option<PathBuf>) {
        *self.session_workspace.write().await = dir;
    }

    /// Attach the workspace mapping store (global-default fallback).
    pub fn with_workspace_store(mut self, store: crate::workspaces::WorkspaceStore) -> Self {
        self.workspace_store = Some(store);
        self
    }

    /// Effective workspace for this loop: the session override, else the
    /// global default (env → stored default → `./workspace`).
    pub async fn workspace_dir(&self) -> PathBuf {
        if let Some(dir) = self.session_workspace.read().await.clone() {
            return dir;
        }
        match &self.workspace_store {
            Some(store) => store.global_dir(),
            None => crate::tools::resolve_workspace_dir(),
        }
    }

    /// Memory config for this loop, or `None` without a config store (tests).
    async fn memory_cfg(&self) -> Option<MemoryConfig> {
        match &self.config_manager {
            Some(cm) => Some(cm.memory_config().await),
            None => None,
        }
    }

    /// Combined memory text for this turn's `<memory-context>` slot, or
    /// `None` when memory is disabled, unconfigured, or empty. Read from
    /// disk every turn so tool saves, extractions, and hand edits apply to
    /// the very next request.
    async fn memory_reminder_text(&self) -> Option<String> {
        if !self.is_memory_enabled() {
            return None;
        }
        let store = self.memory_store.clone()?;
        let cfg = self.memory_cfg().await?;
        if !cfg.enabled {
            return None;
        }
        let ws = self.workspace_dir().await;
        let text = store.load_combined(cfg.scope, Some(&ws), cfg.max_chars.max(1024));
        if text.trim().is_empty() {
            None
        } else {
            Some(text)
        }
    }

    /// Execute the `memory_save` agent tool.
    async fn dispatch_memory_save(&self, args: &serde_json::Value) -> (String, bool) {
        let Some(store) = self.memory_store.clone() else {
            return (
                "Error: memory is not configured for this session.".to_string(),
                true,
            );
        };
        let parsed = match crate::memory::parse_save_args(args) {
            Ok(a) => a,
            Err(e) => return (format!("Error: {e}"), true),
        };
        let scope_cfg = match self.memory_cfg().await {
            Some(c) => c.scope,
            None => MemoryScope::Both,
        };
        let target = crate::memory::resolve_save_target(parsed.scope.as_deref(), scope_cfg);
        let ws = self.workspace_dir().await;
        match store.append_bullets(target, Some(&ws), &parsed.section, &[parsed.text.clone()]) {
            Ok(0) => ("Already in memory — nothing new saved.".to_string(), false),
            Ok(_) => {
                let location = match target {
                    MemoryFileScope::Global => "global",
                    MemoryFileScope::Workspace => "workspace",
                };
                (
                    format!("Saved to {location} memory ({}).", parsed.section),
                    false,
                )
            }
            Err(e) => (format!("Error saving memory: {e}"), true),
        }
    }

    /// Execute the `memory_forget` agent tool.
    async fn dispatch_memory_forget(&self, args: &serde_json::Value) -> (String, bool) {
        let Some(store) = self.memory_store.clone() else {
            return (
                "Error: memory is not configured for this session.".to_string(),
                true,
            );
        };
        let parsed = match crate::memory::parse_forget_args(args) {
            Ok(a) => a,
            Err(e) => return (format!("Error: {e}"), true),
        };
        let (both, only_workspace) =
            crate::memory::resolve_forget_target(parsed.scope.as_deref());
        let ws = self.workspace_dir().await;
        match store.remove_matching(both, only_workspace, Some(&ws), &parsed.pattern) {
            Ok(0) => (format!("No memories matched '{}'.", parsed.pattern), false),
            Ok(n) => (
                format!(
                    "Forgot {n} memor{} matching '{}'.",
                    if n == 1 { "y" } else { "ies" },
                    parsed.pattern
                ),
                false,
            ),
            Err(e) => (format!("Error forgetting memory: {e}"), true),
        }
    }

    /// Email tools are offered on parent loops only (like `memory`/`ask_user`:
    /// a delegated child must never send mail as the user) and only when the
    /// account is connected. Without a config store (tests) they stay hidden.
    async fn email_offerable(&self) -> bool {
        if self.subagent_depth >= SUBAGENT_MAX_DEPTH {
            return false;
        }
        match &self.config_manager {
            Some(cm) => {
                let cfg = cm.email_config().await;
                cfg.enabled && !cfg.refresh_token.trim().is_empty()
            }
            None => false,
        }
    }

    /// Execute the `send_email` agent tool (shares the Settings path).
    async fn dispatch_email_send(&self, args: &serde_json::Value) -> (String, bool) {
        let Some(cm) = self.config_manager.clone() else {
            return (
                "Error: email is not configured for this session.".to_string(),
                true,
            );
        };
        let parsed = match crate::email::parse_send_args(args) {
            Ok(a) => a,
            Err(e) => return (format!("Error: {e}"), true),
        };
        match crate::commands::email_send_inner(
            &cm,
            &parsed.to,
            &parsed.subject,
            &parsed.body_text,
            parsed.body_html.as_deref(),
            &parsed.cc,
            &parsed.bcc,
        )
        .await
        {
            Ok(id) => (format!("Email sent to {} (Gmail id {id}).", parsed.to), false),
            Err(e) => (format!("Error: {e}"), true),
        }
    }

    /// Execute the `list_emails` agent tool.
    async fn dispatch_email_list(&self, args: &serde_json::Value) -> (String, bool) {
        let Some(cm) = self.config_manager.clone() else {
            return (
                "Error: email is not configured for this session.".to_string(),
                true,
            );
        };
        let parsed = crate::email::parse_list_args(args);
        let (access_token, _) = match crate::email::valid_access_token(&cm).await {
            Ok(pair) => pair,
            Err(e) => return (format!("Error: {e}"), true),
        };
        let ids = match crate::email::list_message_ids(&access_token, &parsed.query, parsed.max_results).await
        {
            Ok(ids) => ids,
            Err(e) => return (format!("Error: {e}"), true),
        };
        if ids.is_empty() {
            return ("No messages matched.".to_string(), false);
        }
        let mut lines = Vec::with_capacity(ids.len());
        for id in &ids {
            match crate::email::get_metadata(&access_token, id).await {
                Ok(m) => lines.push(format!("- {} | {} | {} (id: {})", m.date, m.from, m.subject, m.id)),
                Err(_) => lines.push(format!("- (unreadable metadata) (id: {id})")),
            }
        }
        (lines.join("\n"), false)
    }

    /// Execute the `read_email` agent tool.
    async fn dispatch_email_read(&self, args: &serde_json::Value) -> (String, bool) {
        let Some(cm) = self.config_manager.clone() else {
            return (
                "Error: email is not configured for this session.".to_string(),
                true,
            );
        };
        let id = args
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(id) = id else {
            return (
                "Error: `id` (a Gmail message id from `list_emails`) is required.".to_string(),
                true,
            );
        };
        let (access_token, _) = match crate::email::valid_access_token(&cm).await {
            Ok(pair) => pair,
            Err(e) => return (format!("Error: {e}"), true),
        };
        match crate::email::get_message(&access_token, id).await {
            Ok(m) => (
                format!(
                    "From: {}\nTo: {}\nDate: {}\nSubject: {}\n\n{}",
                    m.from, m.to, m.date, m.subject, m.body
                ),
                false,
            ),
            Err(e) => (format!("Error: {e}"), true),
        }
    }

    /// Global `[interaction]` switch for the `ask_user` tool. Defaults on
    /// without a config store (tests).
    async fn ask_user_allowed(&self) -> bool {
        match &self.config_manager {
            Some(cm) => cm.interaction_config().await.ask_user_enabled,
            None => true,
        }
    }

    /// Execute the `ask_user` tool: publish the question card, then wait for
    /// the `answer_question` command — or for Stop, which must always unblock
    /// the wait (a bare channel await would hang the run forever).
    async fn dispatch_ask_user(
        &self,
        args: &serde_json::Value,
        token: &CancellationToken,
        sink: &Arc<dyn AgentEventSink>,
    ) -> (String, bool) {
        // Fail closed when there is nobody to answer (headless runs,
        // subagent children, hallucinated calls while disabled).
        if !self.interactive {
            return (
                "Error: cannot ask the user in this context (non-interactive run) — proceed with your best judgment."
                    .to_string(),
                true,
            );
        }
        if !self.ask_user_allowed().await {
            return (
                "Error: clarifying questions are disabled in settings — proceed with your best judgment."
                    .to_string(),
                true,
            );
        }
        let parsed = match crate::questions::parse_ask_batch(args) {
            Ok(b) => b,
            Err(e) => return (format!("Error: {e}"), true),
        };
        // Dynamic per-run budget counts QUESTIONS, not calls: a batch of 3
        // consumes 3. Briefing-phase questions (before the first action)
        // never count, so a thorough brief is not cut off mid-way and forced
        // back into guessing.
        let briefing = !self.acted.lock().map(|g| *g).unwrap_or(true);
        let cap =
            crate::questions::max_questions_per_run(self.budget().await.effective_max_segments());
        if !briefing {
            let batch_len = parsed.questions.len() as u32;
            let over = match self.questions_asked.lock() {
                Ok(mut guard) => {
                    let over = guard.saturating_add(batch_len) > cap;
                    if !over {
                        *guard = guard.saturating_add(batch_len);
                    }
                    over
                }
                Err(_) => true,
            };
            if over {
                return (
                    format!(
                        "Error: question budget exhausted ({cap} per run) — proceed with your best judgment."
                    ),
                    true,
                );
            }
        }
        let id = format!(
            "q-{}",
            self.question_seq.fetch_add(1, Ordering::Relaxed) + 1
        );
        let pending: Vec<crate::agent_event::PendingQuestion> = parsed
            .questions
            .iter()
            .enumerate()
            .map(|(i, q)| crate::agent_event::PendingQuestion {
                id: format!("{id}-{}", i + 1),
                question: q.question.clone(),
                options: q.options.clone(),
                allow_custom: q.allow_custom,
            })
            .collect();
        let (tx, rx) = tokio::sync::oneshot::channel();
        {
            let mut guard = self.pending_questions.lock().await;
            guard.insert(
                id.clone(),
                PendingEntry {
                    batch: PendingBatch {
                        id: id.clone(),
                        questions: pending.clone(),
                    },
                    tx,
                },
            );
        }
        sink
            .on_event(AgentEvent::QuestionAsked {
                id: id.clone(),
                questions: pending,
            })
            .await;
        let answers = tokio::select! {
            ans = rx => ans.unwrap_or_default(),
            () = token.cancelled() => {
                self.pending_questions.lock().await.remove(&id);
                return ("cancelled by user before answering".to_string(), true);
            }
        };
        self.pending_questions.lock().await.remove(&id);
        let pairs: Vec<(&str, &str)> = parsed
            .questions
            .iter()
            .enumerate()
            .map(|(i, q)| {
                (
                    q.question.as_str(),
                    answers.get(i).map(String::as_str).unwrap_or(""),
                )
            })
            .collect();
        (crate::questions::format_batch_result(&pairs), false)
    }

    /// Resolve the background-extraction provider: the session provider's
    /// credentials/base URL with the cheap extraction model swapped in.
    /// Falls back to the chat provider itself when the session id is unknown
    /// or the provider cannot swap models (external runtimes).
    async fn extraction_provider(&self, model: &str) -> Arc<dyn Provider> {
        let current = self.provider.read().await.clone();
        if !matches!(
            current.kind(),
            crate::providers::ProviderKind::OpenAi
                | crate::providers::ProviderKind::Anthropic
        ) {
            return current;
        }
        let pid = self
            .provider_id
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        if pid.is_empty() {
            return current;
        }
        let Some(cm) = &self.config_manager else {
            return current;
        };
        let key = cm.api_key(&pid).await;
        let settings = cm.provider_settings(&pid).await;
        let (base, kind) = match settings {
            Some(s) => (s.base_url, s.kind),
            None => (None, None),
        };
        if key.is_none() && base.is_none() {
            return current;
        }
        crate::providers::create_provider(&pid, key, base, Some(model.to_string()), kind)
            .unwrap_or(current)
    }

    /// Post-run background extraction: distill durable facts from the fresh
    /// transcript tail via a cheap model and merge them into MEMORY.md.
    /// Called fire-and-forget from `send_message` — it never blocks the
    /// reply. Every failure mode logs and returns; the next run retries
    /// after the cooldown.
    pub async fn maybe_extract_memories(&self) {
        if !self.is_memory_enabled() {
            return;
        }
        let Some(store) = self.memory_store.clone() else {
            return;
        };
        let Some(cfg) = self.memory_cfg().await else {
            return;
        };
        if !cfg.enabled || !cfg.auto_extract {
            return;
        }
        if let Ok(guard) = self.last_extraction.lock() {
            if guard
                .0
                .is_some_and(|at| at.elapsed().as_secs() < MEMORY_EXTRACT_COOLDOWN_SECS)
            {
                return;
            }
        }
        let items = self.chat.get_conversation().await;
        let mined = self.last_extraction.lock().map(|g| g.1).unwrap_or(0);
        if items.len() < mined.saturating_add(MEMORY_EXTRACT_MIN_NEW_ITEMS) {
            return;
        }
        let transcript = crate::memory::render_transcript(&items, MEMORY_EXTRACT_TRANSCRIPT_CHARS);
        if transcript.len() < MEMORY_EXTRACT_MIN_CHARS {
            return;
        }
        let provider = self.extraction_provider(&cfg.extract_model).await;
        let request = ConversationRequest {
            items: vec![ConversationItem::user(
                crate::memory::build_extraction_prompt(&transcript),
            )],
            ..Default::default()
        };
        let outcome = tokio::time::timeout(
            std::time::Duration::from_secs(MEMORY_EXTRACT_TIMEOUT_SECS),
            provider.complete(request),
        )
        .await;
        if let Ok(mut guard) = self.last_extraction.lock() {
            guard.0 = Some(std::time::Instant::now());
        }
        let response = match outcome {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                tracing::warn!("memory extraction call failed: {e}");
                return;
            }
            Err(_) => {
                tracing::warn!("memory extraction timed out");
                return;
            }
        };
        let pairs = crate::memory::parse_extraction(&response.assistant_text());
        if pairs.is_empty() {
            // Nothing durable — still advance the cursor so the same
            // transcript tail is not re-scanned every cooldown window.
            if let Ok(mut guard) = self.last_extraction.lock() {
                guard.1 = items.len();
            }
            return;
        }
        let ws = self.workspace_dir().await;
        let mut saved = 0usize;
        for (section, bullet) in &pairs {
            // Project conventions belong to the workspace file; personal
            // facts and preferences are global. Honors the config scope.
            let mut target = crate::memory::resolve_save_target(None, cfg.scope);
            if section == "Notes" && cfg.scope.includes_workspace() {
                target = MemoryFileScope::Workspace;
            }
            match store.append_bullets(target, Some(&ws), section, std::slice::from_ref(bullet)) {
                Ok(n) => saved += n,
                Err(e) => tracing::warn!("memory extraction store failed: {e}"),
            }
        }
        if let Ok(mut guard) = self.last_extraction.lock() {
            guard.1 = items.len();
        }
        tracing::info!(
            "memory extraction: {saved} new from {} candidates",
            pairs.len()
        );
    }

    /// Cancel the in-flight run, if any (§5.6-C). Sync and idempotent;
    /// cancelling with no active run is a no-op. The loop notices at the top
    /// of the next turn (and aborts a pending provider call) and emits
    /// `AgentEvent::Cancelled`.
    pub fn cancel_current_run(&self) {
        if let Ok(guard) = self.cancel.lock() {
            guard.cancel();
        }
    }

    /// Snapshot the per-task token/cost ledger (§5.6-B).
    pub async fn usage_snapshot(&self) -> crate::usage::UsageSnapshot {
        self.usage.lock().await.snapshot()
    }

    /// Align the session's sampling-config window with the active provider
    /// (§5.6-E). Call after a provider switch so compaction keeps tracking
    /// the real model window.
    pub async fn sync_context_window(&self) -> bool {
        let window = self.provider.read().await.context_window();
        crate::tools::sync_chat_context_window(&self.chat, window).await
    }

    /// Apply (or clear) the reasoning effort for future requests. `effort` is
    /// a lowercase tier name (`none`…`max`, with `extra` aliased to `xhigh`).
    /// Clears the stored effort whenever the provider kind cannot accept
    /// `reasoning_effort` or no value is given, so a switch to an unsupported
    /// provider never forwards a stale effort upstream.
    pub async fn set_reasoning_effort(&self, effort: Option<&str>) -> Result<(), String> {
        let supported = self.provider.read().await.capabilities().supports_reasoning_effort;
        let parsed = match effort.map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) if supported => {
                let normalized = if raw.eq_ignore_ascii_case("extra") { "xhigh" } else { raw };
                Some(normalized.parse::<ReasoningEffort>()?)
            }
            _ => None,
        };
        if let Some(mut config) = self.chat.get_sampling_config().await {
            config.reasoning_effort = parsed;
            self.chat.update_sampling_config(config);
        }
        Ok(())
    }

    /// Effective turn/segment budgets: live config when attached, the
    /// `MAX_TURNS` / `MAX_SEGMENTS` defaults otherwise.
    async fn budget(&self) -> BudgetConfig {
        match &self.config_manager {
            Some(manager) => manager.budget_config().await,
            None => BudgetConfig::default(),
        }
    }

    /// Effective context window (§5.6-E): the chat handle's live sampling
    /// config wins (it tracks provider switches via `sync_chat_context_window`),
    /// then the active provider's native window, then the 128k default.
    async fn effective_context_window(&self) -> u64 {
        if let Some(cfg) = self.chat.get_sampling_config().await {
            return cfg.context_window.get();
        }
        self.provider.read().await.context_window()
    }

    fn current_token(&self) -> CancellationToken {
        self.cancel
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_else(|_| CancellationToken::new())
    }

    /// Replace the run token with a fresh one and return it. Called at the
    /// start of every segmented run so a previous cancel never leaks across
    /// tasks.
    fn reset_cancel_token(&self) -> CancellationToken {
        let token = CancellationToken::new();
        if let Ok(mut guard) = self.cancel.lock() {
            *guard = token.clone();
        }
        token
    }

    /// Tool specs offered to the model this turn: the bridge definitions,
    /// plus the `subagent` delegation tool on parent loops only (§5.6-D).
    async fn tool_specs(&self) -> Vec<ToolSpec> {
        let mut specs: Vec<ToolSpec> = self
            .tools
            .tool_definitions()
            .await
            .into_iter()
            .map(ToolSpec::from)
            .collect();
        if self.subagent_depth < SUBAGENT_MAX_DEPTH {
            let profiles = self.available_profiles().await;
            let max_concurrent = self
                .orchestration_config()
                .await
                .max_concurrent_subagents;
            specs.push(subagent_tool_spec_with_profiles_and_limit(
                &profiles,
                max_concurrent,
            ));
            specs.push(subagents_batch_tool_spec_with_profiles_and_limit(
                &profiles,
                max_concurrent,
            ));
        }
        // Memory tools live on parent loops only, like `subagent`: a child
        // saving directly would double-record once its summary lands, and a
        // fresh child context must not inherit long-term state.
        if self.memory_store.is_some()
            && self.is_memory_enabled()
            && self.subagent_depth < SUBAGENT_MAX_DEPTH
        {
            specs.push(crate::memory::memory_save_tool_spec());
            specs.push(crate::memory::memory_forget_tool_spec());
        }
        // Clarifying questions: interactive parent loops only, and only when
        // the global switch allows. Children and headless runs never see it.
        if self.interactive
            && self.subagent_depth < SUBAGENT_MAX_DEPTH
            && self.ask_user_allowed().await
        {
            specs.push(crate::questions::ask_user_tool_spec());
        }
        // Gmail tools: parent loops with a connected account only. Offering
        // them is per-turn, so connecting/disconnecting in Settings takes
        // effect on the very next turn without a restart.
        if self.email_offerable().await {
            specs.push(crate::email::send_email_tool_spec());
            specs.push(crate::email::list_emails_tool_spec());
            specs.push(crate::email::read_email_tool_spec());
        }
        // Defense-in-depth profile filtering: child loops never even see
        // disallowed tools (saves prompt tokens and prevents confusion).
        if let Some(filter) = &self.tool_filter {
            specs.retain(|spec| filter.is_allowed(&spec.name));
        }
        specs
    }

    /// Send a user message and run the agent until the model stops on its own
    /// or the turn budget runs out (warn → wrap-up → hard ceiling). Events are
    /// streamed to `sink`. Single-segment entry point; the segmented runner
    /// ([`Self::send_user_message_auto`]) calls [`Self::run_segment`] per
    /// segment.
    pub async fn send_user_message(
        &self,
        text: &str,
        sink: Arc<dyn AgentEventSink>,
    ) -> Result<RunOutcome> {
        let budget = self.budget().await;
        let token = self.current_token();
        self.run_segment(ConversationItem::user(text), sink, 1, None, None, &budget, &token)
            .await
    }

    /// One budgeted segment: at most `turn_cap.unwrap_or(max_turns)` tool
    /// turns, then a forced no-tools wrap-up. `segment` numbers the segment
    /// inside the current task (1-based) for usage/cancel events.
    async fn run_segment(
        &self,
        prompt: ConversationItem,
        sink: Arc<dyn AgentEventSink>,
        segment: u32,
        turn_cap: Option<u32>,
        // Cumulative child token cap (`None` = uncapped). Checked right after
        // each provider turn so an over-cap child never executes more tools.
        token_cap: Option<u64>,
        budget: &BudgetConfig,
        token: &CancellationToken,
    ) -> Result<RunOutcome> {
        self.chat.push_user_message(prompt);
        self.usage.lock().await.begin_segment(segment);
        // Freeze the memory block once per segment: it sits inside the request
        // prefix, so recomputing it every turn could change bytes between
        // turns and bust the provider's prefix cache.
        let memory_reminder = self.memory_reminder_text().await;

        // Turn budget: config-driven, with the subagent child cap overriding
        // the per-segment budget when present (already clamped to ≤ 10).
        let max_turns = turn_cap.unwrap_or_else(|| budget.effective_max_turns());
        let warning_at = max_turns.saturating_sub(3).max(1);
        let wrap_up_at = max_turns + 1;
        let hard_ceiling = max_turns + 2;
        let remaining_at_warn = max_turns.saturating_sub(warning_at);

        let mut turn: u32 = 0;
        let hit_budget;
        let mut wrap_up_text: Option<String> = None;
        loop {
            if token.is_cancelled() {
                sink.on_event(AgentEvent::Cancelled { segment }).await;
                anyhow::bail!("run cancelled by user");
            }

            turn += 1;

            if turn > hard_ceiling {
                anyhow::bail!("hard turn ceiling reached ({turn})");
            }

            // Wrap-up turn and beyond: offer no tools so the model is
            // forced into a text answer instead of another tool call.
            // `>=` (not `==`) so the hard-ceiling turn also withholds
            // tools; hallucinated calls on these turns are refused below
            // instead of being executed.
            let wrap_up = turn >= wrap_up_at;
            let specs: Vec<ToolSpec> = if wrap_up {
                Vec::new()
            } else {
                self.tool_specs().await
            };

            if wrap_up {
                self.chat
                    .push_user_message(ConversationItem::user(WRAP_UP_PROMPT));
            } else if turn == warning_at {
                self.chat
                    .push_user_message(ConversationItem::user(BUDGET_WARNING_PROMPT));
                sink.on_event(AgentEvent::BudgetWarning {
                    remaining: remaining_at_warn,
                })
                .await;
            }

            let Some(request) = self
                .chat
                .build_request(
                    specs,
                    memory_reminder.clone(),
                    false,
                    None,
                    "conv-1".to_string(),
                    format!("req-{turn}"),
                )
                .await
            else {
                anyhow::bail!("chat actor is dead");
            };

            sink.on_event(AgentEvent::TurnStarted { turn }).await;
            sink.on_event(AgentEvent::ThinkingStarted { turn }).await;
            // NOTE: no per-turn "building request" ThinkingStep here. It fired
            // on every turn (3 emits/turn total), each one appending to the
            // transcript's thinking steps and re-rendering the frontend.

            let provider = self.provider.read().await.clone();
            // Live token streaming: the provider forwards sampler deltas into
            // `delta_rx` (visible answer) and `reasoning_rx` (model reasoning
            // channel) while the final response is collected.
            let (delta_tx, mut delta_rx) = mpsc::unbounded_channel::<String>();
            let (reasoning_tx, mut reasoning_rx) = mpsc::unbounded_channel::<String>();
            let mut provider_fut = std::pin::pin!(
                provider.complete_streaming_with_reasoning(request, delta_tx, reasoning_tx)
            );
            let mut streamed_text = false;
            let mut deltas_open = true;
            let mut reasoning_open = true;
            let response = loop {
                tokio::select! {
                    biased;
                    r = &mut provider_fut => match r {
                        Ok(r) => break r,
                        Err(e) => {
                            let message = friendly_provider_error(&e.to_string());
                            sink.on_event(AgentEvent::Error {
                                message: message.clone(),
                            })
                            .await;
                            anyhow::bail!(message);
                        }
                    },
                    d = delta_rx.recv(), if deltas_open => match d {
                        Some(text) => {
                            streamed_text = true;
                            sink.on_event(AgentEvent::AssistantText { text }).await;
                        }
                        None => deltas_open = false,
                    },
                    // Native reasoning stream: lands in the same visible
                    // thought timeline the loop already emits, so the UI's
                    // "Thought for Ns" block shows real reasoning instead of
                    // only loop bookkeeping lines.
                    d = reasoning_rx.recv(), if reasoning_open => match d {
                        Some(text) => {
                            sink.on_event(AgentEvent::ThinkingStep { turn, text }).await;
                        }
                        None => reasoning_open = false,
                    },
                    () = token.cancelled() => {
                        sink.on_event(AgentEvent::Cancelled { segment }).await;
                        anyhow::bail!("run cancelled by user");
                    }
                }
            };
            // Deltas that raced past provider completion are still owed to the UI.
            while let Ok(text) = delta_rx.try_recv() {
                streamed_text = true;
                sink.on_event(AgentEvent::AssistantText { text }).await;
            }

            sink.on_event(AgentEvent::ThinkingStep {
                turn,
                text: format!("provider returned {} item(s)", response.items.len()),
            })
            .await;

            self.record_usage(segment, turn, &response, &sink, budget)
                .await;
            if let Some(cap) = token_cap {
                let used = self.usage.lock().await.snapshot().total_tokens;
                if used >= cap {
                    anyhow::bail!(
                        "token cap reached for subagent ({used}/{cap} tokens); stopping"
                    );
                }
            }
            if self.spend_capped(budget).await {
                // Backstop: mid-segment trips still bail (the segment-boundary
                // check in `send_user_message_auto` stops gracefully instead).
                let total = self.usage.lock().await.cost_usd();
                let cap = budget.spend_cap_usd.unwrap_or(0.0);
                let message = format!(
                    "spend cap exceeded: ${total:.4} used (cap ${cap:.4}); stopping further segments"
                );
                sink.on_event(AgentEvent::SpendCapReached {
                    spent_usd: total,
                    cap_usd: cap,
                })
                .await;
                // Deliberately *not* an `Error` event: hitting the cap is a
                // graceful stop. Emitting both finalized the run twice and the
                // UI overwrote "Stopped at cap" with "Failed after …".
                anyhow::bail!(message);
            }

            // Full-text fallback: only when the provider streamed no deltas
            // (external/non-native backends). Re-emitting streamed text would
            // render the reply twice.
            let text = response.assistant_text();
            if !text.is_empty() && !streamed_text {
                sink.on_event(AgentEvent::AssistantText { text: text.clone() })
                    .await;
            }

            // Record the assistant turn (trailing Assistant item).
            if let Some(assistant) = response.assistant().cloned() {
                self.chat
                    .push_assistant_response(ConversationItem::Assistant(assistant));
            }

            let calls = response.tool_calls().to_vec();
            if calls.is_empty() {
                // On the wrap-up turn no tools were offered, so this break is
                // the natural end of a budgeted segment.
                hit_budget = wrap_up;
                if wrap_up {
                    wrap_up_text = (!text.is_empty()).then_some(text);
                }
                break;
            }

            // Wrap-up hardening: no tools were offered this turn, so tool
            // calls emitted anyway must NOT be executed. Refuse each with an
            // error tool result and end the segment recoverably instead of
            // running into the hard-ceiling `bail!`.
            if wrap_up {
                for call in &calls {
                    let name = call.name.clone();
                    let id = call.id.to_string();
                    sink.on_event(AgentEvent::ToolCallStarted {
                        name: name.clone(),
                        args: call.arguments.to_string(),
                    })
                    .await;
                    let refused =
                        format!("{TOOL_ERROR_PREFIX}no tools available this turn; answer in text");
                    sink.on_event(AgentEvent::ToolCallCompleted {
                        name: name.clone(),
                        output: refused.clone(),
                    })
                    .await;
                    self.chat
                        .push_tool_result(ConversationItem::tool_result(id, refused));
                }
                hit_budget = true;
                wrap_up_text = (!text.is_empty()).then_some(text);
                break;
            }

            // When a parent assistant turn emits ≥ 2 `subagent` calls at once,
            // execute them concurrently through the shared conflict-safe
            // scheduler instead of paying N sequential round-trips.
            let mut parallel_subagent_results: HashMap<usize, (String, bool)> = HashMap::new();
            let subagent_call_indices: Vec<usize> = if self.subagent_depth < SUBAGENT_MAX_DEPTH
                && !token.is_cancelled()
            {
                calls
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, c)| (c.name == SUBAGENT_TOOL_NAME).then_some(idx))
                    .collect()
            } else {
                Vec::new()
            };
            if subagent_call_indices.len() >= 2 {
                let mut valid_indices: Vec<usize> = Vec::new();
                let mut parsed_batch: Vec<SubagentArgs> = Vec::new();
                for &idx in &subagent_call_indices {
                    let call = &calls[idx];
                    sink.on_event(AgentEvent::ThinkingStep {
                        turn,
                        text: format!("executing tool `{}` (parallel)", call.name),
                    })
                    .await;
                    sink.on_event(AgentEvent::ToolCallStarted {
                        name: call.name.clone(),
                        args: call.arguments.to_string(),
                    })
                    .await;
                    let parsed_args = serde_json::from_str::<serde_json::Value>(&call.arguments)
                        .or_else(|err| repair_tool_arguments(&call.arguments).ok_or(err));
                    match parsed_args {
                        Err(e) => {
                            parallel_subagent_results.insert(
                                idx,
                                (format!("invalid tool arguments for `{}`: {e}", call.name), true),
                            );
                        }
                        Ok(val) => match crate::subagents::parse_subagent_args(&val) {
                            Err(e) => {
                                parallel_subagent_results
                                    .insert(idx, (format!("Error: invalid subagent arguments: {e}"), true));
                            }
                            Ok(sa) => {
                                valid_indices.push(idx);
                                parsed_batch.push(sa);
                            }
                        },
                    }
                }
                if !parsed_batch.is_empty() {
                    let entries = self.run_subagent_tasks(parsed_batch, token, &sink).await;
                    for (idx, (_label, res)) in valid_indices.into_iter().zip(entries.into_iter()) {
                        match res {
                            Ok(summary) => {
                                parallel_subagent_results.insert(idx, (summary, false));
                            }
                            Err(err) => {
                                parallel_subagent_results
                                    .insert(idx, (format!("Error: subagent failed: {err}"), true));
                            }
                        }
                    }
                }
            }

            for (idx, call) in calls.iter().enumerate() {
                // If this `subagent` call already ran in the parallel batch
                // above, emit its completion in original call order.
                if let Some((result_text, is_error)) = parallel_subagent_results.remove(&idx) {
                    let name = call.name.clone();
                    let id = call.id.to_string();
                    let tool_budget = match &self.config_manager {
                        Some(manager) => manager
                            .read()
                            .await
                            .context
                            .tool_output_budgets
                            .get(&*name)
                            .copied()
                            .filter(|&b| b > 0 && b < MAX_TOOL_OUTPUT_BYTES)
                            .unwrap_or(MAX_TOOL_OUTPUT_BYTES),
                        None => MAX_TOOL_OUTPUT_BYTES,
                    };
                    let result_text =
                        format_tool_result(truncate_output_with(&result_text, tool_budget), is_error);
                    sink.on_event(AgentEvent::ToolCallCompleted {
                        name: name.clone(),
                        output: result_text.clone(),
                    })
                    .await;
                    self.chat
                        .push_tool_result(ConversationItem::tool_result(id, result_text));
                    continue;
                }

                // The assistant message carrying *every* tool call in this batch was
                // already persisted, so refuse the remainder instead of bailing with
                // dangling calls (the same shape the wrap-up hardening avoids).
                if token.is_cancelled() {
                    for pending in &calls[idx..] {
                        let pending_name = pending.name.clone();
                        let refused =
                            format!("{TOOL_ERROR_PREFIX}cancelled by user before execution");
                        sink.on_event(AgentEvent::ToolCallStarted {
                            name: pending_name.clone(),
                            args: pending.arguments.to_string(),
                        })
                        .await;
                        sink.on_event(AgentEvent::ToolCallCompleted {
                            name: pending_name.clone(),
                            output: refused.clone(),
                        })
                        .await;
                        self.chat
                            .push_tool_result(ConversationItem::tool_result(
                                pending.id.to_string(),
                                refused,
                            ));
                    }
                    sink.on_event(AgentEvent::Cancelled { segment }).await;
                    anyhow::bail!("run cancelled by user");
                }

                let name = call.name.clone();
                let id = call.id.to_string();
                sink.on_event(AgentEvent::ThinkingStep {
                    turn,
                    text: format!("executing tool `{name}`"),
                })
                .await;
                sink.on_event(AgentEvent::ToolCallStarted {
                    name: name.clone(),
                    args: call.arguments.to_string(),
                })
                .await;

                // Arg safety: strict parse first, then a cosmetic repair pass
                // (fences/prose/trailing commas); a genuinely malformed call
                // still becomes an error tool result instead of running on
                // `Null` args.
                let parsed_args = serde_json::from_str::<serde_json::Value>(&call.arguments)
                    .or_else(|err| repair_tool_arguments(&call.arguments).ok_or(err));
                let (result_text, is_error) = match parsed_args {
                    Err(e) => (format!("invalid tool arguments for `{name}`: {e}"), true),
                    Ok(args) => {
                        self.dispatch_tool_call(&name, &args, &id, token, &sink)
                            .await
                    }
                };

                // Truncate before history, then mark errors — the stored (and
                // re-sent) tool result is the shaped one, not just the render.
                // Per-tool budgets (Phase 3 tuning) only ever shrink below the
                // 12 KB default; unlisted tools use the default.
                let tool_budget = match &self.config_manager {
                    Some(manager) => manager
                        .read()
                        .await
                        .context
                        .tool_output_budgets
                        .get(&*name)
                        .copied()
                        .filter(|&b| b > 0 && b < MAX_TOOL_OUTPUT_BYTES)
                        .unwrap_or(MAX_TOOL_OUTPUT_BYTES),
                    None => MAX_TOOL_OUTPUT_BYTES,
                };
                let result_text =
                    format_tool_result(truncate_output_with(&result_text, tool_budget), is_error);

                sink.on_event(AgentEvent::ToolCallCompleted {
                    name: name.clone(),
                    output: result_text.clone(),
                })
                .await;

                self.chat
                    .push_tool_result(ConversationItem::tool_result(id, result_text));
            }

            // Mid-segment compaction: after each turn's tool results land,
            // check estimated context occupancy against the `CompactPolicy`
            // threshold and checkpoint when crossed. Runs between turns so it
            // can never race an in-flight provider call; a short history or
            // disabled policy simply skips.
            self.maybe_compact(None).await;
        }

        sink.on_event(AgentEvent::TurnCompleted).await;
        // Durability for the batched JSONL writes (`write_item` flushes by
        // buffer size, not per line): push everything to disk at the segment
        // boundary. Fire-and-forget — a dead actor simply drops it.
        self.chat.flush();
        Ok(RunOutcome {
            hit_budget,
            wrap_up_text,
        })
    }

    /// Dispatch one parsed tool call. The `subagent` delegation tool (§5.6-D)
    /// and the workspace `write_to_file` shim are handled in-loop; everything
    /// else goes to the bridge.
    async fn dispatch_tool_call(
        &self,
        name: &str,
        args: &serde_json::Value,
        id: &str,
        token: &CancellationToken,
        sink: &Arc<dyn AgentEventSink>,
    ) -> (String, bool) {
        // Everything reaching dispatch really executes (refusals and bad
        // args are rejected before this point), so mark state-changing
        // calls: the briefing phase ends at the first action.
        if tool_marks_acted(name) {
            if let Ok(mut acted) = self.acted.lock() {
                *acted = true;
            }
        }
        if let Some(guard) = &self.permission_guard {
            match guard.check(name, args).await {
                Ok(true) => {}
                Ok(false) => {
                    return (
                        format!("`{name}` was blocked by this session's permission policy."),
                        true,
                    )
                }
                Err(e) => return (format!("permission check failed for `{name}`: {e}"), true),
            }
        }
        // Workspace sandbox: when the user limited the agent to its workspace,
        // reject any path/shell argument that resolves outside the folder
        // before the tool runs (fail closed).
        if let Some(manager) = &self.config_manager {
            if manager.workspace_access().await == crate::config::WorkspaceAccess::WorkspaceOnly {
                let ws = self.workspace_dir().await;
                if let Err(reason) = crate::tools::enforce_workspace_scope(name, args, &ws) {
                    return (format!("`{name}` blocked: {reason}"), true);
                }
            }
        }
        // Subagent profile tool filter (fail closed on hallucinated calls).
        if let Some(filter) = &self.tool_filter
            && !filter.is_allowed(name)
        {
            return (
                format!(
                    "`{name}` is not permitted for this subagent profile (blocked by tool filter)."
                ),
                true,
            );
        }
        // Subagent declared write scope guard (for parallel edit safety).
        if !self.scope_paths.is_empty() {
            let ws = self.workspace_dir().await;
            if let Err(reason) = enforce_subagent_scope_paths(name, args, &ws, &self.scope_paths) {
                return (format!("`{name}` blocked: {reason}"), true);
            }
        }
        if name == SUBAGENT_TOOL_NAME {
            return self.dispatch_subagent(args, token, sink).await;
        }
        if name == SUBAGENTS_BATCH_TOOL_NAME {
            return self.dispatch_subagent_batch(args, token, sink).await;
        }
        if name == crate::memory::MEMORY_SAVE_TOOL_NAME {
            return self.dispatch_memory_save(args).await;
        }
        if name == crate::memory::MEMORY_FORGET_TOOL_NAME {
            return self.dispatch_memory_forget(args).await;
        }
        if name == crate::questions::ASK_USER_TOOL_NAME {
            return self.dispatch_ask_user(args, token, sink).await;
        }
        if name == crate::email::EMAIL_SEND_TOOL_NAME {
            return self.dispatch_email_send(args).await;
        }
        if name == crate::email::EMAIL_LIST_TOOL_NAME {
            return self.dispatch_email_list(args).await;
        }
        if name == crate::email::EMAIL_READ_TOOL_NAME {
            return self.dispatch_email_read(args).await;
        }
        match name {
            "write_to_file" | "write_file" | "create_file" => {
                let ws = self.workspace_dir().await;
                match crate::tools::execute_write_to_file(args, &ws) {
                    Ok(msg) => (msg, false),
                    Err(e) => (format!("Error executing write_to_file: {e}"), true),
                }
            }
            _ => {
                // Race the tool against the cancel token: a long `run_terminal_cmd`
                // or `web_fetch` would otherwise keep the run alive after Stop and
                // the remaining calls in this batch would still execute.
                // The session workspace rides along as a per-call override
                // (stack-local in the runtime), so concurrent sessions in
                // different folders never race each other's cwd.
                let cwd = Some(self.workspace_dir().await);
                tokio::select! {
                    called = self.tools.call_with_cwd(name, args.clone(), id, cwd) => match called {
                        Ok(res) => (res.prompt_text, false),
                        Err(e) => (format!("Error: tool `{name}` failed: {e}"), true),
                    },
                    () = token.cancelled() => {
                        (format!("cancelled by user before `{name}` completed"), true)
                    }
                }
            }
        }
    }

    /// Run a single `subagent` delegation: resolve profile, spawn a bounded
    /// child loop, and return its compact summary as the tool result.
    async fn dispatch_subagent(
        &self,
        args: &serde_json::Value,
        token: &CancellationToken,
        sink: &Arc<dyn AgentEventSink>,
    ) -> (String, bool) {
        if self.subagent_depth >= SUBAGENT_MAX_DEPTH {
            return (
                "Error: nested subagents are not allowed; solve this directly instead.".to_string(),
                true,
            );
        }
        let parsed = match crate::subagents::parse_subagent_args(args) {
            Ok(parsed) => parsed,
            Err(e) => return (format!("Error: invalid subagent arguments: {e}"), true),
        };
        let profiles = self.available_profiles().await;
        let profile = match resolve_profile(&profiles, parsed.agent.as_deref()) {
            Ok(p) => p.clone(),
            Err(e) => return (format!("Error: {e}"), true),
        };
        let budget_turns = parsed.budget_turns.unwrap_or(profile.max_turns);
        let budget = self.budget().await;
        if self.spend_capped(&budget).await {
            return (
                "Error: spend cap reached before subagent launch; wrap up instead.".to_string(),
                true,
            );
        }
        match self
            .spawn_subagent_with_profile(
                &parsed.goal,
                &profile,
                budget_turns,
                parsed.scope_paths,
                token,
                sink,
            )
            .await
        {
            Ok(summary) => (summary, false),
            Err(e) => (format!("Error: subagent failed: {e}"), true),
        }
    }

    /// Run a dynamic parallel fan-out batch (`subagents` tool).
    ///
    /// Scheduling rules:
    /// - Total concurrent children capped by the live orchestration config
    ///   (default [`crate::subagents::MAX_CONCURRENT_SUBAGENTS`], max 8).
    /// - `read_only` tasks run in parallel immediately.
    /// - `edit` tasks with non-overlapping `scope_paths` run in parallel.
    /// - Overlapping or unscoped `edit` tasks wait until conflicting edits
    ///   finish (deadlock-free, no semaphore held while waiting).
    /// - Partial failures never discard sibling results.
    async fn dispatch_subagent_batch(
        &self,
        args: &serde_json::Value,
        token: &CancellationToken,
        sink: &Arc<dyn AgentEventSink>,
    ) -> (String, bool) {
        if self.subagent_depth >= SUBAGENT_MAX_DEPTH {
            return (
                "Error: nested subagents are not allowed; solve this directly instead.".to_string(),
                true,
            );
        }
        let parsed_tasks = match parse_subagent_batch_args(args) {
            Ok(tasks) => tasks,
            Err(e) => return (format!("Error: invalid subagents batch arguments: {e}"), true),
        };
        let budget = self.budget().await;
        if self.spend_capped(&budget).await {
            return (
                "Error: spend cap reached before subagent batch launch; wrap up instead."
                    .to_string(),
                true,
            );
        }
        let entries = self.run_subagent_tasks(parsed_tasks, token, sink).await;
        let all_failed = entries.iter().all(|(_, r)| r.is_err());
        (render_subagent_batch_summary(&entries), all_failed)
    }

    /// Execute a list of [`SubagentArgs`] through the conflict-safe parallel
    /// scheduler, returning `(agent_label, Result<summary, error>)` in exact
    /// input order. Shared by `subagents` batch tool and multi-`subagent` turns.
    async fn run_subagent_tasks(
        &self,
        parsed_tasks: Vec<SubagentArgs>,
        token: &CancellationToken,
        sink: &Arc<dyn AgentEventSink>,
    ) -> Vec<(String, Result<String, String>)> {
        let profiles = self.available_profiles().await;
        let budget = self.budget().await;

        // Resolve all profiles up front so typos fail cleanly per task while
        // valid siblings still proceed.
        let resolved: Vec<(SubagentArgs, Result<AgentProfile, String>)> = parsed_tasks
            .into_iter()
            .map(|item| {
                let res = resolve_profile(&profiles, item.agent.as_deref()).cloned();
                (item, res)
            })
            .collect();

        // Global concurrency comes from the live orchestration config (clamped
        // 1..=8); each profile may further cap its own in-flight runs.
        let orchestration = self.orchestration_config().await;
        let global_limit = orchestration
            .max_concurrent_subagents
            .clamp(1, crate::config::MAX_ORCHESTRATION_CONCURRENCY);
        let sem = Arc::new(tokio::sync::Semaphore::new(global_limit));
        let mut profile_sems: HashMap<String, Arc<tokio::sync::Semaphore>> = HashMap::new();
        for (_, prof_res) in &resolved {
            if let Ok(profile) = prof_res {
                if let Some(limit) = profile.max_concurrent {
                    let key = profile.name.to_ascii_lowercase();
                    profile_sems.entry(key).or_insert_with(|| {
                        Arc::new(tokio::sync::Semaphore::new(
                            limit.clamp(1, crate::config::MAX_ORCHESTRATION_CONCURRENCY),
                        ))
                    });
                }
            }
        }
        let active_scopes: ActiveEditScopes = Arc::new(Mutex::new(Vec::new()));
        let scope_notify = Arc::new(tokio::sync::Notify::new());
        let mut slot_seq: u64 = 0;

        let futs = resolved.into_iter().map(|(item, prof_res)| {
            let sem = Arc::clone(&sem);
            let active_scopes = Arc::clone(&active_scopes);
            let scope_notify = Arc::clone(&scope_notify);
            let budget = budget.clone();
            let profile_sem = prof_res
                .as_ref()
                .ok()
                .and_then(|p| profile_sems.get(&p.name.to_ascii_lowercase()).cloned());
            slot_seq += 1;
            let slot_id = slot_seq;
            async move {
                let label = item
                    .agent
                    .clone()
                    .unwrap_or_else(|| "general".to_string());
                let profile = match prof_res {
                    Ok(p) => p,
                    Err(e) => return (label, Err(e)),
                };
                if token.is_cancelled() {
                    return (label, Err("cancelled by user before launch".to_string()));
                }
                if self.spend_capped(&budget).await {
                    return (
                        label,
                        Err("spend cap reached before subagent launch".to_string()),
                    );
                }

                let is_edit = profile.mode == AgentMode::Edit;
                let scopes = item.scope_paths.clone();

                // Wait for any conflicting in-flight edit scope BEFORE taking a
                // concurrency slot so blocked writers never starve readers.
                struct ScopeGuard {
                    slot_id: u64,
                    scopes: ActiveEditScopes,
                    notify: Arc<tokio::sync::Notify>,
                    active: bool,
                }
                impl Drop for ScopeGuard {
                    fn drop(&mut self) {
                        if !self.active {
                            return;
                        }
                        if let Ok(mut guard) = self.scopes.try_lock() {
                            guard.retain(|(id, _)| *id != self.slot_id);
                            self.notify.notify_waiters();
                        }
                    }
                }

                let mut _scope_guard = ScopeGuard {
                    slot_id,
                    scopes: Arc::clone(&active_scopes),
                    notify: Arc::clone(&scope_notify),
                    active: false,
                };

                if is_edit {
                    loop {
                        if token.is_cancelled() {
                            return (label, Err("cancelled by user while queued".to_string()));
                        }
                        let notified = scope_notify.notified();
                        {
                            let mut active = active_scopes.lock().await;
                            let conflict = active
                                .iter()
                                .any(|(_, other)| edit_scopes_conflict(&scopes, other));
                            if !conflict {
                                active.push((slot_id, scopes.clone()));
                                _scope_guard.active = true;
                                break;
                            }
                        }
                        tokio::select! {
                            () = notified => {}
                            () = token.cancelled() => {
                                return (label, Err("cancelled by user while queued".to_string()));
                            }
                        }
                    }
                }

                // Per-profile cap first, then the shared global cap, so a
                // busy profile never holds a global slot while queued behind
                // its own limit.
                let _profile_permit = match profile_sem {
                    Some(psem) => {
                        let p = tokio::select! {
                            p = psem.acquire_owned() => match p {
                                Ok(p) => p,
                                Err(_) => return (label, Err("profile scheduler closed".to_string())),
                            },
                            () = token.cancelled() => {
                                return (label, Err("cancelled by user while queued".to_string()));
                            }
                        };
                        Some(p)
                    }
                    None => None,
                };
                let permit = tokio::select! {
                    p = sem.acquire_owned() => match p {
                        Ok(p) => p,
                        Err(_) => return (label, Err("scheduler closed".to_string())),
                    },
                    () = token.cancelled() => {
                        return (label, Err("cancelled by user while queued".to_string()));
                    }
                };

                let budget_turns = item.budget_turns.unwrap_or(profile.max_turns);
                let result = self
                    .spawn_subagent_with_profile(
                        &item.goal,
                        &profile,
                        budget_turns,
                        scopes,
                        token,
                        sink,
                    )
                    .await
                    .map_err(|e| e.to_string());

                drop(permit);
                if _scope_guard.active {
                    let mut active = active_scopes.lock().await;
                    active.retain(|(id, _)| *id != slot_id);
                    _scope_guard.active = false;
                    scope_notify.notify_waiters();
                }

                (profile.name, result)
            }
        });

        futures_util::future::join_all(futs).await
    }

    /// Backward-compatible wrapper used by existing unit tests (defaults to `general` profile).
    #[cfg(test)]
    async fn spawn_subagent(
        &self,
        goal: &str,
        budget_turns: u32,
        token: &CancellationToken,
        sink: &Arc<dyn AgentEventSink>,
    ) -> Result<String> {
        let profiles = self.available_profiles().await;
        let profile = resolve_profile(&profiles, Some("general"))
            .map_err(anyhow::Error::msg)?
            .clone();
        self.spawn_subagent_with_profile(goal, &profile, budget_turns, Vec::new(), token, sink)
            .await
    }

    /// Spawn a child loop with a named profile, fresh in-memory context,
    /// defense-in-depth tool filtering, optional model override, timeout,
    /// and tagged `Subagent*` lifecycle events. Parent sees summary only.
    async fn spawn_subagent_with_profile(
        &self,
        goal: &str,
        profile: &AgentProfile,
        budget_turns: u32,
        scope_paths: Vec<String>,
        token: &CancellationToken,
        sink: &Arc<dyn AgentEventSink>,
    ) -> Result<String> {
        let id_num = self.subagent_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let run_id = format!("sa-{id_num}");
        let mut task = SubagentTask::new(goal, budget_turns);
        task.agent = profile.name.clone();
        task.mode = profile.mode;
        task.scope_paths = crate::subagents::normalize_scope_paths(&scope_paths);

        let started_at = std::time::Instant::now();
        sink.on_event(AgentEvent::SubagentStarted {
            id: run_id.clone(),
            agent: profile.name.clone(),
            mode: profile.mode.as_str().to_string(),
            goal: task.goal.clone(),
            budget_turns: task.budget_turns,
        })
        .await;

        let chat = crate::tools::build_chat_handle(&format!("subagent-{run_id}"), None)?;
        let mut child_prompt = profile.system_prompt.clone();
        if !task.scope_paths.is_empty() && profile.mode == AgentMode::Edit {
            child_prompt.push_str(&format!(
                "\n\nSCOPE RESTRICTION: Only edit files inside these relative paths: {}.",
                task.scope_paths.join(", ")
            ));
        }
        chat.replace_system_head(&child_prompt).await;

        let child_provider = if let Some(model_override) = profile.model.as_deref() {
            self.extraction_provider(model_override).await
        } else {
            self.provider.read().await.clone()
        };

        let child = AgentLoop {
            chat,
            tools: self.tools.clone(),
            provider: RwLock::new(child_provider),
            config_manager: self.config_manager.clone(),
            usage: Arc::new(Mutex::new(crate::usage::UsageLedger::new())),
            cancel: std::sync::Mutex::new(token.clone()),
            subagent_depth: self.subagent_depth + 1,
            // Deliberately memory-free: a fresh child context neither reads
            // long-term state nor saves into it; findings return via summary.
            memory_store: None,
            provider_id: std::sync::Mutex::new(self.provider_id_label()),
            last_extraction: std::sync::Mutex::new((None, 0)),
            memory_enabled: std::sync::Mutex::new(true),
            pending_questions: Mutex::new(HashMap::new()),
            question_seq: AtomicU64::new(0),
            last_prompt_tokens: AtomicU64::new(0),
            questions_asked: std::sync::Mutex::new(0),
            // Children fail `ask_user` closed: no UI is listening for them
            // and a blocked child would hang the parent turn.
            interactive: false,
            acted: std::sync::Mutex::new(false),
            // Children inherit the parent session's workspace.
            session_workspace: RwLock::new(self.session_workspace.read().await.clone()),
            workspace_store: None,
            // …and its permission policy, so delegation is not a way around it.
            permission_guard: self.permission_guard.clone(),
            tool_filter: Some(ToolFilter::from_profile(profile)),
            scope_paths: task.scope_paths.clone(),
            subagent_seq: AtomicU64::new(0),
            workspace_write_lock: Arc::clone(&self.workspace_write_lock),
            run_lock: tokio::sync::Mutex::new(()),
        };
        if let Some(effort) = profile.reasoning_effort.as_deref() {
            if let Err(err) = child.set_reasoning_effort(Some(effort)).await {
                tracing::warn!(
                    agent = %profile.name,
                    effort,
                    error = %err,
                    "ignoring invalid reasoning_effort override for subagent"
                );
            }
        }

        let collecting = Arc::new(SummarySink::default());
        let tagged = Arc::new(SubagentEventSink::new(
            run_id.clone(),
            Arc::clone(&collecting),
            Arc::clone(sink),
        ));
        let tagged_dyn: Arc<dyn AgentEventSink> = tagged.clone();
        let child_budget = child.budget().await;

        let outcome_res = tokio::time::timeout(
            std::time::Duration::from_secs(SUBAGENT_TIMEOUT_SECS),
            Box::pin(child.run_segment(
                ConversationItem::user(task.goal.as_str()),
                tagged_dyn,
                1,
                Some(task.budget_turns),
                profile.max_tokens,
                &child_budget,
                token,
            )),
        )
        .await;

        // Always merge child usage into the parent ledger (even on error or timeout).
        let (child_cost, child_tokens) = {
            let child_ledger = child.usage.lock().await;
            let snap = child_ledger.snapshot();
            let mut parent_ledger = self.usage.lock().await;
            parent_ledger.merge(&child_ledger);
            (snap.cost_usd, snap.total_tokens)
        };
        let duration_ms = started_at.elapsed().as_millis() as u64;
        let turns_used = tagged.turns_used();

        match outcome_res {
            Ok(Ok(outcome)) => {
                let findings = outcome
                    .wrap_up_text
                    .or_else(|| collecting.last_text())
                    .unwrap_or_else(|| "(no findings returned)".to_string());
                let summary = render_subagent_summary(&task, &findings);
                sink.on_event(AgentEvent::SubagentCompleted {
                    id: run_id,
                    agent: profile.name.clone(),
                    summary: findings,
                    turns_used,
                    cost_usd: child_cost,
                    total_tokens: child_tokens,
                    duration_ms,
                })
                .await;
                Ok(summary)
            }
            Ok(Err(err)) => {
                let msg = err.to_string();
                sink.on_event(AgentEvent::SubagentFailed {
                    id: run_id,
                    agent: profile.name.clone(),
                    error: msg.clone(),
                    turns_used,
                    cost_usd: child_cost,
                    total_tokens: child_tokens,
                    duration_ms,
                })
                .await;
                Err(err)
            }
            Err(_) => {
                let msg = format!("timed out after {SUBAGENT_TIMEOUT_SECS}s");
                sink.on_event(AgentEvent::SubagentFailed {
                    id: run_id,
                    agent: profile.name.clone(),
                    error: msg.clone(),
                    turns_used,
                    cost_usd: child_cost,
                    total_tokens: child_tokens,
                    duration_ms,
                })
                .await;
                anyhow::bail!("{msg}")
            }
        }
    }

    /// Record one provider turn in the usage ledger (§5.6-B) and emit
    /// `UsageUpdated` / one-shot `SpendWarning` events.
    async fn record_usage(
        &self,
        segment: u32,
        turn: u32,
        response: &xai_grok_sampling_types::ConversationResponse,
        sink: &Arc<dyn AgentEventSink>,
        budget: &BudgetConfig,
    ) {
        if let Some(usage) = response.usage.as_ref().filter(|u| u.prompt_tokens > 0) {
            self.last_prompt_tokens
                .store(u64::from(usage.prompt_tokens), Ordering::Relaxed);
        }
        let mut ledger = self.usage.lock().await;
        ledger.record(response.usage.as_ref(), response.cost_usd_ticks);
        let snap = ledger.snapshot();
        let has_signal = response.usage.is_some() || response.cost_usd_ticks.is_some();
        let warn = ledger.check_spend_warning(budget.budget_tokens());
        let warn =
            warn.map(|percent_used| (percent_used, snap.total_tokens, budget.budget_tokens()));
        drop(ledger);
        if has_signal {
            sink.on_event(AgentEvent::UsageUpdated {
                segment,
                turn,
                prompt_tokens: snap.prompt_tokens,
                completion_tokens: snap.completion_tokens,
                total_tokens: snap.total_tokens,
                cached_prompt_tokens: snap.cached_prompt_tokens,
                cache_hit_percent: snap.cache_hit_percent(),
                cost_usd: snap.cost_usd,
            })
            .await;
        }
        if let Some((percent_used, total_tokens, budget_tokens)) = warn {
            sink.on_event(AgentEvent::SpendWarning {
                percent_used,
                total_tokens,
                budget_tokens,
            })
            .await;
        }
    }

    /// True when the accumulated cost exceeds the configured spend cap.
    async fn spend_capped(&self, budget: &BudgetConfig) -> bool {
        self.usage.lock().await.exceeds_cap(budget.spend_cap_usd)
    }

    /// Labels of pending/in-progress todos (for compaction checkpoints).
    async fn open_todo_labels(&self) -> Vec<String> {
        self.tools
            .get_resource_cloned::<State<TodoState>>()
            .await
            .map(|state| {
                state
                    .0
                    .todo_items()
                    .filter(|t| matches!(t.status, TodoStatus::Pending | TodoStatus::InProgress))
                    .map(|t| format!("{} {}", t.status.tag(), t.content))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Re-inject the open-todo list as a system reminder at segment starts so
    /// the continued segment resumes with pending work in context even after
    /// a compaction checkpoint folded the raw history. No-op when no todos
    /// are open (keeps short chats clean).
    async fn reinject_todos(&self) {
        let open = self.open_todo_labels().await;
        if open.is_empty() {
            return;
        }
        let mut reminder = String::from("Outstanding todos carried into this segment:\n");
        for todo in &open {
            reminder.push_str("- ");
            reminder.push_str(todo);
            reminder.push('\n');
        }
        reminder.push_str("Continue with the next pending item. Do not redo completed work.");
        self.chat
            .push_user_message(ConversationItem::system_reminder(reminder));
    }

    /// Phase 3 checkpoint: when estimated context occupancy crosses the
    /// configured percentage of the context window, fold history above the
    /// newest tail into one summary item (system head + tail kept verbatim).
    /// Best-effort: disabled policy, a dead actor, or short history simply
    /// skips. Reads `context` from the config store (defaults when no config
    /// manager is attached) and the window from the live session (§5.6-E).
    async fn maybe_compact(&self, last_wrap_up: Option<String>) {
        let base = match &self.config_manager {
            Some(manager) => CompactPolicy::from(&manager.read().await.context),
            None => CompactPolicy::default(),
        };
        let policy = base.with_window(self.effective_context_window().await);
        // Occupancy: prefer the provider-reported prompt-token count (it
        // includes the system prompt + tool schemas), fall back to the
        // byte-based estimate while no turn has reported usage yet.
        let estimated = self.chat.get_estimated_total_tokens().await;
        let observed = self.last_prompt_tokens.load(Ordering::Relaxed);
        if policy.decide(estimated.max(observed)) != crate::compaction::CompactDecision::Checkpoint
        {
            return;
        }
        let history = self.chat.get_conversation().await;
        // Cache-friendly pass first: archive old big tool results in place
        // (stable stubs, message list preserved) instead of rewriting the
        // whole prefix into a summary, which invalidated the provider cache.
        if let Some((next, archives)) = crate::compaction::stub_older_tool_results(
            &history,
            crate::compaction::ARCHIVE_KEEP_NEWEST,
            crate::compaction::ARCHIVE_MIN_BYTES,
        ) {
            self.persist_archived_tool_results(&archives).await;
            self.chat.replace_conversation_for_compaction(next);
            return;
        }
        // No large tool results to archive: fold the prefix (fallback).
        let open = self.open_todo_labels().await;
        let wrap_up = last_wrap_up.as_deref();
        let summary = crate::compaction::build_checkpoint_summary(&open, wrap_up);
        if let Some(next) = crate::compaction::build_checkpoint_history_with(
            &history,
            summary,
            policy.tail_keep_items,
        ) {
            self.chat.replace_conversation_for_compaction(next);
        }
    }

    /// Write archived tool results to `<workspace>/.maverick/context-archive`.
    /// Best-effort: a failed write leaves a stub pointing at a missing file
    /// but never breaks the run. An existing file is never overwritten, so a
    /// previously-emitted stub always resolves to the same bytes.
    async fn persist_archived_tool_results(&self, archives: &[crate::compaction::ArchivedResult]) {
        let dir = self
            .workspace_dir()
            .await
            .join(crate::compaction::ARCHIVE_DIR);
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        for archive in archives {
            let path = dir.join(format!("{}.txt", archive.id));
            if !path.exists() {
                let _ = std::fs::write(&path, archive.text.as_bytes());
            }
        }
    }

    /// Segmented runner: run one segment, and while the run ended in a
    /// budget wrap-up, auto-continue with a fresh budget.
    ///
    /// When `[budget].spend_cap_usd` is set, segments are unbounded — the run
    /// stops only on natural finish, the identical-wrap-up guard, the spend
    /// cap, or cancel. When no cap is set, `max_segments` (config `[budget]`,
    /// default 3) remains the safety limit so an uncapped run can never burn
    /// unbounded money by default. `auto_continue: false` forces one segment.
    ///
    /// Todos are advisory only (re-injected at segment starts and embedded in
    /// compaction summaries) — a model that never calls `todo_write` no
    /// longer ends the run after segment 1. The identical-wrap-up guard stays.
    ///
    /// Stop conditions: the model finished a segment on its own (no budget
    /// hit), identical consecutive wrap-ups (broken-loop guard), the spend
    /// cap (graceful `SpendCapReached` stop at a segment boundary, hard bail
    /// only as a mid-segment backstop), `max_segments` when no cap is set, or
    /// the user cancels (see [`Self::cancel_current_run`]).
    /// Between segments a Phase 3 compaction checkpoint folds history
    /// above the configured threshold into one summary item (system head +
    /// the newest tail kept verbatim), and the open-todo list is re-injected
    /// so the next segment resumes without re-reading raw dumps.
    /// Active Swarm mode: **Plan → Parallel Fan-Out → Synthesize**.
    ///
    /// Unlike passive prompt-based delegation (which smaller/free models often
    /// skip), Swarm mode drives orchestration in Rust:
    /// 1. Planner turn offers **only** `plan_tasks` (no file/shell/web tools),
    ///    forcing decomposition into 1–8 independent subtasks.
    /// 2. All planned subtasks execute immediately through the conflict-safe
    ///    parallel [`Self::run_subagent_tasks`] scheduler.
    /// 3. The parent loop synthesizes the compact summaries (and can verify or
    ///    polish files) into the final answer.
    ///
    /// If the planner emits no valid `plan_tasks` call, falls back gracefully
    /// to a normal single-agent turn so Swarm mode never crashes.
    pub async fn send_user_message_swarm_parts(
        &self,
        parts: Vec<xai_grok_sampling_types::ContentPart>,
        sink: Arc<dyn AgentEventSink>,
    ) -> Result<()> {
        let _run_guard = match tokio::time::timeout(
            std::time::Duration::from_secs(RUN_LOCK_WAIT_SECS),
            self.run_lock.lock(),
        )
        .await
        {
            Ok(guard) => guard,
            Err(_) => {
                return Err(anyhow::anyhow!(
                    "A run is already in progress for this session - stop it first"
                ));
            }
        };
        let budget = self.budget().await;
        let token = self.reset_cancel_token();
        self.usage.lock().await.reset();
        if let Ok(mut asked) = self.questions_asked.lock() {
            *asked = 0;
        }
        if let Ok(mut acted) = self.acted.lock() {
            *acted = false;
        }

        let user_text: String = parts
            .iter()
            .filter_map(|p| match p {
                xai_grok_sampling_types::ContentPart::Text { text } => Some(text.as_ref()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");

        let profiles = self.available_profiles().await;
        let max_concurrent = self
            .orchestration_config()
            .await
            .max_concurrent_subagents;
        let plan_spec = plan_tasks_tool_spec_with_profiles_and_limit(&profiles, max_concurrent);

        // Step 1: Plan (fresh chat, ONLY `plan_tasks` tool offered).
        sink.on_event(AgentEvent::TurnStarted { turn: 1 }).await;
        sink.on_event(AgentEvent::ThinkingStarted { turn: 1 }).await;
        sink.on_event(AgentEvent::ThinkingStep {
            turn: 1,
            text: "Swarm planner decomposing task into parallel subtasks…".to_string(),
        })
        .await;

        let planner_chat = crate::tools::build_chat_handle("swarm-planner", None)?;
        planner_chat
            .replace_system_head(
                "You are the Maverick Swarm Orchestrator planner. Call `plan_tasks` to split \
                 the user's request into independent parallel subtasks (typically 2-5 when the \
                 request has multiple parts, or 1 for a simple request). Use `researcher` or \
                 `reviewer` for read-only research/analysis, and `coder` with explicit \
                 non-overlapping `scope_paths` for file edits. Whenever 2+ `coder` tasks create \
                 or edit related files (e.g. HTML/CSS/JS modules), fill in `contract` with the \
                 exact shared filenames, DOM IDs, and exported function names/signatures so every \
                 worker wires together cleanly on the first try. Do not solve the task yourself — \
                 call `plan_tasks` immediately.",
            )
            .await;
        planner_chat.push_user_message(ConversationItem::user(user_text.as_str()));

        let planned_tasks: Option<Vec<SubagentArgs>> = match planner_chat
            .build_request(
                vec![plan_spec],
                None,
                false,
                None,
                "swarm-plan".to_string(),
                "swarm-plan-1".to_string(),
            )
            .await
        {
            Some(req) => {
                let provider = self.provider.read().await.clone();
                match tokio::select! {
                    biased;
                    r = provider.complete(req) => r,
                    () = token.cancelled() => {
                        sink.on_event(AgentEvent::Cancelled { segment: 1 }).await;
                        anyhow::bail!("run cancelled by user");
                    }
                } {
                    Ok(resp) => {
                        self.record_usage(1, 1, &resp, &sink, &budget).await;
                        let call = resp
                            .tool_calls()
                            .iter()
                            .find(|c| c.name == PLAN_TASKS_TOOL_NAME);
                        match call {
                            Some(c) => {
                                let raw_args = c.arguments.to_string();
                                let parsed = serde_json::from_str::<serde_json::Value>(&raw_args)
                                    .or_else(|err| {
                                        repair_tool_arguments(&raw_args).ok_or(err)
                                    });
                                match parsed.ok().and_then(|v| parse_plan_tasks_args(&v).ok()) {
                                    Some((mut tasks, contract)) if !tasks.is_empty() => {
                                        // Inject the shared interface contract into every task
                                        // so parallel coders agree on filenames, DOM IDs, and exports.
                                        if let Some(c) = contract.as_deref() {
                                            for t in &mut tasks {
                                                t.goal.push_str(&format!(
                                                    "\n\nSHARED INTERFACE CONTRACT (follow verbatim):\n{c}"
                                                ));
                                            }
                                        }
                                        sink.on_event(AgentEvent::ToolCallStarted {
                                            name: PLAN_TASKS_TOOL_NAME.to_string(),
                                            args: raw_args,
                                        })
                                        .await;
                                        let plan_summary = tasks
                                            .iter()
                                            .enumerate()
                                            .map(|(i, t)| {
                                                let first_line = t
                                                    .goal
                                                    .lines()
                                                    .next()
                                                    .unwrap_or(&t.goal);
                                                format!(
                                                    "{}. [{}] {first_line}",
                                                    i + 1,
                                                    t.agent.as_deref().unwrap_or("general")
                                                )
                                            })
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        sink.on_event(AgentEvent::ToolCallCompleted {
                                            name: PLAN_TASKS_TOOL_NAME.to_string(),
                                            output: plan_summary,
                                        })
                                        .await;
                                        Some(tasks)
                                    }
                                    _ => None,
                                }
                            }
                            None => None,
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "swarm planner failed; falling back to single agent");
                        None
                    }
                }
            }
            None => None,
        };

        // Fallback: if planner produced no valid tasks, run normally.
        let Some(tasks) = planned_tasks else {
            sink.on_event(AgentEvent::ThinkingStep {
                turn: 1,
                text: "Planner produced no task list — running normally.".to_string(),
            })
            .await;
            let _ = self
                .run_segment(
                    ConversationItem::user_with_parts(parts),
                    sink,
                    1,
                    None,
                    None,
                    &budget,
                    &token,
                )
                .await?;
            return Ok(());
        };

        // Step 2: Parallel fan-out via our conflict-safe scheduler.
        let entries = self.run_subagent_tasks(tasks, &token, &sink).await;
        let batch_summary = render_subagent_batch_summary(&entries);

        // Step 3: Record original prompt + compact results, then synthesize/verify.
        self.chat
            .push_user_message(ConversationItem::user_with_parts(parts));
        let synth_prompt = format!(
            "Swarm subagents have finished executing in parallel. Here are their compact summaries:\n\n\
             {batch_summary}\n\n\
             Review the results, quickly fix/verify anything missing or broken, and give the user \
             a clear, concise final answer."
        );
        let _ = self
            .run_segment(
                ConversationItem::user(synth_prompt),
                sink,
                1,
                None,
                None,
                &budget,
                &token,
            )
            .await?;
        Ok(())
    }

    pub async fn send_user_message_auto(
        &self,
        text: &str,
        sink: Arc<dyn AgentEventSink>,
    ) -> Result<()> {
        self.send_user_message_auto_parts(
            vec![xai_grok_sampling_types::ContentPart::Text {
                text: Arc::<str>::from(text),
            }],
            sink,
        )
        .await
    }

    /// Multimodal entry point: `parts` is the first user message (text plus
    /// any inline image parts). Later segments continue with the plain-text
    /// continue prompt, so attachments never repeat in the transcript.
    pub async fn send_user_message_auto_parts(
        &self,
        parts: Vec<xai_grok_sampling_types::ContentPart>,
        sink: Arc<dyn AgentEventSink>,
    ) -> Result<()> {
        let first_item = ConversationItem::user_with_parts(parts);
        // Bounded wait, never an unbounded one. A previous run that is still
        // unwinding (the common case right after Stop, where the UI already
        // showed `isLoading = false`) must not hang this call forever: an
        // unresolved `send_message` leaves the composer permanently "busy"
        // and silently drops every later message. Fail fast with a message the
        // frontend already recognises so the user gets told instead of stuck.
        // Held (never read) for its RAII scope: the lock must stay taken for
        // the whole run so a second send serialises behind this one.
        let _run_guard = match tokio::time::timeout(
            std::time::Duration::from_secs(RUN_LOCK_WAIT_SECS),
            self.run_lock.lock(),
        )
        .await
        {
            Ok(guard) => guard,
            Err(_) => {
                return Err(anyhow::anyhow!(
                    "A run is already in progress for this session - stop it first"
                ))
            }
        };
        let budget = self.budget().await;
        let token = self.reset_cancel_token();
        // Per-message ledger: a tripped cap must not poison later messages on
        // this session.
        self.usage.lock().await.reset();
        // Fresh question budget every run (dynamic cap, see `dispatch_ask_user`).
        if let Ok(mut asked) = self.questions_asked.lock() {
            *asked = 0;
        }
        // Fresh briefing gate every run: task 2 must not inherit task 1's acted flag.
        if let Ok(mut acted) = self.acted.lock() {
            *acted = false;
        }
        // Long-running goal mode: when auto-continue is enabled a goal keeps
        // going through as many budget segments as it needs until the model
        // reports natural completion (or repeats itself / is cancelled / trips
        // the spend cap). `max_segments` is advisory metadata for the boundary
        // event and no longer hard-stops the run. `auto_continue: false` still
        // forces a single segment.
        let max_segments = if budget.auto_continue {
            budget.effective_max_segments().max(ABSOLUTE_MAX_SEGMENTS)
        } else {
            1
        };
        let mut last_wrap_up: Option<String> = None;
        // Guard state kept separately from `last_wrap_up`: an empty wrap-up is
        // stored as `None`, so comparing `Option`s directly can never see "two
        // empty ones in a row" even though the comment below promises it.
        let mut prev_wrap_up: Option<String> = None;
        let mut segment: u32 = 1;
        loop {
            if segment > 1 {
                sink.on_event(AgentEvent::SegmentBoundary {
                    segment,
                    max_segments,
                })
                .await;
                self.maybe_compact(last_wrap_up.clone()).await;
                self.reinject_todos().await;
            }
            // Graceful cap stop at a segment boundary: emit the event and end
            // the run with `Ok`, never a mid-run `bail!`.
            if self.spend_capped(&budget).await {
                let spent = self.usage.lock().await.cost_usd();
                let cap = budget.spend_cap_usd.unwrap_or(0.0);
                sink.on_event(AgentEvent::SpendCapReached {
                    spent_usd: spent,
                    cap_usd: cap,
                })
                .await;
                break;
            }
            let prompt = if segment == 1 {
                first_item.clone()
            } else {
                ConversationItem::user(CONTINUE_PROMPT)
            };
            let outcome = self
                .run_segment(prompt, sink.clone(), segment, None, None, &budget, &token)
                .await?;

            // Natural completion: its the goal finished, so stop. Anything
            // else (or `auto_continue: false`) ends the run too.
            if !outcome.hit_budget || !budget.auto_continue {
                break;
            }
            // Broken-loop guard: two identical wrap-up outcomes in a row
            // (including two empty ones) mean the model is spinning; stop
            // instead of paying for another segment. Normalise the empty case
            // to `""` so `None` == `None` actually compares as equal.
            let current_wrap_up = outcome.wrap_up_text.clone().unwrap_or_default();
            if let Some(prev) = &prev_wrap_up {
                if *prev == current_wrap_up {
                    break;
                }
            }
            prev_wrap_up = Some(current_wrap_up);
            last_wrap_up = outcome.wrap_up_text;
            // Long-running goal mode: a run only ends when the model finishes
            // naturally (no wrap-up hit), repeats the same wrap-up (spin guard),
            // is cancelled, or trips the spend cap. `max_segments` is now a
            // soft reporting value, not a hard stop — a goal that needs 12
            // segments keeps going instead of cutting off after 3. The absolute
            // backstop still prevents an infinite loop if a provider never
            // reports cost and keeps hitting the budget.
            if segment >= ABSOLUTE_MAX_SEGMENTS {
                break;
            }
            segment = segment.saturating_add(1);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{ProviderCapabilities, ProviderKind};
    use xai_grok_sampling_types::{
        AssistantItem, ConversationRequest, ConversationResponse, StopReason, ToolCall,
    };

    const UNKNOWN_TOOL: &str = "definitely_not_a_registered_tool";

    use xai_grok_tools::implementations::grok_build::todo::{
        TodoItem, TodoPriority, TodoState, TodoStatus,
    };
    use xai_grok_tools::types::resources::State as TodoStateResource;

    // ── Test infrastructure ─────────────────────────────────────────────

    #[derive(Default)]
    struct CollectingSink {
        events: std::sync::Mutex<Vec<AgentEvent>>,
    }

    #[async_trait::async_trait]
    impl AgentEventSink for CollectingSink {
        async fn on_event(&self, event: AgentEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    impl CollectingSink {
        fn events(&self) -> Vec<AgentEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    #[derive(Clone)]
    struct ScriptedTurn {
        text: &'static str,
        /// (tool name, raw JSON arguments) pairs emitted as client tool calls.
        tool_calls: Vec<(&'static str, &'static str)>,
    }

    fn response_for_full(
        text: &str,
        tool_calls: Vec<ToolCall>,
        usage: Option<xai_grok_sampling_types::TokenUsage>,
        cost_usd_ticks: Option<i64>,
    ) -> ConversationResponse {
        ConversationResponse {
            items: vec![ConversationItem::Assistant(AssistantItem {
                content: text.into(),
                tool_calls,
                model_id: Some("scripted".into()),
                model_fingerprint: None,
                reasoning_effort: None,
            })],
            stop_reason: Some(StopReason::Stop),
            usage,
            cost_usd_ticks,
            message_chunks_emitted: 0,
            doom_loop_signals: Vec::new(),
            stop_message: None,
            message_id: None,
            raw_stop_reason: None,
            stop_sequence: None,
        }
    }

    fn scripted_usage(prompt: u32, completion: u32) -> xai_grok_sampling_types::TokenUsage {
        xai_grok_sampling_types::TokenUsage {
            prompt_tokens: prompt,
            completion_tokens: completion,
            total_tokens: prompt + completion,
            reasoning_tokens: 0,
            cached_prompt_tokens: 0,
            cache_creation_prompt_tokens: 0,
        }
    }

    /// Provider that replays scripted turns (repeating its last turn once the
    /// script is exhausted). Whenever the request offers no tools — the
    /// wrap-up turn — it answers with plain text only, honoring the
    /// "no tools offered ⇒ forced text answer" contract.
    ///
    /// `distinct_wrap_ups` controls whether successive wrap-up answers carry a
    /// counter (so the runner's broken-loop guard does not fire) or the same
    /// canned text (so the guard does fire).
    struct ScriptedProvider {
        turns: std::sync::Mutex<Vec<ScriptedTurn>>,
        wrap_up_counter: std::sync::Mutex<u32>,
        distinct_wrap_ups: bool,
        /// Answer wrap-up turns with an empty string, which the runner records
        /// as `wrap_up_text == None`.
        empty_wrap_up: bool,
        usage: Option<xai_grok_sampling_types::TokenUsage>,
        cost_usd_ticks: Option<i64>,
    }

    impl ScriptedProvider {
        fn new(turns: Vec<ScriptedTurn>) -> Self {
            Self::new_distinct(turns, false)
        }

        fn new_distinct(turns: Vec<ScriptedTurn>, distinct_wrap_ups: bool) -> Self {
            Self::with_telemetry(turns, distinct_wrap_ups, None, None)
        }

        fn with_telemetry(
            turns: Vec<ScriptedTurn>,
            distinct_wrap_ups: bool,
            usage: Option<xai_grok_sampling_types::TokenUsage>,
            cost_usd_ticks: Option<i64>,
        ) -> Self {
            Self {
                turns: std::sync::Mutex::new(turns),
                wrap_up_counter: std::sync::Mutex::new(0),
                distinct_wrap_ups,
                empty_wrap_up: false,
                usage,
                cost_usd_ticks,
            }
        }

        fn with_empty_wrap_up(mut self) -> Self {
            self.empty_wrap_up = true;
            self
        }
    }

    #[async_trait::async_trait]
    impl Provider for ScriptedProvider {
        fn id(&self) -> &str {
            "scripted"
        }
        fn name(&self) -> &str {
            "Scripted"
        }
        fn kind(&self) -> ProviderKind {
            ProviderKind::OpenAi
        }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::default()
        }

        async fn complete(&self, request: ConversationRequest) -> Result<ConversationResponse> {
            let next = {
                let mut turns = self.turns.lock().unwrap();
                if turns.len() > 1 {
                    turns.remove(0)
                } else {
                    turns[0].clone()
                }
            };
            let (usage, cost) = (self.usage.clone(), self.cost_usd_ticks);
            if request.tools.is_empty() {
                if self.empty_wrap_up {
                    return Ok(response_for_full("", vec![], usage, cost));
                }
                let text = if self.distinct_wrap_ups {
                    let mut n = self.wrap_up_counter.lock().unwrap();
                    *n += 1;
                    format!("WRAP-UP: budget exhausted; segment summary #{n}.")
                } else {
                    "WRAP-UP: budget exhausted; here is the summary.".to_string()
                };
                return Ok(response_for_full(&text, vec![], usage, cost));
            }
            let calls = next
                .tool_calls
                .iter()
                .enumerate()
                .map(|(i, (name, args))| ToolCall {
                    id: format!("call-{i}").into(),
                    name: (*name).to_string(),
                    arguments: (*args).into(),
                })
                .collect();
            Ok(response_for_full(next.text, calls, usage, cost))
        }
    }

    async fn run(
        script: Vec<ScriptedTurn>,
    ) -> (Result<RunOutcome>, Arc<CollectingSink>, ChatStateHandle) {
        let chat = crate::tools::build_chat_handle("phase1-test", None).expect("chat handle");
        let tools = test_bridge("p1").await;
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(script));
        let sink = Arc::new(CollectingSink::default());
        let agent = AgentLoop::new(chat.clone(), tools, provider);
        let result = agent
            .send_user_message("run the scripted scenario", sink.clone())
            .await;
        (result, sink, chat)
    }

    /// A wedged previous run that never released the run lock must fail this
    /// send fast instead of blocking it indefinitely. An unresolved
    /// `send_message` strands the composer's busy state, and `PromptBar` then
    /// drops every later message with no feedback — the recurring "I type and
    /// nothing answers" failure.
    #[tokio::test]
    async fn send_fails_fast_instead_of_blocking_on_a_held_run_lock() {
        let (agent, sink) = build_agent(
            vec![ScriptedTurn {
                text: "never reached",
                tool_calls: vec![],
            }],
            false,
        )
        .await;

        // Stand in for a run that is still holding the lock (the common state
        // immediately after Stop, whose spinner the UI clears optimistically).
        let held = agent.run_lock.lock().await;

        let started = std::time::Instant::now();
        let result = agent.send_user_message_auto("second send", sink).await;
        let elapsed = started.elapsed();

        let err = result.expect_err("a held run lock must fail the send");
        assert!(
            err.to_string().contains("already in progress"),
            "unexpected error: {err}"
        );
        // It must actually wait out the grace period (so a run that is merely
        // unwinding still gets to finish) and then give up promptly.
        assert!(
            elapsed >= std::time::Duration::from_secs(RUN_LOCK_WAIT_SECS - 1),
            "returned in {elapsed:?} — the grace wait should elapse"
        );
        assert!(
            elapsed < std::time::Duration::from_secs(RUN_LOCK_WAIT_SECS + 15),
            "blocked for {elapsed:?} — this must not hang the composer"
        );

        drop(held);
    }

    /// Build an agent over the scripted provider and return it with the sink,
    /// so tests can seed tool-bridge resources before driving a run.
    async fn build_agent(
        script: Vec<ScriptedTurn>,
        distinct_wrap_ups: bool,
    ) -> (Arc<AgentLoop>, Arc<CollectingSink>) {
        build_agent_with_telemetry(script, distinct_wrap_ups, None, None).await
    }

    /// [`build_agent`] plus per-turn usage/cost signals for telemetry tests.
    async fn build_agent_with_telemetry(
        script: Vec<ScriptedTurn>,
        distinct_wrap_ups: bool,
        usage: Option<xai_grok_sampling_types::TokenUsage>,
        cost_usd_ticks: Option<i64>,
    ) -> (Arc<AgentLoop>, Arc<CollectingSink>) {
        let chat = crate::tools::build_chat_handle("phase2-test", None).expect("chat handle");
        let tools = test_bridge("p2").await;
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::with_telemetry(
            script,
            distinct_wrap_ups,
            usage,
            cost_usd_ticks,
        ));
        let sink = Arc::new(CollectingSink::default());
        let agent = Arc::new(AgentLoop::new(chat, tools, provider));
        (agent, sink)
    }

    /// A tool bridge with a per-call unique state dir, so todo resources never
    /// leak between tests (they would otherwise share
    /// `temp/maverick-app/resources_state.json`, which the real app also uses).
    async fn test_bridge(tag: &str) -> ToolBridge {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("maverick-test-{tag}-{n}"));
        crate::tools::build_tool_bridge_with_app_data(Some(dir))
            .await
            .expect("tool bridge")
    }

    /// Attach a per-test config dir + a context policy to an agent, returning
    /// the manager so tests can mutate policy mid-test.
    async fn attach_config(
        agent: Arc<AgentLoop>,
        context: crate::config::ContextConfig,
    ) -> (Arc<AgentLoop>, Arc<crate::config::ConfigManager>) {
        let (agent, manager) = rebuild_with_fresh_manager(agent).await;
        manager
            .set_context_config(context)
            .await
            .expect("set context");
        (agent, manager)
    }

    /// Attach a per-test config dir + a turn/segment budget to an agent.
    async fn attach_budget(
        agent: Arc<AgentLoop>,
        budget: crate::config::BudgetConfig,
    ) -> (Arc<AgentLoop>, Arc<crate::config::ConfigManager>) {
        let (agent, manager) = rebuild_with_fresh_manager(agent).await;
        manager.set_budget_config(budget).await.expect("set budget");
        (agent, manager)
    }

    /// Rebuild the agent over the same chat/tools/provider with a fresh
    /// per-test config manager (unique temp dir, so tests never share state).
    async fn rebuild_with_fresh_manager(
        agent: Arc<AgentLoop>,
    ) -> (Arc<AgentLoop>, Arc<crate::config::ConfigManager>) {
        static NEXT_CFG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = NEXT_CFG.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("maverick-test-cfg-{n}"));
        let _ = std::fs::create_dir_all(&dir);
        let manager = Arc::new(crate::config::ConfigManager::new(dir).expect("config manager"));
        // Rebuild the agent over the same chat/tools/provider with config.
        let provider = agent.provider.read().await.clone();
        let agent = Arc::new(AgentLoop {
            chat: agent.chat.clone(),
            tools: agent.tools.clone(),
            provider: RwLock::new(provider),
            config_manager: Some(manager.clone()),
            usage: Arc::new(Mutex::new(crate::usage::UsageLedger::new())),
            cancel: std::sync::Mutex::new(CancellationToken::new()),
            subagent_depth: 0,
            memory_store: None,
            provider_id: std::sync::Mutex::new(String::new()),
            last_extraction: std::sync::Mutex::new((None, 0)),
            memory_enabled: std::sync::Mutex::new(true),
            pending_questions: Mutex::new(HashMap::new()),
            question_seq: AtomicU64::new(0),
            last_prompt_tokens: AtomicU64::new(0),
            questions_asked: std::sync::Mutex::new(0),
            interactive: true,
            acted: std::sync::Mutex::new(false),
            session_workspace: RwLock::new(None),
            workspace_store: None,
            permission_guard: None,
            tool_filter: None,
            scope_paths: Vec::new(),
            subagent_seq: AtomicU64::new(0),
            workspace_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            run_lock: tokio::sync::Mutex::new(()),
        });
        (agent, manager)
    }

    /// Seed the bridge's todo resource with `todos` (merging over the
    /// current state, creating it if absent).
    async fn seed_todos(agent: &AgentLoop, todos: Vec<(&str, TodoStatus)>) {
        let mut state = agent
            .tools
            .get_resource_cloned::<TodoStateResource<TodoState>>()
            .await
            .unwrap_or_else(|| TodoStateResource(TodoState::default()));
        for (id, status) in todos {
            state.0.push(
                id.to_string(),
                TodoItem {
                    content: format!("todo {id}"),
                    priority: TodoPriority::Medium,
                    status,
                    meta: None,
                },
            );
        }
        agent.tools.update_resource(state).await;
    }

    fn turns_of(events: &[AgentEvent]) -> Vec<u32> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::TurnStarted { turn } => Some(*turn),
                _ => None,
            })
            .collect()
    }

    async fn history_json(chat: &ChatStateHandle) -> String {
        chat.get_conversation()
            .await
            .iter()
            .map(|i| serde_json::to_string(i).unwrap_or_default())
            .collect::<Vec<_>>()
            .join("\n")
    }

    // ── Fake-provider loop tests ────────────────────────────────────────────

    /// A provider that always emits one tool call must end in a wrap-up text
    /// answer at `MAX_TURNS + 1` — not a bail — and no turn may run past the
    /// wrap-up on the happy path.
    #[tokio::test]
    async fn scripted_tool_caller_ends_in_wrap_up_not_bail() {
        let script = vec![ScriptedTurn {
            text: "calling tool",
            tool_calls: vec![(UNKNOWN_TOOL, "{}")],
        }];
        let (result, sink, _chat) = run(script).await;
        result.expect("loop must end gracefully in a wrap-up, not bail");

        let events = sink.events();
        let turns = turns_of(&events);
        assert_eq!(
            turns.last(),
            Some(&(MAX_TURNS + 1)),
            "wrap-up must fire exactly at MAX_TURNS+1"
        );
        assert!(
            turns.iter().all(|t| *t <= MAX_TURNS + 1),
            "no turns beyond the wrap-up on the happy path"
        );

        // Exactly one warning, at warning_at, with the right remaining count.
        let warnings = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::BudgetWarning { .. }))
            .count();
        assert_eq!(warnings, 1, "exactly one budget warning");
        let expected_remaining = MAX_TURNS - BudgetConfig::default().warning_at();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::BudgetWarning { remaining }
                    if *remaining == expected_remaining)),
            "warning carries remaining = max_turns - warning_at"
        );

        // Final visible answer is the forced wrap-up text, and every failed
        // bridge call was marked as an error in history.
        let last_text = events
            .iter()
            .rev()
            .find_map(|e| match e {
                AgentEvent::AssistantText { text } => Some(text.clone()),
                _ => None,
            })
            .expect("wrap-up text present");
        assert!(last_text.contains("WRAP-UP:"), "got: {last_text}");

        let history = history_json(&_chat).await;
        assert!(
            history.contains(TOOL_ERROR_PREFIX),
            "errors marked in history"
        );
        assert!(
            history.contains("WRAP-UP:"),
            "wrap-up prompt present in history"
        );
    }

    /// Regression: a normal 2-turn conversation must show zero warnings, zero
    /// wrap-up/warning injection, and successful tool results without the
    /// error prefix.
    #[tokio::test]
    async fn short_conversation_has_no_warning_or_wrap_up() {
        let script = vec![
            ScriptedTurn {
                text: "writing file",
                tool_calls: vec![(
                    "write_to_file",
                    r#"{"path":"maverick_phase1_test.txt","content":"hello phase 1"}"#,
                )],
            },
            ScriptedTurn {
                text: "done, all finished.",
                tool_calls: vec![],
            },
        ];
        let (result, sink, chat) = run(script).await;
        result.expect("short conversation must succeed");

        let events = sink.events();
        assert_eq!(turns_of(&events).len(), 2, "exactly two turns");
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, AgentEvent::BudgetWarning { .. })),
            "no budget warnings on short chats"
        );

        let written = crate::tools::resolve_workspace_dir().join("maverick_phase1_test.txt");
        assert!(written.exists(), "write_to_file executed");
        let _ = std::fs::remove_file(&written);

        let history = history_json(&chat).await;
        assert!(
            history.contains("Successfully wrote"),
            "successful tool result recorded in history"
        );
        assert!(
            !history.contains(TOOL_ERROR_PREFIX),
            "no error prefix on successes"
        );
        assert!(!history.contains("WRAP-UP:"), "no wrap-up injection");
        assert!(
            !history.contains("roughly 3 tool-call turns"),
            "no budget-warning injection"
        );
    }

    /// Invalid JSON arguments must surface as a `[TOOL_ERROR]` tool result
    /// (round-tripping through history) instead of silently executing with
    /// `Null` args or killing the loop.
    #[tokio::test]
    async fn invalid_json_arguments_become_tool_error() {
        let script = vec![
            ScriptedTurn {
                text: "bad args",
                tool_calls: vec![(UNKNOWN_TOOL, "{not json")],
            },
            ScriptedTurn {
                text: "recovered",
                tool_calls: vec![],
            },
        ];
        let (result, sink, chat) = run(script).await;
        result.expect("invalid args must not kill the loop");

        let events = sink.events();
        assert!(
            events.iter().any(|e| matches!(e, AgentEvent::ToolCallCompleted { output, .. }
                if output.starts_with(TOOL_ERROR_PREFIX) && output.contains("invalid tool arguments"))),
            "invalid-arguments error surfaced as a tool result"
        );

        let history = history_json(&chat).await;
        assert!(
            history.contains("invalid tool arguments"),
            "error round-trips through history"
        );
        assert!(
            history.contains(TOOL_ERROR_PREFIX),
            "[TOOL_ERROR] prefix survives the round-trip"
        );
    }

    // ── Unit tests: output shaping helpers ──────────────────────────────────

    #[test]
    fn tool_arguments_repair_handles_fences_and_trailing_commas() {
        let fenced = "```json\n{\"path\":\"a.txt\",}\n```";
        let value = repair_tool_arguments(fenced).expect("fenced args repair");
        assert_eq!(value["path"], "a.txt");
        // Surrounding prose is sliced away too.
        let prose = "sure, here it is: {\"a\": 1} hope that helps";
        assert_eq!(repair_tool_arguments(prose).expect("prose")["a"], 1);
        // Genuinely malformed stays unrepaired: the caller must still error.
        assert!(repair_tool_arguments("{not json").is_none());
    }

    #[test]
    fn truncation_preserves_head_and_tail_at_boundary() {
        // Short inputs — including the exact limit — pass through untouched.
        assert_eq!(
            truncate_output_with("short", MAX_TOOL_OUTPUT_BYTES),
            "short"
        );
        assert_eq!(
            truncate_output_with(&"x".repeat(MAX_TOOL_OUTPUT_BYTES), MAX_TOOL_OUTPUT_BYTES),
            "x".repeat(MAX_TOOL_OUTPUT_BYTES)
        );

        // Head cut lands inside a multi-byte 🦀 (must not panic) and the tail
        // is preserved verbatim.
        let text = format!("a{}{}", "🦀".repeat(2000), "b".repeat(9000));
        let out = truncate_output_with(&text, MAX_TOOL_OUTPUT_BYTES);
        assert!(out.contains("[truncated 5004 bytes]"), "got: {out}");
        assert!(out.starts_with("a🦀"), "head intact: {out}");
        assert!(out.ends_with("bbb"), "tail preserved");

        // Tail cut lands inside a multi-byte 🦀 (must not panic).
        let text = format!("a{}{}", "🦀".repeat(3000), "b".repeat(2001));
        let out = truncate_output_with(&text, MAX_TOOL_OUTPUT_BYTES);
        assert!(out.contains("[truncated 2008 bytes]"), "got: {out}");
        assert!(out.starts_with("a🦀"), "head intact: {out}");
        assert!(out.ends_with('b'), "tail preserved");
    }

    /// A per-tool budget below the loop default still truncates, and a budget
    /// at/above the default is a no-op (budgets only ever shrink).
    #[test]
    fn per_tool_budget_truncates_below_default_only() {
        let text = "z".repeat(2000);
        // Budget larger than the input: untouched.
        assert_eq!(truncate_output_with(&text, 4000), text);
        // Budget smaller than the input: head+tail with a marker.
        let out = truncate_output_with(&text, 400);
        assert!(out.contains("truncated"), "got: {out}");
        assert!(out.len() < text.len());
    }

    #[test]
    fn error_prefix_is_idempotent() {
        let once = format_tool_result("boom".to_string(), true);
        assert_eq!(once, format!("{TOOL_ERROR_PREFIX}boom"));
        assert_eq!(format_tool_result(once.clone(), true), once);
        assert_eq!(format_tool_result("ok".to_string(), false), "ok");
    }

    // ── Phase 2: segments & auto-continue ───────────────────────────────────

    /// `has_open_todos`: true with pending/in-progress items, false when all
    /// completed/cancelled, and false when the resource is absent entirely.
    #[tokio::test]
    async fn open_todos_track_todo_state() {
        let chat = crate::tools::build_chat_handle("phase2-todos", None).expect("chat handle");
        let tools = test_bridge("p2-todos").await;
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(vec![]));
        let agent = AgentLoop::new(chat, tools, provider);

        // Absent resource -> nothing open.
        assert!(agent.open_todo_labels().await.is_empty());

        // Pending item -> open.
        seed_todos(&agent, vec![("a", TodoStatus::Pending)]).await;
        assert!(!agent.open_todo_labels().await.is_empty());

        // In-progress item also counts.
        seed_todos(&agent, vec![("b", TodoStatus::InProgress)]).await;
        assert!(!agent.open_todo_labels().await.is_empty());

        // Everything completed/cancelled -> nothing open.
        seed_todos(
            &agent,
            vec![("a", TodoStatus::Completed), ("b", TodoStatus::Cancelled)],
        )
        .await;
        assert!(agent.open_todo_labels().await.is_empty());
    }

    /// Provider always tool-calls, todos stay open: a long-running goal keeps
    /// going past the old 3-segment cap until the absolute backstop, ending
    /// gracefully with no hard-ceiling bail.
    /// Long-running goal mode: an always-tool-calling task must cross the old
    /// `MAX_SEGMENTS` (3) cap instead of stopping there. The watcher cancels
    /// once a segment past the old cap starts, keeping the test fast.
    #[tokio::test]
    async fn always_tool_calling_provider_keeps_going_past_old_cap() {
        let script = vec![ScriptedTurn {
            text: "still working",
            tool_calls: vec![(UNKNOWN_TOOL, "{}")],
        }];
        let (agent, sink) = build_agent(script, true).await;
        seed_todos(&agent, vec![("work", TodoStatus::InProgress)]).await;
        let watcher_agent = agent.clone();
        let watcher_sink = sink.clone();
        let watcher = tokio::spawn(async move {
            loop {
                let seen = watcher_sink
                    .events()
                    .iter()
                    .any(|e| matches!(e, AgentEvent::SegmentBoundary { segment, .. } if *segment > MAX_SEGMENTS));
                if seen {
                    watcher_agent.cancel_current_run();
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        });
        let result = agent
            .send_user_message_auto("run the scripted scenario", sink.clone())
            .await;
        watcher.abort();
        // The watcher cancels once a segment past the old cap is reached; the
        // run surfaces that as a graceful cancellation error.
        assert!(
            result.is_err() && result.unwrap_err().to_string().contains("cancelled"),
            "run ends via cancel after passing the old cap"
        );

        let events = sink.events();
        let boundaries = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SegmentBoundary { .. }))
            .count();
        assert!(
            boundaries >= MAX_SEGMENTS as usize,
            "goal mode continues past the old max_segments cap (got {boundaries})"
        );
        assert!(
            events.iter().any(
                |e| matches!(e, AgentEvent::SegmentBoundary { segment, .. }
                    if *segment > MAX_SEGMENTS)
            ),
            "boundaries run past the old cap"
        );
        // No hard-ceiling bail anywhere in the event stream.
        assert!(
            !events.iter().any(|e| matches!(e, AgentEvent::Error { .. })),
            "no error events expected"
        );
    }

    /// Natural completion with todos still open: exactly one segment, no
    /// continuation — the `!hit_budget` gate.
    #[tokio::test]
    async fn natural_completion_does_not_continue() {
        let script = vec![
            ScriptedTurn {
                text: "doing work",
                tool_calls: vec![(UNKNOWN_TOOL, "{}")],
            },
            ScriptedTurn {
                text: "all done.",
                tool_calls: vec![],
            },
        ];
        let (agent, sink) = build_agent(script, true).await;
        seed_todos(&agent, vec![("left", TodoStatus::Pending)]).await;
        let result = agent
            .send_user_message_auto("run the scripted scenario", sink.clone())
            .await;
        result.expect("run must succeed");
        assert!(
            !agent.open_todo_labels().await.is_empty(),
            "todos remain open"
        );

        let boundaries = sink
            .events()
            .iter()
            .filter(|e| matches!(e, AgentEvent::SegmentBoundary { .. }))
            .count();
        assert_eq!(boundaries, 0, "no continuation after natural completion");
    }

    /// Two identical wrap-up summaries in a row: the broken-loop guard must
    /// stop after the second segment instead of paying for the third.
    #[tokio::test]
    async fn identical_wrap_ups_stop_the_runner() {
        let script = vec![ScriptedTurn {
            text: "stuck but talking",
            tool_calls: vec![(UNKNOWN_TOOL, "{}")],
        }];
        // distinct_wrap_ups = false: every wrap-up answer is byte-identical.
        let (agent, sink) = build_agent(script, false).await;
        seed_todos(&agent, vec![("stuck", TodoStatus::Pending)]).await;
        let result = agent
            .send_user_message_auto("run the scripted scenario", sink.clone())
            .await;
        result.expect("run must end gracefully");

        let boundaries = sink
            .events()
            .iter()
            .filter(|e| matches!(e, AgentEvent::SegmentBoundary { .. }))
            .count();
        // Segment 1 wraps up; todos are open so the runner continues into
        // segment 2 (1 boundary). Segment 2's wrap-up is identical to
        // segment 1's, so the broken-loop guard fires BEFORE segment 3.
        // Without the guard this would be MAX_SEGMENTS - 1 boundaries.
        assert_eq!(boundaries, 1, "guard stopped the runner after segment 2");
    }

    /// Regression: a short natural chat is one segment with no boundary
    /// events, and `RunOutcome` reports a natural stop.
    #[tokio::test]
    async fn run_outcome_reports_natural_stop() {
        let script = vec![ScriptedTurn {
            text: "plain answer, no tools",
            tool_calls: vec![],
        }];
        let chat = crate::tools::build_chat_handle("phase2-outcome", None).expect("chat handle");
        let tools = test_bridge("p2-outcome").await;
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(script));
        let sink = Arc::new(CollectingSink::default());
        let agent = AgentLoop::new(chat, tools, provider);
        let outcome = agent
            .send_user_message("hello", sink.clone())
            .await
            .expect("run succeeds");
        assert!(!outcome.hit_budget);
        assert_eq!(outcome.wrap_up_text, None);
    }

    // ── Phase 3: context management ─────────────────────────────────────────

    /// `maybe_compact` is a no-op below threshold: history untouched, no
    /// compaction flag set.
    #[tokio::test]
    async fn compact_skips_below_threshold() {
        let script = vec![ScriptedTurn {
            text: "plain answer",
            tool_calls: vec![],
        }];
        let (agent, sink) = build_agent(script, true).await;
        agent
            .send_user_message_auto("hello", sink)
            .await
            .expect("run succeeds");
        let history = agent.chat.get_conversation().await;
        assert!(
            !history.iter().any(|item| {
                serde_json::to_string(item)
                    .unwrap_or_default()
                    .contains(crate::compaction::COMPACTION_SUMMARY_MARKER)
            }),
            "no checkpoint below threshold"
        );
    }

    /// Disabled policy never compacts, even at max occupancy.
    #[tokio::test]
    async fn compact_disabled_policy_never_fires() {
        let script = vec![ScriptedTurn {
            text: "plain answer",
            tool_calls: vec![],
        }];
        let (agent, _) = build_agent(script, true).await;
        let (agent, _) = attach_config(
            agent,
            crate::config::ContextConfig {
                auto_compact_enabled: false,
                ..Default::default()
            },
        )
        .await;
        agent.maybe_compact(None).await;
        let history = agent.chat.get_conversation().await;
        assert!(
            !history.iter().any(|item| {
                serde_json::to_string(item)
                    .unwrap_or_default()
                    .contains(crate::compaction::COMPACTION_SUMMARY_MARKER)
            }),
            "disabled policy must not checkpoint"
        );
    }

    /// Per-tool output budgets shrink below the 12 KB default: a tool result
    /// over the configured budget lands in history truncated to it.
    #[tokio::test]
    async fn per_tool_output_budget_applies() {
        // `read_file` on a missing path returns a short deterministic error
        // (~40 bytes) — small enough to check the raw text survives at the
        // default budget, large enough to exceed the 8-byte test budget.
        let script = vec![
            ScriptedTurn {
                text: "reading file",
                tool_calls: vec![("read_file", r#"{"path":"nonexistent-xyz.txt"}"#)],
            },
            ScriptedTurn {
                text: "done",
                tool_calls: vec![],
            },
        ];
        let (agent, sink) = build_agent(script, true).await;
        let (agent, _) = attach_config(
            agent,
            crate::config::ContextConfig {
                // Absurdly small on purpose: any real tool output exceeds it,
                // so the truncation path is exercised deterministically.
                tool_output_budgets: [("read_file".to_string(), 8)].into_iter().collect(),
                ..Default::default()
            },
        )
        .await;
        agent
            .send_user_message_auto("read it", sink)
            .await
            .expect("run succeeds");
        let history = history_json(&agent.chat).await;
        assert!(
            history.contains("truncated"),
            "per-tool budget truncated the stored result; got {history}"
        );
    }

    /// Re-injection posts a system reminder listing open todos, and stays
    /// silent when nothing is open.
    #[tokio::test]
    async fn reinject_todos_posts_reminder_only_when_open() {
        let chat = crate::tools::build_chat_handle("phase3-reinject", None).expect("chat handle");
        let tools = test_bridge("p3-reinject").await;
        let provider: Arc<dyn Provider> = Arc::new(ScriptedProvider::new(vec![]));
        let agent = AgentLoop::new(chat, tools, provider);

        // Nothing open: no reminder.
        let before = agent.chat.get_conversation().await.len();
        agent.reinject_todos().await;
        assert_eq!(agent.chat.get_conversation().await.len(), before);

        // Open todo: one reminder containing the label.
        seed_todos(&agent, vec![("t1", TodoStatus::Pending)]).await;
        agent.reinject_todos().await;
        let history = history_json(&agent.chat).await;
        assert!(
            history.contains("Outstanding todos carried into this segment"),
            "reminder injected; got {history}"
        );
        assert!(
            history.contains("todo t1"),
            "todo label present; got {history}"
        );
    }

    // ── §5.6-F: budget config ────────────────────────────────────────────────

    #[test]
    fn budget_defaults_match_legacy_hardcoded_values() {
        let budget = crate::config::BudgetConfig::default();
        assert_eq!(budget.max_turns, MAX_TURNS);
        assert_eq!(budget.max_segments, MAX_SEGMENTS);
        assert!(budget.auto_continue);
        assert_eq!(budget.spend_cap_usd, None);
        assert_eq!(budget.warning_at(), MAX_TURNS - 3);
        assert_eq!(budget.wrap_up_at(), MAX_TURNS + 1);
        assert_eq!(budget.hard_ceiling(), MAX_TURNS + 2);
        assert_eq!(
            budget.budget_tokens(),
            MAX_SEGMENTS as u64 * MAX_TURNS as u64 * 2000
        );
    }

    #[test]
    fn tiny_budgets_saturate_instead_of_underflowing() {
        let budget = crate::config::BudgetConfig {
            max_turns: 1,
            max_segments: 0,
            ..Default::default()
        };
        assert_eq!(budget.effective_max_turns(), 1);
        assert_eq!(budget.effective_max_segments(), 1);
        assert_eq!(budget.warning_at(), 1);
        assert_eq!(budget.wrap_up_at(), 2);
    }

    #[test]
    fn budget_config_survives_toml_round_trip_with_legacy_default() {
        let cfg = crate::config::MaverickConfig::default();
        assert_eq!(cfg.budget.max_turns, MAX_TURNS);
        assert_eq!(cfg.budget.max_segments, MAX_SEGMENTS);
        let toml = toml::to_string(&cfg).expect("serialize");
        let back: crate::config::MaverickConfig = toml::from_str(&toml).expect("deserialize");
        assert_eq!(back.budget.max_turns, MAX_TURNS);
        // Old config files without `[budget]` still load (serde default).
        let legacy: crate::config::MaverickConfig =
            toml::from_str("[ui]\ntheme = \"dark\"\n").expect("legacy deserialize");
        assert_eq!(legacy.budget.max_turns, MAX_TURNS);
        assert!(legacy.budget.auto_continue);
    }

    /// A custom `max_turns` moves the wrap-up turn, and a custom
    /// `max_segments` caps the segmented run — budgets are live, not baked in.
    #[tokio::test]
    async fn custom_budgets_drive_wrap_up_and_segments() {
        let script = vec![ScriptedTurn {
            text: "still working",
            tool_calls: vec![(UNKNOWN_TOOL, "{}")],
        }];
        let (agent, sink) = build_agent(script, true).await;
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                max_turns: 5,
                max_segments: 2,
                ..Default::default()
            },
        )
        .await;
        seed_todos(&agent, vec![("work", TodoStatus::InProgress)]).await;
        let watcher_agent = agent.clone();
        let watcher_sink = sink.clone();
        let watcher = tokio::spawn(async move {
            loop {
                let seen = watcher_sink
                    .events()
                    .iter()
                    .any(|e| matches!(e, AgentEvent::SegmentBoundary { segment, .. } if *segment >= 3));
                if seen {
                    watcher_agent.cancel_current_run();
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        });
        let result = agent
            .send_user_message_auto("run the scripted scenario", sink.clone())
            .await;
        watcher.abort();
        assert!(
            result.is_err() && result.unwrap_err().to_string().contains("cancelled"),
            "run ends via cancel after passing the old cap"
        );

        let events = sink.events();
        let turns = turns_of(&events);
        assert_eq!(turns.iter().max(), Some(&6), "wrap-up fires at max_turns+1 = 6");
        assert!(
            turns.iter().all(|t| *t <= 6),
            "no turns beyond the custom wrap-up"
        );
        let boundaries = events
            .iter()
            .filter(|e| matches!(e, AgentEvent::SegmentBoundary { .. }))
            .count();
        assert!(
            boundaries >= 2,
            "goal mode continues past custom max_segments = 2 (got {boundaries})"
        );
    }

    /// `auto_continue: false` stops after the first segment even on a budget
    /// hit with open todos (K=1 with graceful wrap-up).
    #[tokio::test]
    async fn auto_continue_off_stops_after_one_segment() {
        let script = vec![ScriptedTurn {
            text: "still working",
            tool_calls: vec![(UNKNOWN_TOOL, "{}")],
        }];
        let (agent, sink) = build_agent(script, true).await;
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                auto_continue: false,
                ..Default::default()
            },
        )
        .await;
        seed_todos(&agent, vec![("work", TodoStatus::InProgress)]).await;
        agent
            .send_user_message_auto("run the scripted scenario", sink.clone())
            .await
            .expect("run must end gracefully");
        assert_eq!(
            sink.events()
                .iter()
                .filter(|e| matches!(e, AgentEvent::SegmentBoundary { .. }))
                .count(),
            0,
            "no continuation when auto_continue is off"
        );
        let last_text = sink
            .events()
            .iter()
            .rev()
            .find_map(|e| match e {
                AgentEvent::AssistantText { text } => Some(text.clone()),
                _ => None,
            })
            .expect("wrap-up text present");
        assert!(last_text.contains("WRAP-UP:"), "got: {last_text}");
    }

    /// A spend cap must not silently re-enable continuation: `auto_continue: false`
    /// is an explicit one-segment opt-out and holds even when a cap is set (which
    /// otherwise makes segments unbounded).
    #[tokio::test]
    async fn auto_continue_off_wins_over_spend_cap() {
        let mut script = vec![ScriptedTurn {
            text: "still working",
            tool_calls: vec![(UNKNOWN_TOOL, "{}")],
        }; 6];
        script.push(ScriptedTurn {
            text: "all done.",
            tool_calls: vec![],
        });
        let (agent, sink) = build_agent(script, true).await;
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                auto_continue: false,
                max_turns: 2,
                max_segments: 5,
                spend_cap_usd: Some(1000.0),
                ..Default::default()
            },
        )
        .await;
        agent
            .send_user_message_auto("run the scripted scenario", sink.clone())
            .await
            .expect("run must end gracefully");
        let boundaries = sink
            .events()
            .iter()
            .filter(|e| matches!(e, AgentEvent::SegmentBoundary { .. }))
            .count();
        assert_eq!(
            boundaries, 0,
            "auto_continue: false must hold even with a spend cap set"
        );
    }

    /// Two budget hits whose wrap-up text is *empty* must also trip the
    /// broken-loop guard. An empty wrap-up is recorded as `None`, so the old
    /// `Option`-comparison could never see "two empty ones in a row" and kept
    /// paying for more segments up to the absolute backstop.
    #[tokio::test]
    async fn empty_wrap_ups_stop_the_runner() {
        let script = vec![ScriptedTurn {
            text: "still working",
            tool_calls: vec![(UNKNOWN_TOOL, "{}")],
        }];
        let chat = crate::tools::build_chat_handle("empty-wrapup", None).expect("chat handle");
        let tools = test_bridge("empty-wrapup").await;
        let provider: Arc<dyn Provider> =
            Arc::new(ScriptedProvider::new(script).with_empty_wrap_up());
        let sink = Arc::new(CollectingSink::default());
        let agent = Arc::new(AgentLoop::new(chat, tools, provider));
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                max_segments: 5,
                ..Default::default()
            },
        )
        .await;

        agent
            .send_user_message_auto("run the scripted scenario", sink.clone())
            .await
            .expect("run must end gracefully");

        let boundaries = sink
            .events()
            .iter()
            .filter(|e| matches!(e, AgentEvent::SegmentBoundary { .. }))
            .count();
        assert_eq!(
            boundaries, 1,
            "guard must stop after two identical empty wrap-ups"
        );
    }

    // ── §5.6-B: usage telemetry ──────────────────────────────────────────────

    /// Turns reporting usage emit `UsageUpdated` and accumulate into the
    /// `usage_snapshot` served to the UI.
    #[tokio::test]
    async fn usage_events_accumulate_into_snapshot() {
        let script = vec![
            ScriptedTurn {
                text: "doing work",
                tool_calls: vec![(UNKNOWN_TOOL, "{}")],
            },
            ScriptedTurn {
                text: "all done.",
                tool_calls: vec![],
            },
        ];
        // $0.05/turn, 1000 prompt + 200 completion per turn.
        let (agent, sink) = build_agent_with_telemetry(
            script,
            true,
            Some(scripted_usage(1000, 200)),
            Some(500_000_000),
        )
        .await;
        agent
            .send_user_message("run it", sink.clone())
            .await
            .expect("run succeeds");

        let usage_events = sink
            .events()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::UsageUpdated {
                    total_tokens,
                    cost_usd,
                    ..
                } => Some((*total_tokens, *cost_usd)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(usage_events.len(), 2, "one event per reporting turn");
        assert_eq!(usage_events[0].0, 1200);
        assert_eq!(usage_events[1].0, 2400);

        let snap = agent.usage_snapshot().await;
        assert_eq!(snap.prompt_tokens, 2000);
        assert_eq!(snap.completion_tokens, 400);
        assert_eq!(snap.total_tokens, 2400);
        assert!((snap.cost_usd - 0.1).abs() < 1e-9, "got {}", snap.cost_usd);
        assert_eq!(snap.turns, 2);
        assert_eq!(snap.segments, 1);
    }

    /// Silent providers (no usage/cost) count turns without spamming events.
    #[tokio::test]
    async fn silent_provider_counts_turns_without_usage_events() {
        let script = vec![ScriptedTurn {
            text: "plain answer, no tools",
            tool_calls: vec![],
        }];
        let (agent, sink) = build_agent(script, true).await;
        agent
            .send_user_message("hello", sink.clone())
            .await
            .expect("run succeeds");
        assert!(
            sink.events()
                .iter()
                .all(|e| !matches!(e, AgentEvent::UsageUpdated { .. })),
            "no usage events without usage signals"
        );
        assert_eq!(agent.usage_snapshot().await.turns, 1);
    }

    /// The 80%-of-budget warning fires exactly once per task.
    #[tokio::test]
    async fn spend_warning_fires_once_at_80_percent() {
        let script = vec![ScriptedTurn {
            text: "still working",
            tool_calls: vec![(UNKNOWN_TOOL, "{}")],
        }];
        // Budget 2 segs × 5 turns × 100 avg = 1000 tokens → warn at 800.
        // 500 tokens/turn → warning lands on turn 2 of segment 1.
        let (agent, sink) =
            build_agent_with_telemetry(script, true, Some(scripted_usage(400, 100)), None).await;
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                max_turns: 5,
                max_segments: 2,
                avg_tokens_per_turn: 100,
                ..Default::default()
            },
        )
        .await;
        seed_todos(&agent, vec![("work", TodoStatus::InProgress)]).await;
        agent
            .send_user_message_auto("run it", sink.clone())
            .await
            .expect("run succeeds");

        let warnings = sink
            .events()
            .iter()
            .filter_map(|e| match e {
                AgentEvent::SpendWarning {
                    percent_used,
                    total_tokens,
                    budget_tokens,
                } => Some((*percent_used, *total_tokens, *budget_tokens)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(warnings.len(), 1, "one-shot warning, got {warnings:?}");
        assert_eq!(warnings[0].2, 1000);
        assert_eq!(warnings[0].1, 1000);
        assert!(warnings[0].0 >= 80, "got {:?}", warnings[0]);
    }

    /// A spend cap aborts the run once accumulated cost exceeds it.
    #[tokio::test]
    async fn spend_cap_aborts_the_run() {
        let script = vec![ScriptedTurn {
            text: "expensive answer",
            tool_calls: vec![],
        }];
        // $0.10 on the first turn against a $0.05 cap.
        let (agent, sink) = build_agent_with_telemetry(
            script,
            true,
            Some(scripted_usage(10, 10)),
            Some(1_000_000_000),
        )
        .await;
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                spend_cap_usd: Some(0.05),
                ..Default::default()
            },
        )
        .await;
        let err = agent
            .send_user_message("run it", sink.clone())
            .await
            .expect_err("spend cap must abort the run");
        assert!(err.to_string().contains("spend cap exceeded"), "got: {err}");
        assert!(
            sink.events().iter().any(|e| matches!(
                e,
                AgentEvent::SpendCapReached { spent_usd, cap_usd }
                    if (*spent_usd - 0.1).abs() < 1e-6 && (*cap_usd - 0.05).abs() < 1e-6
            )),
            "cap surfaced as SpendCapReached"
        );
        assert!(
            sink.events().iter().all(|e| !matches!(e, AgentEvent::Error { .. })),
            "a cap stop is graceful — it must not also emit an Error event"
        );
    }

    // ── §5.6-C: run interrupt ────────────────────────────────────────────────

    /// A pre-cancelled run bails immediately with a `Cancelled` event and no
    /// model turns.
    #[tokio::test]
    async fn pre_cancelled_run_emits_cancelled_without_turns() {
        let script = vec![ScriptedTurn {
            text: "plain answer",
            tool_calls: vec![],
        }];
        let (agent, sink) = build_agent(script, true).await;
        agent.cancel_current_run();
        let err = agent
            .send_user_message("hello", sink.clone())
            .await
            .expect_err("cancelled run must bail");
        assert!(err.to_string().contains("cancelled"), "got: {err}");
        let events = sink.events();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::Cancelled { segment: 1 })),
            "Cancelled event present"
        );
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, AgentEvent::TurnStarted { .. })),
            "no model turns after cancel"
        );
    }

    /// A stale cancel never leaks into the next task: the segmented runner
    /// mints a fresh token per user message.
    #[tokio::test]
    async fn auto_run_resets_a_stale_cancel() {
        let script = vec![ScriptedTurn {
            text: "plain answer",
            tool_calls: vec![],
        }];
        let (agent, sink) = build_agent(script, true).await;
        agent.cancel_current_run();
        agent
            .send_user_message_auto("hello", sink.clone())
            .await
            .expect("fresh run must succeed despite the earlier cancel");
        assert!(
            sink.events()
                .iter()
                .any(|e| matches!(e, AgentEvent::TurnStarted { turn: 1 })),
            "the fresh run executed a turn"
        );
    }

    // ── §5.6-D: live subagents ───────────────────────────────────────────────

    /// The parent loop offers `subagent`; a depth-1 child does not.
    #[tokio::test]
    async fn subagent_tool_offered_to_parent_only() {
        let script = vec![ScriptedTurn {
            text: "plain answer",
            tool_calls: vec![],
        }];
        let (agent, _) = build_agent(script, true).await;
        let specs = agent.tool_specs().await;
        assert!(
            specs
                .iter()
                .any(|s| s.name == crate::subagents::SUBAGENT_TOOL_NAME),
            "parent offers the subagent tool"
        );

        let provider = agent.provider.read().await.clone();
        let child = AgentLoop::new(agent.chat.clone(), agent.tools.clone(), provider)
            .with_subagent_depth(1);
        assert!(
            child
                .tool_specs()
                .await
                .iter()
                .all(|s| s.name != crate::subagents::SUBAGENT_TOOL_NAME),
            "child must not re-delegate"
        );
    }

    /// A child run folds its findings into the `[SUBAGENT …]` summary blob.
    #[tokio::test]
    async fn spawn_subagent_returns_compact_summary() {
        let script = vec![ScriptedTurn {
            text: "child findings: X is true.",
            tool_calls: vec![],
        }];
        let (agent, sink) = build_agent(script, true).await;
        let token = agent.current_token();
        let child_sink: Arc<dyn AgentEventSink> = sink.clone();
        let summary = agent
            .spawn_subagent("research X", 5, &token, &child_sink)
            .await
            .expect("subagent succeeds");
        assert!(summary.starts_with("[SUBAGENT"), "got: {summary}");
        assert!(summary.contains("research X"), "got: {summary}");
        assert!(summary.contains("child findings"), "got: {summary}");
    }

    /// Nested delegation fails closed as an error tool result, never a
    /// grandchild loop.
    #[tokio::test]
    async fn nested_subagent_call_fails_closed() {
        let script = vec![
            ScriptedTurn {
                text: "trying to delegate",
                tool_calls: vec![(
                    crate::subagents::SUBAGENT_TOOL_NAME,
                    r#"{"goal":"nested work"}"#,
                )],
            },
            ScriptedTurn {
                text: "fine, doing it myself.",
                tool_calls: vec![],
            },
        ];
        let (agent, sink) = build_agent(script, true).await;
        let provider = agent.provider.read().await.clone();
        let child = AgentLoop::new(agent.chat.clone(), agent.tools.clone(), provider)
            .with_subagent_depth(1);
        child
            .send_user_message("go", sink.clone())
            .await
            .expect("run succeeds");
        assert!(
            sink.events().iter().any(
                |e| matches!(e, AgentEvent::ToolCallCompleted { name, output }
                    if name == crate::subagents::SUBAGENT_TOOL_NAME
                        && output.contains("nested subagents"))
            ),
            "nested call rejected as a tool error"
        );
        let history = history_json(&child.chat).await;
        assert!(
            history.contains("[TOOL_ERROR]"),
            "error marked in history; got {history}"
        );
    }

    /// End-to-end delegation: the parent's tool result is the compact summary,
    /// and raw child output never enters the parent history except via it.
    #[tokio::test]
    async fn parent_delegation_flows_summary_only() {
        let script = vec![
            ScriptedTurn {
                text: "delegating",
                tool_calls: vec![(
                    crate::subagents::SUBAGENT_TOOL_NAME,
                    r#"{"goal":"research X","budget_turns":3}"#,
                )],
            },
            // Consumed by the child as its answer (never shown to the parent
            // raw — only folded into the summary blob below).
            ScriptedTurn {
                text: "child reports Y.",
                tool_calls: vec![],
            },
            ScriptedTurn {
                text: "parent wraps up.",
                tool_calls: vec![],
            },
        ];
        let (agent, sink) = build_agent(script, true).await;
        agent
            .send_user_message("research please", sink.clone())
            .await
            .expect("run succeeds");
        let summary_output = sink
            .events()
            .iter()
            .find_map(|e| match e {
                AgentEvent::ToolCallCompleted { name, output }
                    if name == crate::subagents::SUBAGENT_TOOL_NAME =>
                {
                    Some(output.clone())
                }
                _ => None,
            })
            .expect("subagent tool result present");
        assert!(
            summary_output.starts_with("[SUBAGENT"),
            "got: {summary_output}"
        );
        assert!(
            summary_output.contains("research X"),
            "got: {summary_output}"
        );
        assert!(
            summary_output.contains("child reports Y."),
            "got: {summary_output}"
        );
        // The child's answer reaches the parent only inside the summary blob.
        let history = history_json(&agent.chat).await;
        assert_eq!(
            history.matches("child reports Y.").count(),
            1,
            "child output appears only via the summary; got {history}"
        );
    }

    // ── §5.6-E: live context window ──────────────────────────────────────────

    /// The effective window prefers the chat handle's live sampling config
    /// and tracks provider switches.
    #[tokio::test]
    async fn effective_window_prefers_live_chat_config() {
        let script = vec![ScriptedTurn {
            text: "plain answer",
            tool_calls: vec![],
        }];
        let (agent, _) = build_agent(script, true).await;
        assert_eq!(agent.effective_context_window().await, 128_000);

        let mut cfg = agent
            .chat
            .get_sampling_config()
            .await
            .expect("sampling config");
        cfg.context_window = std::num::NonZeroU64::new(200_000).unwrap();
        agent.chat.update_sampling_config(cfg);
        assert_eq!(agent.effective_context_window().await, 200_000);

        assert!(agent.sync_context_window().await, "sync succeeds");
        assert_eq!(
            agent.effective_context_window().await,
            agent.provider.read().await.context_window()
        );
    }

    // ── Long-horizon autonomy ─────────────────────────────────────────────

    /// With a spend cap set, segments are unbounded: the run continues past
    /// `max_segments` and stops only on natural finish (here: the script runs
    /// out of tool turns). No todos are seeded, proving todos are advisory —
    /// a model that never calls `todo_write` no longer ends the run after
    /// segment 1.
    #[tokio::test]
    async fn unbounded_segments_when_cap_set_without_todos() {
        // Six tool turns then a plain answer. `max_turns: 2` wraps every
        // segment on its 3rd turn, so the script spans 4 segments (3
        // boundaries) while `max_segments` is 2.
        let mut script = vec![
            ScriptedTurn {
                text: "still working",
                tool_calls: vec![(UNKNOWN_TOOL, "{}")],
            };
            6
        ];
        script.push(ScriptedTurn {
            text: "all done.",
            tool_calls: vec![],
        });
        let (agent, sink) = build_agent(script, true).await;
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                max_turns: 2,
                max_segments: 2,
                spend_cap_usd: Some(1000.0),
                ..Default::default()
            },
        )
        .await;
        // No todos seeded: the todo stop gate is gone.
        agent
            .send_user_message_auto("run the scripted scenario", sink.clone())
            .await
            .expect("unbounded run must end gracefully on natural finish");

        let boundaries = sink
            .events()
            .iter()
            .filter(|e| matches!(e, AgentEvent::SegmentBoundary { .. }))
            .count();
        assert!(
            boundaries > (2 - 1),
            "run continued past max_segments = 2; got {boundaries} boundaries"
        );
        assert!(
            sink.events()
                .iter()
                .all(|e| !matches!(e, AgentEvent::Error { .. })),
            "no error events expected"
        );
    }

    /// Mid-segment compaction: when estimated context occupancy crosses the
    /// `CompactPolicy` threshold after a turn's tool results land, history is
    /// checkpointed between turns — without waiting for a segment boundary.
    #[tokio::test]
    async fn mid_segment_compaction_fires_when_threshold_crossed() {
        let script = vec![
            ScriptedTurn {
                text: "doing work",
                tool_calls: vec![(UNKNOWN_TOOL, "{}")],
            },
            ScriptedTurn {
                text: "all done.",
                tool_calls: vec![],
            },
        ];
        let (agent, sink) = build_agent(script, true).await;
        // Hair-trigger policy (1% of a 1000-token window = 10 tokens) with a
        // tiny tail so the checkpoint has something to fold.
        let (agent, _) = attach_config(
            agent,
            crate::config::ContextConfig {
                auto_compact_threshold_percent: 1,
                tail_keep_items: 2,
                ..Default::default()
            },
        )
        .await;
        let mut cfg = agent
            .chat
            .get_sampling_config()
            .await
            .expect("sampling config");
        cfg.context_window = std::num::NonZeroU64::new(1000).unwrap();
        agent.chat.update_sampling_config(cfg);

        agent
            .send_user_message_auto("run it", sink)
            .await
            .expect("run succeeds");
        let history = history_json(&agent.chat).await;
        assert!(
            history.contains(crate::compaction::COMPACTION_SUMMARY_MARKER),
            "mid-segment checkpoint must fire; got {history}"
        );
    }

    /// Provider that emits a tool call on EVERY turn, including the wrap-up
    /// turn where no tools are offered — simulating a model that hallucinates
    /// tool calls despite the no-tools contract.
    struct WrapUpHallucinatingProvider;

    #[async_trait::async_trait]
    impl Provider for WrapUpHallucinatingProvider {
        fn id(&self) -> &str {
            "hallucinating"
        }
        fn name(&self) -> &str {
            "Hallucinating"
        }
        fn kind(&self) -> ProviderKind {
            ProviderKind::OpenAi
        }
        fn capabilities(&self) -> ProviderCapabilities {
            ProviderCapabilities::default()
        }

        async fn complete(&self, request: ConversationRequest) -> Result<ConversationResponse> {
            let text = if request.tools.is_empty() {
                "wrapping up, but hallucinating a call"
            } else {
                "working"
            };
            let calls = vec![ToolCall {
                id: "call-h".into(),
                name: UNKNOWN_TOOL.to_string(),
                arguments: "{}".into(),
            }];
            Ok(response_for_full(text, calls, None, None))
        }
    }

    /// Hallucinated wrap-up tool calls are refused with an error tool result,
    /// never executed — the run ends gracefully instead of hitting the hard
    /// turn-ceiling `bail!`.
    #[tokio::test]
    async fn wrap_up_hallucinated_tool_calls_are_refused_not_executed() {
        let chat = crate::tools::build_chat_handle("hallucinate-test", None).expect("chat handle");
        let tools = test_bridge("hallucinate").await;
        let provider: Arc<dyn Provider> = Arc::new(WrapUpHallucinatingProvider);
        let sink = Arc::new(CollectingSink::default());
        let agent = Arc::new(AgentLoop::new(chat, tools, provider));
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                max_turns: 3,
                ..Default::default()
            },
        )
        .await;
        let outcome = agent
            .send_user_message("go", sink.clone())
            .await
            .expect("wrap-up hallucination must end gracefully, not bail");
        assert!(outcome.hit_budget);
        assert!(
            outcome
                .wrap_up_text
                .as_deref()
                .unwrap_or_default()
                .contains("hallucinating"),
            "wrap-up text captured; got {:?}",
            outcome.wrap_up_text
        );

        let events = sink.events();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::ToolCallCompleted { output, .. }
                    if output.contains("no tools available this turn"))),
            "refusal surfaced as a tool result"
        );
        assert!(
            events
                .iter()
                .all(|e| !matches!(e, AgentEvent::Error { .. })),
            "no error events expected"
        );
        let history = history_json(&agent.chat).await;
        assert!(
            history.contains("no tools available this turn"),
            "refusal round-trips through history; got {history}"
        );
    }

    /// Child (subagent) token/cost totals merge into the parent ledger.
    #[tokio::test]
    async fn subagent_usage_merges_into_parent_ledger() {
        let script = vec![
            ScriptedTurn {
                text: "delegating",
                tool_calls: vec![(
                    crate::subagents::SUBAGENT_TOOL_NAME,
                    r#"{"goal":"research X","budget_turns":3}"#,
                )],
            },
            // Consumed by the child as its answer.
            ScriptedTurn {
                text: "child reports Y.",
                tool_calls: vec![],
            },
            ScriptedTurn {
                text: "parent wraps up.",
                tool_calls: vec![],
            },
        ];
        // 500 tokens + $0.05 per turn; parent runs 2 turns, the child 1.
        let (agent, sink) = build_agent_with_telemetry(
            script,
            true,
            Some(scripted_usage(400, 100)),
            Some(500_000_000),
        )
        .await;
        agent
            .send_user_message("research please", sink)
            .await
            .expect("run succeeds");
        let snap = agent.usage_snapshot().await;
        assert_eq!(snap.turns, 3, "2 parent turns + 1 merged child turn");
        assert_eq!(snap.total_tokens, 1500, "got {snap:?}");
        assert_eq!(snap.prompt_tokens, 1200, "got {snap:?}");
        assert_eq!(snap.completion_tokens, 300, "got {snap:?}");
        assert!(
            (snap.cost_usd - 0.15).abs() < 1e-9,
            "child cost merged; got {}",
            snap.cost_usd
        );
        assert_eq!(snap.segments, 1, "got {snap:?}");
    }

    /// The spend cap is per-message: a tripped cap aborts the current message
    /// (backstop bail) but the next message on the same session starts from a
    /// fresh ledger instead of aborting at the segment boundary.
    #[tokio::test]
    async fn spend_cap_is_per_message_not_per_session() {
        let script = vec![ScriptedTurn {
            text: "expensive answer",
            tool_calls: vec![],
        }];
        // $0.10 on the first turn against a $0.05 cap.
        let (agent, sink) = build_agent_with_telemetry(
            script,
            true,
            Some(scripted_usage(10, 10)),
            Some(1_000_000_000),
        )
        .await;
        let (agent, manager) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                spend_cap_usd: Some(0.05),
                ..Default::default()
            },
        )
        .await;
        let err = agent
            .send_user_message_auto("first", sink)
            .await
            .expect_err("cap must trip on the first message");
        assert!(err.to_string().contains("spend cap exceeded"), "got: {err}");

        // Raise the cap: the second message must reflect only its own turn —
        // a stale per-session ledger would show double.
        manager
            .set_budget_config(crate::config::BudgetConfig {
                spend_cap_usd: Some(1000.0),
                ..Default::default()
            })
            .await
            .expect("raise cap");
        let sink2 = Arc::new(CollectingSink::default());
        agent
            .send_user_message_auto("second", sink2)
            .await
            .expect("second message must run on a fresh ledger");
        let snap = agent.usage_snapshot().await;
        assert_eq!(snap.total_tokens, 20, "only the second run; got {snap:?}");
        assert_eq!(snap.turns, 1, "got {snap:?}");
    }

    /// A mid-segment cap trip (the backstop bail) emits `SpendCapReached` in
    /// addition to the error event.
    #[tokio::test]
    async fn spend_cap_trip_emits_spend_cap_reached() {
        let script = vec![ScriptedTurn {
            text: "expensive answer",
            tool_calls: vec![],
        }];
        // $0.10 on the first turn against a $0.05 cap.
        let (agent, sink) = build_agent_with_telemetry(
            script,
            true,
            Some(scripted_usage(10, 10)),
            Some(1_000_000_000),
        )
        .await;
        let (agent, _) = attach_budget(
            agent,
            crate::config::BudgetConfig {
                spend_cap_usd: Some(0.05),
                ..Default::default()
            },
        )
        .await;
        agent
            .send_user_message_auto("run it", sink.clone())
            .await
            .expect_err("cap must trip");
        assert!(
            sink.events().iter().any(
                |e| matches!(e, AgentEvent::SpendCapReached { spent_usd, cap_usd }
                    if (*spent_usd - 0.10).abs() < 1e-9 && (*cap_usd - 0.05).abs() < 1e-9)
            ),
            "SpendCapReached emitted with spent/cap amounts"
        );
    }

    // ── ask_user ──────────────────────────────────────────────────────────

    async fn ask_test_agent() -> (Arc<AgentLoop>, Arc<CollectingSink>) {
        let chat = crate::tools::build_chat_handle("ask-test", None).expect("chat handle");
        let tools = test_bridge("ask").await;
        let provider: Arc<dyn Provider> =
            Arc::new(ScriptedProvider::new(vec![ScriptedTurn { text: "x", tool_calls: vec![] }]));
        let sink = Arc::new(CollectingSink::default());
        let agent = Arc::new(AgentLoop::new(chat, tools, provider));
        (agent, sink)
    }

    fn ask_args() -> serde_json::Value {
        serde_json::json!({
            "questions": [
                {
                    "question": "Which DB?",
                    "options": [
                        {"label": "SQLite", "description": "zero-config"},
                        {"label": "Postgres", "description": "needs a server"}
                    ]
                },
                {
                    "question": "Which style?",
                    "options": [
                        {"label": "Dark"},
                        {"label": "Light"}
                    ]
                }
            ]
        })
    }

    async fn wait_for_pending(agent: &AgentLoop) -> PendingBatch {
        for _ in 0..200 {
            let pending = agent.pending_questions().await;
            if let Some(b) = pending.into_iter().next() {
                return b;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("question never became pending");
    }

    /// Full round-trip: the run waits, the answer command resolves it, and
    /// the tool result carries the answer back to the model.
    #[tokio::test]
    async fn ask_user_round_trip_delivers_answer() {
        let (agent, sink) = ask_test_agent().await;
        let sink_dyn: Arc<dyn AgentEventSink> = sink.clone();
        let token = CancellationToken::new();
        let agent2 = Arc::clone(&agent);
        let token2 = token.clone();
        let args = ask_args();
        let asked = tokio::spawn(async move {
            agent2.dispatch_ask_user(&args, &token2, &sink_dyn).await
        });
        let q = wait_for_pending(&agent).await;
        assert_eq!(q.questions.len(), 2);
        assert_eq!(q.questions[0].question, "Which DB?");
        assert_eq!(q.questions[0].options.len(), 2);
        assert!(
            sink.events().iter().any(
                |e| matches!(e, AgentEvent::QuestionAsked { id, .. } if id == &q.id)
            ),
            "QuestionAsked emitted for the pending id"
        );
        assert!(
            agent
                .answer_pending_question(&q.id, vec!["SQLite".to_string(), String::new()])
                .await
        );
        let (text, is_error) = asked.await.expect("dispatch joins");
        assert!(!is_error);
        assert!(text.contains("Q1: Which DB?"), "got: {text}");
        assert!(text.contains("A1: SQLite"), "got: {text}");
        assert!(text.contains("A2: (skipped"), "got: {text}");
        assert!(agent.pending_questions().await.is_empty());
    }

    /// Stop unblocks a run waiting on the user — no dangling question.
    #[tokio::test]
    async fn ask_user_cancel_unblocks_wait() {
        let (agent, _sink) = ask_test_agent().await;
        let sink_dyn: Arc<dyn AgentEventSink> = Arc::new(CollectingSink::default());
        let token = CancellationToken::new();
        let token2 = token.clone();
        let agent2 = Arc::clone(&agent);
        let args = ask_args();
        let asked = tokio::spawn(async move {
            agent2.dispatch_ask_user(&args, &token2, &sink_dyn).await
        });
        wait_for_pending(&agent).await;
        token.cancel();
        let (text, is_error) = asked.await.expect("dispatch joins");
        assert!(is_error);
        assert!(text.contains("cancelled by user"));
        assert!(agent.pending_questions().await.is_empty());
    }

    /// Non-interactive loops (headless, children) refuse instead of hanging.
    #[tokio::test]
    async fn ask_user_non_interactive_fails_closed() {
        let (agent, sink) = ask_test_agent().await;
        let provider = agent.provider.read().await.clone();
        let quiet = AgentLoop::new(agent.chat.clone(), agent.tools.clone(), provider)
            .with_interactive(false);
        let sink_dyn: Arc<dyn AgentEventSink> = sink.clone();
        let token = CancellationToken::new();
        let (text, is_error) = quiet
            .dispatch_ask_user(&ask_args(), &token, &sink_dyn)
            .await;
        assert!(is_error);
        assert!(text.contains("non-interactive"));
    }

    /// Past the dynamic cap the tool refuses so the run proceeds.
    #[tokio::test]
    async fn ask_user_cap_exhaustion_refuses() {
        let (agent, sink) = ask_test_agent().await;
        // Past the briefing phase (cap only applies once the run acted).
        *agent.acted.lock().unwrap() = true;
        *agent.questions_asked.lock().unwrap() = 100;
        let sink_dyn: Arc<dyn AgentEventSink> = sink.clone();
        let token = CancellationToken::new();
        let (text, is_error) = agent
            .dispatch_ask_user(&ask_args(), &token, &sink_dyn)
            .await;
        assert!(is_error);
        assert!(text.contains("budget exhausted"));
    }

    /// Briefing-phase questions (before the first action) never consume the
    /// per-run budget, so a thorough brief is never cut off mid-way.
    #[tokio::test]
    async fn ask_user_briefing_questions_skip_cap() {
        let (agent, _sink) = ask_test_agent().await;
        let sink_dyn: Arc<dyn AgentEventSink> = Arc::new(CollectingSink::default());
        let token = CancellationToken::new();
        let agent2 = Arc::clone(&agent);
        let token2 = token.clone();
        let args = ask_args();
        let asked = tokio::spawn(async move {
            agent2.dispatch_ask_user(&args, &token2, &sink_dyn).await
        });
        let q = wait_for_pending(&agent).await;
        assert!(
            agent
                .answer_pending_question(&q.id, vec!["SQLite".to_string(), String::new()])
                .await
        );
        let (text, is_error) = asked.await.expect("dispatch joins");
        assert!(!is_error);
        assert!(text.contains("A1: SQLite"), "got: {text}");
        assert_eq!(*agent.questions_asked.lock().unwrap(), 0);
    }

    /// Once the run acted, questions count toward the budget again.
    #[tokio::test]
    async fn ask_user_post_action_questions_count() {
        let (agent, _sink) = ask_test_agent().await;
        *agent.acted.lock().unwrap() = true;
        let sink_dyn: Arc<dyn AgentEventSink> = Arc::new(CollectingSink::default());
        let token = CancellationToken::new();
        let agent2 = Arc::clone(&agent);
        let token2 = token.clone();
        let args = ask_args();
        let asked = tokio::spawn(async move {
            agent2.dispatch_ask_user(&args, &token2, &sink_dyn).await
        });
        let q = wait_for_pending(&agent).await;
        assert!(
            agent
                .answer_pending_question(&q.id, vec!["Postgres".to_string(), "Dark".to_string()])
                .await
        );
        let (text, is_error) = asked.await.expect("dispatch joins");
        assert!(!is_error);
        assert!(text.contains("A1: Postgres"), "got: {text}");
        assert!(text.contains("A2: Dark"), "got: {text}");
        assert_eq!(*agent.questions_asked.lock().unwrap(), 2);
    }

    /// Read-only recon never ends briefing; writes, commands, delegation,
    /// and memory tools do. `ask_user` itself never does.
    #[test]
    fn tool_marks_acted_splits_recon_from_action() {
        for recon in [
            "read_file",
            "list_dir",
            "grep",
            "web_fetch",
            "duckduckgo_search",
            "get_task_output",
        ] {
            assert!(!tool_marks_acted(recon), "{recon} is recon");
        }
        for action in [
            "write_to_file",
            "run_terminal_cmd",
            "search_replace",
            "todo_write",
            "kill_task",
            "subagent",
            "memory_save",
            "memory_forget",
            "some_unknown_mcp_tool",
        ] {
            assert!(tool_marks_acted(action), "{action} is an action");
        }
        assert!(!tool_marks_acted(crate::questions::ASK_USER_TOOL_NAME));
    }

    /// Upstream/idle timeouts get an actionable remedy; other errors pass
    /// through unchanged.
    #[test]
    fn friendly_provider_error_guides_on_idle_timeout() {
        let msg = friendly_provider_error(
            "openai sampling failed: stream error (unknown): Upstream idle timeout exceeded",
        );
        assert!(msg.contains("Upstream idle timeout exceeded"));
        assert!(msg.contains("reasoning-effort"));
        let plain = friendly_provider_error("openai sampling failed: HTTP 401 unauthorized");
        assert_eq!(plain, "openai sampling failed: HTTP 401 unauthorized");
    }

    /// Answering an unknown id reports false (drives the command's error).
    #[tokio::test]
    async fn answer_unknown_question_returns_false() {
        let (agent, _) = ask_test_agent().await;
        assert!(
            !agent
                .answer_pending_question("q-nope", vec!["x".to_string()])
                .await
        );
    }

    /// The session workspace override reaches the tool runtime: a file that
    /// exists ONLY in the session folder reads successfully by relative path.
    #[tokio::test]
    async fn dispatch_threads_session_workspace_cwd() {
        let (agent, _sink) = ask_test_agent().await;
        let dir = std::env::temp_dir().join(format!("mws-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ws-marker.txt"), "session-workspace-marker").unwrap();
        agent.set_session_workspace(Some(dir.clone())).await;
        let sink_dyn: Arc<dyn AgentEventSink> = Arc::new(CollectingSink::default());
        let token = CancellationToken::new();
        let (text, is_error) = agent
            .dispatch_tool_call(
                "read_file",
                &serde_json::json!({"target_file": "ws-marker.txt"}),
                "t-cwd",
                &token,
                &sink_dyn,
            )
            .await;
        assert!(!is_error, "read failed: {text}");
        assert!(text.contains("session-workspace-marker"), "got: {text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn subagent_tool_filter_hides_and_blocks_disallowed_tools() {
        let profiles = crate::subagents::builtin_profiles();
        let researcher = resolve_profile(&profiles, Some("researcher")).unwrap();
        let (agent, _sink) = build_agent(vec![], true).await;
        let provider = agent.provider.read().await.clone();
        let child = AgentLoop::new(agent.chat.clone(), agent.tools.clone(), provider)
            .with_subagent_depth(1)
            .with_tool_filter(ToolFilter::from_profile(researcher));

        let spec_names: Vec<String> = child
            .tool_specs()
            .await
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(spec_names.iter().any(|n| n == "read_file"));
        assert!(!spec_names.iter().any(|n| n == "write_to_file"));
        assert!(!spec_names.iter().any(|n| n == "run_terminal_cmd"));
        assert!(!spec_names.iter().any(|n| n == SUBAGENT_TOOL_NAME));
        assert!(!spec_names.iter().any(|n| n == SUBAGENTS_BATCH_TOOL_NAME));

        let sink_dyn: Arc<dyn AgentEventSink> = Arc::new(CollectingSink::default());
        let token = CancellationToken::new();
        let (msg, is_err) = child
            .dispatch_tool_call(
                "write_to_file",
                &serde_json::json!({"path": "nope.txt", "content": "x"}),
                "t-block",
                &token,
                &sink_dyn,
            )
            .await;
        assert!(is_err);
        assert!(msg.contains("not permitted"), "got: {msg}");
    }

    #[tokio::test]
    async fn subagent_scope_paths_blocks_out_of_scope_writes() {
        let (agent, _sink) = ask_test_agent().await;
        let dir = std::env::temp_dir().join(format!("mws-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/allowed")).unwrap();
        std::fs::create_dir_all(dir.join("src/blocked")).unwrap();
        agent.set_session_workspace(Some(dir.clone())).await;

        let provider = agent.provider.read().await.clone();
        let child = AgentLoop::new(agent.chat.clone(), agent.tools.clone(), provider)
            .with_subagent_depth(1)
            .with_scope_paths(vec!["src/allowed".into()]);
        child.set_session_workspace(Some(dir.clone())).await;

        let sink_dyn: Arc<dyn AgentEventSink> = Arc::new(CollectingSink::default());
        let token = CancellationToken::new();

        let (ok_msg, ok_err) = child
            .dispatch_tool_call(
                "write_to_file",
                &serde_json::json!({"path": "src/allowed/a.txt", "content": "ok"}),
                "t-ok",
                &token,
                &sink_dyn,
            )
            .await;
        assert!(!ok_err, "expected allowed write to succeed: {ok_msg}");

        let (bad_msg, bad_err) = child
            .dispatch_tool_call(
                "write_to_file",
                &serde_json::json!({"path": "src/blocked/b.txt", "content": "no"}),
                "t-bad",
                &token,
                &sink_dyn,
            )
            .await;
        assert!(bad_err);
        assert!(bad_msg.contains("outside this subagent's declared scope_paths"), "got: {bad_msg}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn subagent_emits_tagged_lifecycle_events() {
        let script = vec![
            ScriptedTurn {
                text: "delegating",
                tool_calls: vec![(
                    SUBAGENT_TOOL_NAME,
                    r#"{"goal":"inspect auth","agent":"researcher","budget_turns":3}"#,
                )],
            },
            ScriptedTurn {
                text: "auth looks clean",
                tool_calls: vec![],
            },
            ScriptedTurn {
                text: "done",
                tool_calls: vec![],
            },
        ];
        let (agent, sink) = build_agent(script, true).await;
        agent
            .send_user_message("check auth", sink.clone())
            .await
            .expect("run succeeds");

        let events = sink.events();
        let started_id = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::SubagentStarted { id, agent, mode, .. } => {
                    assert_eq!(agent, "researcher");
                    assert_eq!(mode, "read_only");
                    Some(id.clone())
                }
                _ => None,
            })
            .expect("SubagentStarted emitted");

        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::SubagentCompleted { id, agent, summary, .. }
                    if id == &started_id && agent == "researcher" && summary.contains("auth looks clean")
            )),
            "SubagentCompleted matches SubagentStarted id"
        );
    }

    #[tokio::test]
    async fn subagents_batch_runs_parallel_and_isolates_partial_failure() {
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        struct ParallelProbeProvider {
            active: Arc<std::sync::atomic::AtomicUsize>,
            max_seen: Arc<std::sync::atomic::AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl Provider for ParallelProbeProvider {
            fn id(&self) -> &str {
                "parallel-probe"
            }
            fn name(&self) -> &str {
                "Parallel Probe"
            }
            fn kind(&self) -> crate::providers::ProviderKind {
                crate::providers::ProviderKind::OpenAi
            }
            fn capabilities(&self) -> crate::providers::ProviderCapabilities {
                crate::providers::ProviderCapabilities::default()
            }
            fn context_window(&self) -> u64 {
                128_000
            }
            async fn complete(
                &self,
                _req: ConversationRequest,
            ) -> anyhow::Result<xai_grok_sampling_types::ConversationResponse> {
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_seen.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(response_for_full("ok parallel", vec![], None, None))
            }
        }

        let chat = crate::tools::build_chat_handle("batch-test", None).unwrap();
        let tools = crate::tools::build_tool_bridge().await.unwrap();
        let provider: Arc<dyn Provider> = Arc::new(ParallelProbeProvider {
            active: Arc::clone(&active),
            max_seen: Arc::clone(&max_seen),
        });
        let agent = AgentLoop::new(chat, tools, provider);
        let sink = Arc::new(CollectingSink::default());
        let sink_dyn: Arc<dyn AgentEventSink> = sink.clone();
        let token = CancellationToken::new();

        let (out, all_failed) = agent
            .dispatch_subagent_batch(
                &serde_json::json!({
                    "tasks": [
                        {"goal": "read A", "agent": "researcher"},
                        {"goal": "read B", "agent": "reviewer"},
                        {"goal": "typo agent", "agent": "nonexistent_role"}
                    ]
                }),
                &token,
                &sink_dyn,
            )
            .await;

        assert!(!all_failed, "valid siblings should succeed: {out}");
        assert!(out.contains("Task 1 (researcher)"), "got: {out}");
        assert!(out.contains("Task 2 (reviewer)"), "got: {out}");
        assert!(out.contains("[SUBAGENT_ERROR]"), "got: {out}");
        assert!(
            max_seen.load(Ordering::SeqCst) >= 2,
            "read-only tasks must run concurrently; max_seen={}",
            max_seen.load(Ordering::SeqCst)
        );
    }

    #[tokio::test]
    async fn subagents_batch_serializes_conflicting_edits() {
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        struct EditProbeProvider {
            active: Arc<std::sync::atomic::AtomicUsize>,
            max_seen: Arc<std::sync::atomic::AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl Provider for EditProbeProvider {
            fn id(&self) -> &str {
                "edit-probe"
            }
            fn name(&self) -> &str {
                "Edit Probe"
            }
            fn kind(&self) -> crate::providers::ProviderKind {
                crate::providers::ProviderKind::OpenAi
            }
            fn capabilities(&self) -> crate::providers::ProviderCapabilities {
                crate::providers::ProviderCapabilities::default()
            }
            fn context_window(&self) -> u64 {
                128_000
            }
            async fn complete(
                &self,
                _req: ConversationRequest,
            ) -> anyhow::Result<xai_grok_sampling_types::ConversationResponse> {
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_seen.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(60)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(response_for_full("ok edit", vec![], None, None))
            }
        }

        let chat = crate::tools::build_chat_handle("edit-conflict-test", None).unwrap();
        let tools = crate::tools::build_tool_bridge().await.unwrap();
        let provider: Arc<dyn Provider> = Arc::new(EditProbeProvider {
            active: Arc::clone(&active),
            max_seen: Arc::clone(&max_seen),
        });
        let agent = AgentLoop::new(chat, tools, provider);
        let sink = Arc::new(CollectingSink::default());
        let sink_dyn: Arc<dyn AgentEventSink> = sink.clone();
        let token = CancellationToken::new();

        // Overlapping scopes MUST serialize (max_seen == 1).
        let (_out, all_failed) = agent
            .dispatch_subagent_batch(
                &serde_json::json!({
                    "tasks": [
                        {"goal": "edit A", "agent": "coder", "scope_paths": ["src/auth"]},
                        {"goal": "edit B", "agent": "coder", "scope_paths": ["src/auth/jwt.rs"]}
                    ]
                }),
                &token,
                &sink_dyn,
            )
            .await;
        assert!(!all_failed);
        assert_eq!(
            max_seen.load(Ordering::SeqCst),
            1,
            "overlapping edit scopes must serialize"
        );

        // Disjoint scopes MUST run concurrently (max_seen >= 2).
        max_seen.store(0, Ordering::SeqCst);
        let (_out, all_failed) = agent
            .dispatch_subagent_batch(
                &serde_json::json!({
                    "tasks": [
                        {"goal": "edit A", "agent": "coder", "scope_paths": ["src/auth"]},
                        {"goal": "edit B", "agent": "coder", "scope_paths": ["src/billing"]}
                    ]
                }),
                &token,
                &sink_dyn,
            )
            .await;
        assert!(!all_failed);
        assert!(
            max_seen.load(Ordering::SeqCst) >= 2,
            "disjoint edit scopes should run concurrently"
        );
    }

    #[tokio::test]
    async fn run_segment_parallelizes_multiple_subagent_calls_in_one_turn() {
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let parent_turn = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        struct MultiCallProbeProvider {
            active: Arc<std::sync::atomic::AtomicUsize>,
            max_seen: Arc<std::sync::atomic::AtomicUsize>,
            parent_turn: Arc<std::sync::atomic::AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl Provider for MultiCallProbeProvider {
            fn id(&self) -> &str {
                "multi-call-probe"
            }
            fn name(&self) -> &str {
                "Multi Call Probe"
            }
            fn kind(&self) -> crate::providers::ProviderKind {
                crate::providers::ProviderKind::OpenAi
            }
            fn capabilities(&self) -> crate::providers::ProviderCapabilities {
                crate::providers::ProviderCapabilities::default()
            }
            fn context_window(&self) -> u64 {
                128_000
            }
            async fn complete(
                &self,
                req: ConversationRequest,
            ) -> anyhow::Result<xai_grok_sampling_types::ConversationResponse> {
                // Only the parent loop is offered `subagent`.
                let is_parent = req.tools.iter().any(|t| t.name == SUBAGENT_TOOL_NAME);
                if is_parent {
                    let t = self.parent_turn.fetch_add(1, Ordering::SeqCst);
                    if t == 0 {
                        return Ok(response_for_full(
                            "delegating two subagents",
                            vec![
                                xai_grok_sampling_types::ToolCall {
                                    id: "call-a".into(),
                                    name: SUBAGENT_TOOL_NAME.to_string(),
                                    arguments: r#"{"goal":"check A","agent":"researcher"}"#.into(),
                                },
                                xai_grok_sampling_types::ToolCall {
                                    id: "call-b".into(),
                                    name: SUBAGENT_TOOL_NAME.to_string(),
                                    arguments: r#"{"goal":"check B","agent":"reviewer"}"#.into(),
                                },
                            ],
                            None,
                            None,
                        ));
                    }
                    return Ok(response_for_full("synthesized", vec![], None, None));
                }
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_seen.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(response_for_full("child done", vec![], None, None))
            }
        }

        let chat = crate::tools::build_chat_handle("multi-subagent-turn", None).unwrap();
        let tools = crate::tools::build_tool_bridge().await.unwrap();
        let provider: Arc<dyn Provider> = Arc::new(MultiCallProbeProvider {
            active: Arc::clone(&active),
            max_seen: Arc::clone(&max_seen),
            parent_turn: Arc::clone(&parent_turn),
        });
        let agent = AgentLoop::new(chat, tools, provider);
        let sink = Arc::new(CollectingSink::default());
        agent
            .send_user_message("check both", sink.clone())
            .await
            .expect("run succeeds");

        assert!(
            max_seen.load(Ordering::SeqCst) >= 2,
            "multiple subagent calls in one turn must run concurrently; max_seen={}",
            max_seen.load(Ordering::SeqCst)
        );
        let completed_count = sink
            .events()
            .iter()
            .filter(|e| matches!(e, AgentEvent::ToolCallCompleted { name, .. } if name == SUBAGENT_TOOL_NAME))
            .count();
        assert_eq!(completed_count, 2, "both subagent tool calls complete cleanly");
    }

    #[tokio::test]
    async fn swarm_mode_plans_fans_out_parallel_and_synthesizes() {
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let max_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let synth_seen = Arc::new(std::sync::atomic::AtomicBool::new(false));

        struct SwarmProbeProvider {
            active: Arc<std::sync::atomic::AtomicUsize>,
            max_seen: Arc<std::sync::atomic::AtomicUsize>,
            synth_seen: Arc<std::sync::atomic::AtomicBool>,
        }

        #[async_trait::async_trait]
        impl Provider for SwarmProbeProvider {
            fn id(&self) -> &str {
                "swarm-probe"
            }
            fn name(&self) -> &str {
                "Swarm Probe"
            }
            fn kind(&self) -> crate::providers::ProviderKind {
                crate::providers::ProviderKind::OpenAi
            }
            fn capabilities(&self) -> crate::providers::ProviderCapabilities {
                crate::providers::ProviderCapabilities::default()
            }
            fn context_window(&self) -> u64 {
                128_000
            }
            async fn complete(
                &self,
                req: ConversationRequest,
            ) -> anyhow::Result<xai_grok_sampling_types::ConversationResponse> {
                // Planner request offers ONLY `plan_tasks`.
                if req.tools.len() == 1 && req.tools[0].name == PLAN_TASKS_TOOL_NAME {
                    return Ok(response_for_full(
                        "",
                        vec![xai_grok_sampling_types::ToolCall {
                            id: "plan-1".into(),
                            name: PLAN_TASKS_TOOL_NAME.to_string(),
                            arguments: r#"{"tasks":[{"goal":"research blood lang","agent":"researcher"},{"goal":"build game","agent":"coder","scope_paths":["game"]}]}"#.into(),
                        }],
                        None,
                        None,
                    ));
                }
                // Synthesis request on parent sees `subagents`.
                if req.tools.iter().any(|t| t.name == SUBAGENTS_BATCH_TOOL_NAME) {
                    self.synth_seen.store(true, Ordering::SeqCst);
                    return Ok(response_for_full("Swarm complete!", vec![], None, None));
                }
                // Child workers execute concurrently.
                let now = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_seen.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(response_for_full("child finished", vec![], None, None))
            }
        }

        let chat = crate::tools::build_chat_handle("swarm-mode-test", None).unwrap();
        let tools = crate::tools::build_tool_bridge().await.unwrap();
        let provider: Arc<dyn Provider> = Arc::new(SwarmProbeProvider {
            active: Arc::clone(&active),
            max_seen: Arc::clone(&max_seen),
            synth_seen: Arc::clone(&synth_seen),
        });
        let agent = AgentLoop::new(chat, tools, provider);
        let sink = Arc::new(CollectingSink::default());
        agent
            .send_user_message_swarm_parts(
                vec![xai_grok_sampling_types::ContentPart::Text {
                    text: Arc::from("Research blood lang and build a 3D racing game"),
                }],
                sink.clone(),
            )
            .await
            .expect("swarm run succeeds");

        assert!(synth_seen.load(Ordering::SeqCst), "synthesis turn ran");
        assert!(
            max_seen.load(Ordering::SeqCst) >= 2,
            "swarm children ran concurrently; max_seen={}",
            max_seen.load(Ordering::SeqCst)
        );
        let started = sink
            .events()
            .iter()
            .filter(|e| matches!(e, AgentEvent::SubagentStarted { .. }))
            .count();
        assert_eq!(started, 2, "both planned subagents emitted SubagentStarted");
    }
}
