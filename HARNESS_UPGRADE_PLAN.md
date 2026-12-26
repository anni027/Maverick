# Maverick Harness Upgrade Plan

> **Status:** P0 shipped (T1, T2, T3, T4, T5, T6, T7, T19). Remaining: T8–T18.
> Note: Anthropic `cache_control` breakpoints already ship in the vendored
> Messages conversion (`xai-grok-sampling-types/src/conversation/messages.rs`),
> so T5 only needed the OpenAI Responses switch + `prompt_cache_key`.

Research + plan for the AgentLoop / ToolBridge / provider harness in `src-tauri/`.
Grounded in the current code (line refs below) and in what the 2026 harness
field has converged on (links at the bottom).

## 0. What the harness is today

| Piece | Where | State |
|---|---|---|
| Turn loop | `src-tauri/src/agent_loop.rs:1090` `run_segment` | budget warn → wrap-up (no tools) → hard ceiling; streaming deltas; sequential tool dispatch |
| Context mgmt | `src-tauri/src/compaction.rs:198` `build_checkpoint_history_with` | deterministic checkpoint at 85% of window: **rewrites the prefix** (system + summary + newest tail) |
| Providers | `src-tauri/src/providers/*` (859 LOC total) | OpenAI ChatCompletions + Anthropic via `xai-grok-sampler`; defaults hardcoded `gpt-4o` / `claude-3-5-sonnet-20240620`; `context_window` fixed 128k |
| Tools | `src-tauri/src/tools.rs` + vendored `xai-grok-tools` bridge | 8 core tools, `write_to_file` shim, 12 KB output truncation, per-tool budgets |
| Permissions | `tools.rs:36` `PermissionGuard` | one bool (`auto_approve`) + allow/deny lists + audit log |
| Subagents | `src-tauri/src/subagents.rs` | single generic child, **sequential**, depth 1, 10-turn cap |
| Memory | `src-tauri/src/memory.rs` | global + per-workspace `MEMORY.md` bullets, background extraction |
| Skills | `src-tauri/src/skills.rs` | `SKILL.md` discovery from fs + marketplace |
| MCP | `src-tauri/src/mcp.rs` | stdio/http handshake, all tools registered up-front |
| Usage | `src-tauri/src/usage.rs` | token/cost ledger + spend cap |

## 1. Where it stands against 2026 harness practice

**Confirmed gaps (from the code, not guesses):**

1. **Compaction is prefix-hostile.** `build_checkpoint_history_with` replaces the
   whole history with `[system, summary, tail...]` at every checkpoint. Any
   prefix cache is invalidated at that moment, and everything after recomputes.
   Research is now explicit that edits early in the prompt are the dominant
   cost (PACT, "Residency Is Not Enough": agents reuse ~97% of the previous
   prompt as an exact prefix on main turns; the wins come from *not* rewriting it).
2. **No cache accounting.** Nothing reads `cached_tokens` from provider usage, so
   the UI can't show a cache-hit rate and nothing catches regressions.
3. **No hooks.** There is no `PreToolUse` / `PostToolUse` / `Stop` / subagent
   point. Claude Agent SDK ships these as a first-class feature; every page of
   its docs treats them as the extension seam.
4. **Coarse permissions.** plan/read-only mode, per-tool approval prompts, and
   `acceptEdits`-style tiers don't exist — only an allow/deny list and a bool.
5. **Sequential tool calls.** `run_segment` loops over `calls` one at a time
   (`agent_loop.rs:1291`). Independent calls pay N round-trips.
6. **No checkpoints / rewind.** Edits are not snapshotted, so a bad run cannot be
   rolled back (Claude Agent SDK: `rewind_files`, file checkpointing).
7. **All tool specs are shipped every turn** (`agent_loop.rs:1032`). With 30+ MCP
   tools that is a large, attention-diluting, per-turn-cached schema blob; peers
   do lazy tool discovery.
8. **Subagents are serial, generic, capped at depth 1.** Modern harnesses run
   named agents in parallel with per-agent tool allowlists and model/effort.
9. **Stale provider surface.** ChatCompletions only (no Responses API), no
   Anthropic `cache_control` breakpoints, no `previous_response_id`, no reasoning
   summaries, hardcoded 128k context, plus 2024-era default models.
10. **No prompt-level evals.** Only Rust unit tests; nothing measures task
    success or cost per task across harness changes.

## 2. Roadmap

Ordered by leverage ÷ risk. Sizes are rough (dev-days).

### P0 — Cost & context discipline (the biggest lever) · ~5–7d

**T1. Append-only context compaction (PACT-style).**
Stop rewriting history. When occupancy crosses the threshold, *move tool results
verbatim into files in the session workspace* and leave short immutable stubs in
their place. Never edit the stub. `compaction.rs` gains a `archive_tool_results`
path; `agent_loop.rs::maybe_compact` calls it instead of building a summary
prefix. Keep the existing summary as an *appended* item, not a head replacement.

**T2. Cache accounting end-to-end.**
Extend `usage.rs::UsageLedger.record` to carry `cached_prompt_tokens`; surface a
cache-hit % next to cost in `RunStatusBar.tsx`; make `UsageSnapshot` expose it.
Add a guard test: compaction must not drop the hit rate below a floor.

**T3. Stable prompt assembly.**
`build_request` currently passes `memory_reminder_text()` every turn (recomputed,
can change bytes between turns → cache miss). Make every injected block a
*prefix-stable* element that only changes at compaction boundaries, and freeze
the tool-spec ordering (deterministic sort) so byte-identical prefixes repeat.

