//! UI-agnostic event stream emitted by the [`crate::AgentLoop`].
//!
//! The agent loop never talks to the UI directly; it pushes [`AgentEvent`]s
//! to an [`AgentEventSink`]. In Phase 6 the Tauri layer implements a sink that
//! forwards these over `app.emit(...)` to the webview.

use async_trait::async_trait;
use serde::Serialize;

/// Events produced while running a turn. The frontend renders these as
/// streamed text + tool-call cards.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type")]
pub enum AgentEvent {
    TurnStarted {
        turn: u32,
    },
    /// Emitted just before the provider is sampled for `turn`. The frontend
    /// opens a collapsible "Thought for N seconds" block and appends the
    /// [`AgentEvent::ThinkingStep`]s that follow until the turn resolves.
    ThinkingStarted {
        turn: u32,
    },
    /// One line of the visible reasoning timeline. The loop emits these as it
    /// moves through the turn (build request → sample → parse calls), so the
    /// UI always has something to show even when the provider does not stream
    /// a native reasoning channel.
    ThinkingStep {
        turn: u32,
        text: String,
    },
    AssistantText {
        text: String,
    },
    ToolCallStarted {
        name: String,
        args: String,
    },
    ToolCallCompleted {
        name: String,
        output: String,
    },
    TurnCompleted,
    /// Emitted once per `send_user_message` when the turn budget is nearly
    /// exhausted (`remaining` = turns left before the forced wrap-up). The
    /// frontend may ignore this; it is informational.
    BudgetWarning {
        remaining: u32,
    },
    /// Emitted by the segmented runner when an auto-continued segment starts
    /// (`segment` ≥ 2). `max_segments` is the runner's hard cap. Informational.
    SegmentBoundary {
        segment: u32,
        max_segments: u32,
    },
    /// Per-turn token telemetry (§5.6-B): emitted after every provider turn
    /// that reports usage. Cumulative totals live in the usage snapshot.
    UsageUpdated {
        segment: u32,
        turn: u32,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        /// Cumulative prompt tokens served from the provider prefix cache.
        cached_prompt_tokens: u64,
        /// Cumulative share of prompt tokens served from cache (0..=100).
        cache_hit_percent: f64,
        cost_usd: f64,
    },
    /// Once per run when accumulated tokens cross 80% of the configured
    /// token budget (`max_segments × max_turns × avg_tokens_per_turn`).
    SpendWarning {
        percent_used: u32,
        total_tokens: u64,
        budget_tokens: u64,
    },
    /// The run was cancelled via `cancel_message` before completing.
    Cancelled {
        segment: u32,
    },
    /// The per-message spend cap tripped at a segment boundary: the run
    /// stopped gracefully (not an error bail). Mid-segment trips still bail
    /// as a backstop (see `run_segment`).
    SpendCapReached {
        spent_usd: f64,
        cap_usd: f64,
    },
    Error {
        message: String,
    },
    /// The loop is asking the user clarifying questions (`ask_user` tool,
    /// one batched call). The frontend steps through them; the answers arrive
    /// via the `answer_question` command and re-enter as the tool result.
    QuestionAsked {
        id: String,
        questions: Vec<PendingQuestion>,
    },
    /// A child subagent started executing (parallel-safe via unique `id`).
    SubagentStarted {
        id: String,
        agent: String,
        mode: String,
        goal: String,
        budget_turns: u32,
    },
    /// Progress update from a running child subagent (`id` ties it to the
    /// matching [`AgentEvent::SubagentStarted`] card so parallel runs never interleave).
    SubagentProgress {
        id: String,
        turn: u32,
        kind: String,
        label: String,
        detail: String,
    },
    /// Live token/cost telemetry from a running child subagent (cumulative for
    /// that child only). Emitted after every provider turn that reports usage.
    SubagentUsage {
        id: String,
        turn: u32,
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
        cost_usd: f64,
    },
    /// A child subagent completed and returned its compact summary.
    SubagentCompleted {
        id: String,
        agent: String,
        summary: String,
        turns_used: u32,
        cost_usd: f64,
        total_tokens: u64,
        duration_ms: u64,
    },
    /// A child subagent failed, timed out, or was cancelled.
    SubagentFailed {
        id: String,
        agent: String,
        error: String,
        turns_used: u32,
        cost_usd: f64,
        total_tokens: u64,
        duration_ms: u64,
    },
}

/// One selectable answer to an `ask_user` question.
#[derive(Debug, Clone, Serialize)]
pub struct QuestionOption {
    pub label: String,
    pub description: String,
}