**T4. Real token counts for the threshold.**
Use provider-reported usage instead of the char/4 estimate when available, so
compaction fires on facts.

**T5. Anthropic `cache_control` + OpenAI Responses API.**
`providers/anthropic.rs` needs breakpoints on system + tool defs + the stable
tail. `providers/openai.rs` should move to the Responses API (server-side prompt
caching, `previous_response_id`, built-in tools, reasoning summaries).

### P0/P1 — Provider modernization · ~3–5d

**T6. Model catalog.** Replace `default_provider_config`'s hardcoded
`gpt-4o` / `claude-3-5-sonnet-20240620` and the fixed `128_000` with a real
catalog (context window, reasoning support, pricing) — the Kilo `/models` fetch
in `commands.rs:1821` already proves the shape.

**T7. Thinking surfaced.** Stream reasoning deltas into the existing
`AgentEvent::ThinkingStep` rail so the UI's `ThoughtLine` gets real content.

### P1 — Harness features peers have · ~8–12d

**T8. Hooks (`src-tauri/src/hooks.rs`, new).**
Points: `PreToolUse`, `PostToolUse`, `Stop`, `SubagentStart`, `UserPromptSubmit`.
Config-declared shell commands (stdout = JSON decision: allow/deny/modify/inject).
`dispatch_tool_call` and the segment boundary call them between the permission
guard and the bridge. Gives users guardrails without forking the Rust.

**T9. Permission modes + in-UI approval.**
Modes: `plan` (read-only), `default` (ask on writes), `acceptEdits`, `yolo`.
Replace `PermissionGuard`'s bool with a closed enum, and reuse the existing
`ask_user` pending-question channel for an approval card in the UI.

**T10. Parallel tool calls.**
`join_all` the independent calls in one assistant turn, preserving result order
in the transcript, honouring cancellation.

**T11. File checkpointing + rewind.**
Snapshot the pre-image of every file a write tool touches (`session_store.rs`),
add `rewind_session(session, checkpoint_id)`.

**T12. Subagents v2.**
Parallel fan-out, named markdown agent profiles (`.maverick/agents/*.md`),
per-agent tool allowlist + model/effort, background runs that stream progress
into the parent UI. `subagents.rs` currently caps depth at 1 and budget at 10.

**T13. Deferred tool loading.**
Ship a small "tool search" surface and load MCP schemas on demand instead of
every turn — protects the prompt cache *and* the model's attention.

### P1/P2 — Knowledge · ~4–6d

**T14. SQLite-backed memory.** Replace bullet-merge `MEMORY.md` with a SQLite
table (FTS5 retrieval, provenance/source class, decay), keep the markdown as an
export. The current merge model has no retrieval, no scoring, no provenance.

**T15. Skill-aware memory + reminders.** Extend the existing todo re-injection
(`reinject_todos`) to counter instruction fade-out for memory and skills.

### P2 — Trust, safety, observability · ~6–10d

**T16. Sandbox the terminal tool.** Windows Job Object + FS allowlist; default
network off for write mode (Codex CLI's default). Today `run_terminal_cmd` runs
with full user rights.

**T17. Evals.** A `harness-eval` binary driving `run_headless_demo`'s shape with
a scripted provider: assert trajectory invariants (every action ends in a
visible outcome; no dangling tool call; cache hit floor; budget stop). Currently
`.github/workflows` has one macOS build and zero eval coverage.

**T18. Observability.** Spans per turn/tool, per-session cost report, exported
trajectory, cache metrics.

**T19. Tool-arg repair.** JSON-schema validate tool args and auto-repair
malformed ones instead of returning an error result (`agent_loop.rs:1337`).

### Parallel track — repo diet

61 of 98 workspace crates are unreachable from `maverick-backend` (measured via
`cargo metadata`). Pruning them from `crates/` + `Cargo.toml` cuts the tree by
~2/3 and speeds clean builds.

## 3. Success metrics

1. Cache-hit rate on prefill (target >80%, per llm-d's production numbers).
2. Uncached prompt tokens per task.
3. Wall time to first token and per tool batch.
4. Task success on a fixed eval set (T17).
5. Runs that end with no visible outcome (target 0).

## 4. Non-goals

- Changing the provider-agnostic `Provider` trait shape (it's the seam).
- Rewriting the Tauri/React UI stack.
- Adding cloud sync / auth.

## Sources

- Claude Agent SDK — agent loop, hooks, subagents:
  https://code.claude.com/docs/en/agent-sdk/agent-loop ,
  https://code.claude.com/docs/en/agent-sdk/hooks ,
  https://code.claude.com/docs/en/agent-sdk/subagents
- Harness architecture comparison 2026:
  https://aicoderscope.com/blog/ai-coding-harnesses-architecture-comparison-2026/
- OpenDev (Rust terminal agent: lazy tool discovery, adaptive compaction):
  https://arxiv.org/abs/2603.05344
- PACT, cache-friendly harness-side context management:
  https://pengcheng-xu.com/files/PACT_preprint.pdf
- Prefix-cache losses in agent prompts:
  https://arxiv.org/abs/2612.11419
- Model-driven context management: https://arxiv.org/abs/2611.34147
- OpenAI prompt caching: https://developers.openai.com/api/docs/guides/prompt-caching
- Migrate to Responses API: https://developers.openai.com/api/docs/guides/migrate-to-responses