/// A question awaiting a user answer: the `QuestionAsked` payload and the
/// `get_pending_questions` row shape.
#[derive(Debug, Clone, Serialize)]
pub struct PendingQuestion {
    pub id: String,
    pub question: String,
    pub options: Vec<QuestionOption>,
    pub allow_custom: bool,
}

/// One batched `ask_user` call awaiting answers: `get_pending_questions`
/// row shape (the run waits on the whole batch at once).
#[derive(Debug, Clone, Serialize)]
pub struct PendingBatch {
    pub id: String,
    pub questions: Vec<PendingQuestion>,
}

/// Anything that can receive [`AgentEvent`]s. Implemented by the demo printer,
/// tests, and (later) the Tauri event forwarder.
#[async_trait]
pub trait AgentEventSink: Send + Sync {
    async fn on_event(&self, event: AgentEvent);
}

/// Prints events to stdout. Used by the headless demo and tests.
pub struct PrintSink;

#[async_trait]
impl AgentEventSink for PrintSink {
    async fn on_event(&self, event: AgentEvent) {
        match event {
            AgentEvent::TurnStarted { turn } => println!("[turn {turn}] started"),
            AgentEvent::ThinkingStarted { turn } => println!("[thinking] turn {turn} started"),
            AgentEvent::ThinkingStep { turn, text } => {
                println!("[thinking] turn {turn}: {text}")
            }
            AgentEvent::AssistantText { text } => println!("assistant: {text}"),
            AgentEvent::ToolCallStarted { name, args } => println!("tool> {name} {args}"),
            AgentEvent::ToolCallCompleted { name, output } => {
                println!("tool< {name}: {output}")
            }
            AgentEvent::TurnCompleted => println!("[turn completed]"),
            AgentEvent::BudgetWarning { remaining } => {
                println!("[budget] {remaining} turns remaining before wrap-up")
            }
            AgentEvent::SegmentBoundary {
                segment,
                max_segments,
            } => println!("[segment] starting {segment}/{max_segments}"),
            AgentEvent::UsageUpdated {
                segment,
                turn,
                total_tokens,
                cost_usd,
                ..
            } => println!(
                "[usage] seg {segment} turn {turn}: {total_tokens} tokens (${cost_usd:.4})"
            ),
            AgentEvent::SpendWarning {
                percent_used,
                total_tokens,
                budget_tokens,
            } => println!(
                "[spend] {percent_used}% of token budget used ({total_tokens}/{budget_tokens})"
            ),
            AgentEvent::Cancelled { segment } => println!("[cancelled] segment {segment}"),
            AgentEvent::SpendCapReached { spent_usd, cap_usd } => println!(
                "[spend-cap] ${spent_usd:.4} used (cap ${cap_usd:.4}); stopping gracefully"
            ),
            AgentEvent::Error { message } => println!("error: {message}"),
            AgentEvent::QuestionAsked { id, questions } => {
                let first = questions
                    .first()
                    .map(|q| q.question.as_str())
                    .unwrap_or("?");
                println!(
                    "[question {id}] {} question(s), first: {first}",
                    questions.len()
                );
            }
            AgentEvent::SubagentStarted {
                id,
                agent,
                mode,
                goal,
                budget_turns,
            } => {
                println!("[subagent {id} started] {agent} ({mode}, budget={budget_turns}): {goal}");
            }
            AgentEvent::SubagentProgress {
                id,
                turn,
                kind,
                label,
                ..
            } => {
                println!("[subagent {id} t{turn}] {kind}: {label}");
            }
            AgentEvent::SubagentUsage {
                id,
                turn,
                total_tokens,
                cost_usd,
                ..
            } => {
                println!(
                    "[subagent {id} t{turn}] usage: {total_tokens} tokens (${cost_usd:.4})"
                );
            }
            AgentEvent::SubagentCompleted {
                id,
                agent,
                turns_used,
                cost_usd,
                duration_ms,
                ..
            } => {
                println!(
                    "[subagent {id} done] {agent} ({turns_used} turns, ${cost_usd:.4}, {duration_ms}ms)"
                );
            }
            AgentEvent::SubagentFailed {
                id,
                agent,
                error,
                turns_used,
                ..
            } => {
                println!("[subagent {id} failed] {agent} ({turns_used} turns): {error}");
            }
        }
    }
}

pub mod tauri_sink;
pub use tauri_sink::TauriSink;
