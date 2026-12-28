//! Subagents v2 & Dynamic Orchestrator (§5.6-D / Harness Upgrade T12).
//!
//! Parent loops (depth 0) advertise both `subagent` (single delegation) and
//! `subagents` (dynamic parallel fan-out batch). Each delegated child runs in
//! a fresh in-memory [`crate::AgentLoop`] at depth 1 with:
//!
//! - a named [`AgentProfile`] loaded from `.maverick/agents/*.md` (workspace,
//!   repo parent, user home, app data) or built-in defaults (`researcher`,
//!   `reviewer`, `coder`, `general`);
//! - defense-in-depth tool filtering (hidden from `tool_specs` AND refused in
//!   `dispatch_tool_call`);
//! - optional model override and turn budget clamped to [`SUBAGENT_BUDGET_TURNS`];
//! - conflict-safe scheduling: `read_only` tasks and `edit` tasks with disjoint
//!   `scope_paths` run concurrently (capped at [`MAX_CONCURRENT_SUBAGENTS`]),
//!   while overlapping or unscoped `edit` tasks serialize behind a workspace
//!   write lock.
//!
//! Nesting remains strictly flat ([`SUBAGENT_MAX_DEPTH`] = 1): children cannot
//! spawn further subagents, preventing runaway trees and token burn.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xai_grok_sampling_types::ToolSpec;

/// Maximum tool-call turns a subtask description may claim.
pub const SUBAGENT_BUDGET_TURNS: u32 = 10;

/// Client-facing tool name for single delegation.
pub const SUBAGENT_TOOL_NAME: &str = "subagent";

/// Client-facing tool name for parallel batch delegation.
pub const SUBAGENTS_BATCH_TOOL_NAME: &str = "subagents";

/// Internal planner tool used by active Swarm mode (Plan → Fan-Out → Synthesize).
pub const PLAN_TASKS_TOOL_NAME: &str = "plan_tasks";

/// Maximum concurrent child agents allowed in flight at once.
pub const MAX_CONCURRENT_SUBAGENTS: usize = 4;

/// Wall-clock timeout per child subagent run (seconds).
pub const SUBAGENT_TIMEOUT_SECS: u64 = 180;

/// Maximum delegation depth. Parent runs at 0; children run at 1 and cannot
/// delegate further (flat hierarchy protects tokens and rate limits).
pub const SUBAGENT_MAX_DEPTH: u32 = 1;

/// Built-in read-only tools considered safe for concurrent `read_only` agents.
pub const READ_ONLY_TOOL_NAMES: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "web_fetch",
    "duckduckgo_search",
    "get_task_output",
    "list_emails",
    "read_email",
];

/// Default tool set for the built-in `coder` profile.
const DEFAULT_CODER_TOOLS: &[&str] = &[
    "read_file",
    "list_dir",
    "grep",
    "write_to_file",
    "search_replace",
    "run_terminal_cmd",
    "get_task_output",
    "kill_task",
    "todo_write",
];

/// Capability mode for an [`AgentProfile`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentMode {
    /// Observes only — write/exec tools are stripped and rejected at runtime.
    ReadOnly,
    /// May edit files and run commands (subject to parent permission policy
    /// and conflict-safe batch scheduling).
    #[default]
    Edit,
}

impl AgentMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Edit => "edit",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "read_only" | "readonly" | "read" | "research" => Some(Self::ReadOnly),
            "edit" | "write" | "read_write" | "readwrite" | "full" => Some(Self::Edit),
            _ => None,
        }
    }
}

/// Defense-in-depth tool filter attached to child [`crate::AgentLoop`]s.
#[derive(Debug, Clone, Default)]
pub struct ToolFilter {
    /// If `Some`, only tools listed here may be advertised or called.
    pub allow: Option<HashSet<String>>,
    /// Tools explicitly blocked even if listed in `allow`.
    pub deny: HashSet<String>,
    /// When `true`, only [`READ_ONLY_TOOL_NAMES`] may run.
    pub read_only: bool,
}

impl ToolFilter {
    pub fn from_profile(profile: &AgentProfile) -> Self {
        let allow = if profile.tools.is_empty() {
            None
        } else {
            Some(
                profile
                    .tools
                    .iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
            )
        };
        let deny = profile
            .disallowed_tools
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        Self {
            allow,
            deny,
            read_only: profile.mode == AgentMode::ReadOnly,
        }
    }

    /// Returns `true` if `tool_name` is permitted under this filter.
    pub fn is_allowed(&self, tool_name: &str) -> bool {
        if tool_name == SUBAGENT_TOOL_NAME || tool_name == SUBAGENTS_BATCH_TOOL_NAME {
            return false;
        }
        if self.deny.contains(tool_name) {
            return false;
        }
        if self.read_only && !READ_ONLY_TOOL_NAMES.contains(&tool_name) {
            return false;
        }
        if let Some(allow) = &self.allow {
            return allow.contains(tool_name);
        }
        true
    }
}

/// A named subagent profile loaded from `.maverick/agents/*.md` or built-in defaults.
#[derive(Debug, Clone)]
pub struct AgentProfile {
    pub name: String,
    pub description: String,
    pub mode: AgentMode,
    /// Optional explicit allowlist. Empty means "all allowed tools for mode".
    pub tools: Vec<String>,
    /// Optional explicit denylist (takes precedence over `tools`).
    pub disallowed_tools: Vec<String>,
    /// Optional model id override; `None` inherits the parent's model.
    pub model: Option<String>,
    /// Optional reasoning effort override; `None` inherits parent default.
    pub reasoning_effort: Option<String>,
    /// Default turn cap for this profile (clamped to `1..=SUBAGENT_BUDGET_TURNS`).
    pub max_turns: u32,
    /// Optional cumulative token cap for one child run (`None` = uncapped).
    pub max_tokens: Option<u64>,
    /// Optional per-profile concurrent-run cap (`None` = only the global cap).
    pub max_concurrent: Option<usize>,
    /// Whether the orchestrator may delegate to this profile.
    pub enabled: bool,
    /// System prompt body for the child agent.
    pub system_prompt: String,
    /// Source scope label: `"local"` | `"repo"` | `"user"` | `"builtin"`.
    pub scope: String,
    /// Source markdown path (`None` for built-in defaults).
    pub path: Option<String>,
}

/// Serializable DTO for the Settings → Agents tab (read-only view).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfileDto {
    pub name: String,
    pub description: String,
    pub mode: String,
    pub tools: Vec<String>,
    pub disallowed_tools: Vec<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub max_turns: u32,
    /// Effective cumulative token cap for one child run (`None` = uncapped).
    pub max_tokens: Option<u64>,
    /// Effective per-profile concurrency cap (`None` = only the global cap).
    pub max_concurrent: Option<usize>,
    /// Whether the orchestrator may delegate to this profile.
    pub enabled: bool,
    pub scope: String,
    pub path: Option<String>,
}

impl From<&AgentProfile> for AgentProfileDto {
    fn from(p: &AgentProfile) -> Self {
        Self {
            name: p.name.clone(),
            description: p.description.clone(),
            mode: p.mode.as_str().to_string(),
            tools: p.tools.clone(),
            disallowed_tools: p.disallowed_tools.clone(),
            model: p.model.clone(),
            reasoning_effort: p.reasoning_effort.clone(),
            max_turns: p.max_turns,
            max_tokens: p.max_tokens,
            max_concurrent: p.max_concurrent,
            enabled: p.enabled,
            scope: p.scope.clone(),
            path: p.path.clone(),
        }
    }
}

/// Built-in profiles so delegation works immediately without user config files.
/// User `.maverick/agents/<name>.md` files override any built-in by name.
pub fn builtin_profiles() -> Vec<AgentProfile> {
    vec![
        AgentProfile {
            name: "researcher".to_string(),
            description: "Read-only codebase and web research specialist. Gathers facts, file references, and concise findings.".to_string(),
            mode: AgentMode::ReadOnly,
            tools: vec![
                "read_file",
                "list_dir",
                "grep",
                "web_fetch",
                "duckduckgo_search",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            disallowed_tools: Vec::new(),
            model: None,
            reasoning_effort: None,
            max_turns: 8,
            max_tokens: None,
            max_concurrent: None,
            enabled: true,
            system_prompt: "You are a focused read-only research subagent. Gather accurate facts with \
                            exact file paths, line numbers, or URLs. Never attempt to modify files or \
                            run shell commands. Return a concise, structured summary of your findings \
                            for the parent orchestrator."
                .to_string(),
            scope: "builtin".to_string(),
            path: None,
        },
        AgentProfile {
            name: "reviewer".to_string(),
            description: "Read-only code reviewer focused on bugs, edge cases, security, and maintainability.".to_string(),
            mode: AgentMode::ReadOnly,
            tools: vec!["read_file", "list_dir", "grep"]
                .into_iter()
                .map(String::from)
                .collect(),
            disallowed_tools: Vec::new(),
            model: None,
            reasoning_effort: None,
            max_turns: 8,
            max_tokens: None,
            max_concurrent: None,
            enabled: true,
            system_prompt: "You are a focused read-only code review subagent. Inspect the requested code \
                            for correctness bugs, missing edge cases, error-handling gaps, security issues, \
                            and regressions. Cite exact file paths and line numbers. Never attempt to edit \
                            files. Return prioritized, actionable findings concisely."
                .to_string(),
            scope: "builtin".to_string(),
            path: None,
        },
        AgentProfile {
            name: "coder".to_string(),
            description: "Focused implementation subagent that reads, edits files, and runs verification commands within its assigned scope.".to_string(),
            mode: AgentMode::Edit,
            tools: DEFAULT_CODER_TOOLS.iter().map(|s| (*s).to_string()).collect(),
            disallowed_tools: Vec::new(),
            model: None,
            reasoning_effort: None,
            max_turns: SUBAGENT_BUDGET_TURNS,
            max_tokens: None,
            max_concurrent: None,
            enabled: true,
            system_prompt: "You are a focused implementation subagent. Complete the assigned goal cleanly \
                            using minimal, idiomatic edits that match existing codebase conventions. Stay \
                            strictly inside your assigned scope paths when provided. Verify your changes \
                            when practical and report exactly what files you changed and what passed."
                .to_string(),
            scope: "builtin".to_string(),
            path: None,
        },
        AgentProfile {
            name: "general".to_string(),
            description: "General-purpose worker matching default tool access for self-contained subtasks.".to_string(),
            mode: AgentMode::Edit,
            tools: Vec::new(),
            disallowed_tools: Vec::new(),
            model: None,
            reasoning_effort: None,
            max_turns: SUBAGENT_BUDGET_TURNS,
            max_tokens: None,
            max_concurrent: None,
            enabled: true,
            system_prompt: "You are a focused subagent delegated a self-contained subtask. Work efficiently \
                            within your turn budget and return a concise summary of what you found or did."
                .to_string(),
            scope: "builtin".to_string(),
            path: None,
        },
    ]
}

/// Candidate `.maverick/agents` directories ordered **lowest → highest** priority
/// so inserting into a map lets higher-priority scopes override lower ones.
fn agent_profile_roots(app_data_dir: Option<&Path>, ws_dir: Option<&Path>) -> Vec<(PathBuf, &'static str)> {
    let mut roots = Vec::new();
    if let Some(app_data) = app_data_dir {
        roots.push((app_data.join("agents"), "user"));
    }
    if let Some(home) = dirs_next::home_dir() {
        roots.push((home.join(".maverick").join("agents"), "user"));
    }
    if let Some(ws) = ws_dir {
        if let Some(parent) = ws.parent() {
            roots.push((parent.join(".maverick").join("agents"), "repo"));
        }
        roots.push((ws.join(".maverick").join("agents"), "local"));
    }
    roots
}

/// Load all active subagent profiles, deterministically sorted by name.
/// Precedence: `local` > `repo` > `user` > `builtin`.
pub fn load_agent_profiles(app_data_dir: Option<&Path>, ws_dir: Option<&Path>) -> Vec<AgentProfile> {
    let mut map: BTreeMap<String, AgentProfile> = BTreeMap::new();
    for p in builtin_profiles() {
        map.insert(p.name.clone(), p);
    }
    for (root, scope) in agent_profile_roots(app_data_dir, ws_dir) {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|ext| ext.to_str())
                        .map(|ext| ext.eq_ignore_ascii_case("md"))
                        .unwrap_or(false)
            })
            .collect();
        paths.sort();
        for path in paths {
            let Ok(content) = std::fs::read_to_string(&path) else {
                continue;
            };
            let fallback_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("custom");
            if let Ok(profile) = parse_agent_profile_md(&content, fallback_name, scope, Some(&path)) {
                map.insert(profile.name.clone(), profile);
            }
        }
    }
    map.into_values().collect()
}

/// Apply persisted orchestration overrides on top of loaded profiles.
///
/// Overrides win over profile frontmatter/built-ins. `enabled: false` keeps the
/// profile visible in settings but makes [`resolve_profile`] refuse it. Keys
/// match case-insensitively so `Researcher` in config also hits `researcher`.
pub fn apply_orchestration(
    profiles: &mut [AgentProfile],
    orchestration: &crate::config::OrchestrationConfig,
) {
    for p in profiles.iter_mut() {
        let ov = orchestration
            .agents
            .get(&p.name)
            .or_else(|| {
                orchestration
                    .agents
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&p.name))
                    .map(|(_, v)| v)
            });
        let Some(ov) = ov else { continue };
        if let Some(model) = ov.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            p.model = Some(model.to_string());
        }
        if let Some(effort) = ov
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            p.reasoning_effort = Some(effort.to_ascii_lowercase());
        }
        if let Some(turns) = ov.max_turns {
            p.max_turns = turns.clamp(1, SUBAGENT_BUDGET_TURNS);
        }
        if let Some(tokens) = ov.max_tokens {
            p.max_tokens = Some(tokens.max(1));
        }
        if let Some(concurrent) = ov.max_concurrent {
            p.max_concurrent = Some(
                concurrent.clamp(1, crate::config::MAX_ORCHESTRATION_CONCURRENCY),
            );
        }
        if let Some(enabled) = ov.enabled {
            p.enabled = enabled;
        }
    }
}

/// Resolve a profile name (case-insensitive) from `profiles`, falling back to
/// `"general"` when `requested` is omitted. Returns an error if an explicit
/// name is unknown or the profile is disabled in orchestration settings.
pub fn resolve_profile<'a>(
    profiles: &'a [AgentProfile],
    requested: Option<&str>,
) -> Result<&'a AgentProfile, String> {
    let wanted = requested
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("general");
    let profile = profiles
        .iter()
        .find(|p| p.name.eq_ignore_ascii_case(wanted))
        .ok_or_else(|| {
            let available: Vec<&str> = profiles
                .iter()
                .filter(|p| p.enabled)
                .map(|p| p.name.as_str())
                .collect();
            format!(
                "Unknown agent profile `{wanted}`. Available profiles: {}",
                available.join(", ")
            )
        })?;
    if !profile.enabled {
        return Err(format!(
            "Agent profile `{}` is disabled in orchestration settings.",
            profile.name
        ));
    }
    Ok(profile)
}

/// Parse a markdown agent profile with optional `---` YAML frontmatter.
///
/// Supports scalar `key: value`, inline lists (`[a, b]`), and YAML block lists
/// (`- a`). Forces `read_only` mode safety by filtering non-read-only tools
/// out of `tools`.
pub fn parse_agent_profile_md(
    raw: &str,
    fallback_name: &str,
    scope: &str,
    path: Option<&Path>,
) -> Result<AgentProfile, String> {
    let normalized = raw.replace("\r\n", "\n");
    let (frontmatter, body) = split_frontmatter(&normalized);

    let mut name = fallback_name.trim().to_string();
    let mut description = String::new();
    let mut mode = AgentMode::Edit;
    let mut tools: Vec<String> = Vec::new();
    let mut disallowed_tools: Vec<String> = Vec::new();
    let mut model: Option<String> = None;
    let mut reasoning_effort: Option<String> = None;
    let mut max_turns: u32 = SUBAGENT_BUDGET_TURNS;

    if let Some(fm) = frontmatter {
        let mut active_list: Option<&str> = None;
        for line in fm.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(item) = trimmed.strip_prefix("- ") {
                let val = strip_quotes(item.trim());
                if !val.is_empty() {
                    match active_list {
                        Some("tools") => tools.push(val),
                        Some("disallowed_tools") => disallowed_tools.push(val),
                        _ => {}
                    }
                }
                continue;
            }
            active_list = None;
            let Some((k, v)) = trimmed.split_once(':') else {
                continue;
            };
            let key = k.trim().to_ascii_lowercase().replace('-', "_");
            let val_raw = v.trim();
            match key.as_str() {
                "name" => {
                    let v = strip_quotes(val_raw);
                    if !v.is_empty() {
                        name = v;
                    }
                }
                "description" => {
                    description = strip_quotes(val_raw);
                }
                "mode" => {
                    if let Some(parsed) = AgentMode::parse(&strip_quotes(val_raw)) {
                        mode = parsed;
                    }
                }
                "tools" | "allowed_tools" => {
                    if val_raw.is_empty() {
                        active_list = Some("tools");
                    } else {
                        tools = parse_inline_list(val_raw);
                    }
                }
                "disallowed_tools" | "deny_tools" => {
                    if val_raw.is_empty() {
                        active_list = Some("disallowed_tools");
                    } else {
                        disallowed_tools = parse_inline_list(val_raw);
                    }
                }
                "model" => {
                    let v = strip_quotes(val_raw);
                    model = (!v.is_empty()).then_some(v);
                }
                "reasoning_effort" | "effort" => {
                    let v = strip_quotes(val_raw);
                    reasoning_effort = (!v.is_empty()).then_some(v);
                }
                "max_turns" | "budget_turns" => {
                    if let Ok(n) = strip_quotes(val_raw).parse::<u32>() {
                        max_turns = n.clamp(1, SUBAGENT_BUDGET_TURNS);
                    }
                }
                _ => {}
            }
        }
    }

    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("Agent profile name cannot be empty".to_string());
    }

    // Defense-in-depth: read-only profiles can never keep write/exec tools.
    if mode == AgentMode::ReadOnly {
        if tools.is_empty() {
            tools = READ_ONLY_TOOL_NAMES
                .iter()
                .map(|s| (*s).to_string())
                .collect();
        } else {
            tools.retain(|t| READ_ONLY_TOOL_NAMES.contains(&t.as_str()));
        }
    }

    let system_prompt = body.trim().to_string();
    if system_prompt.is_empty() {
        return Err(format!("Agent profile `{name}` has an empty prompt body"));
    }

    Ok(AgentProfile {
        name,
        description,
        mode,
        tools,
        disallowed_tools,
        model,
        reasoning_effort,
        max_turns: max_turns.clamp(1, SUBAGENT_BUDGET_TURNS),
        max_tokens: None,
        max_concurrent: None,
        enabled: true,
        system_prompt,
        scope: scope.to_string(),
        path: path.map(|p| p.to_string_lossy().to_string()),
    })
}

fn split_frontmatter(text: &str) -> (Option<&str>, &str) {
    let Some(rest) = text.strip_prefix("---\n") else {
        return (None, text);
    };
    if let Some(idx) = rest.find("\n---\n") {
        (Some(&rest[..idx]), &rest[idx + 5..])
    } else if let Some(idx) = rest.find("\n---") {
        let after = &rest[idx + 4..];
        if after.trim().is_empty() {
            (Some(&rest[..idx]), "")
        } else {
            (None, text)
        }
    } else {
        (None, text)
    }
}

fn strip_quotes(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.to_string()
    }
}

fn parse_inline_list(raw: &str) -> Vec<String> {
    let inner = raw
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw);
    inner
        .split(',')
        .map(strip_quotes)
        .filter(|s| !s.is_empty())
        .collect()
}

// ─── Conflict-safe path scope helpers ───────────────────────────────────────

/// Normalize user/model-supplied relative scope paths for overlap checks and
/// runtime guards (`src\auth\`, `./src/auth` → `src/auth`).
pub fn normalize_scope_paths(paths: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in paths {
        let s = raw
            .trim()
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_end_matches('/')
            .to_string();
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Returns `true` if two `edit` subtasks may touch the same files and should
/// therefore be serialized behind the workspace write lock.
pub fn edit_scopes_conflict(a: &[String], b: &[String]) -> bool {
    // Unscoped writers can touch anything, so conservatively serialize them.
    if a.is_empty() || b.is_empty() {
        return true;
    }
    for pa in a {
        for pb in b {
            if paths_overlap(pa, pb) {
                return true;
            }
        }
    }
    false
}

fn paths_overlap(a: &str, b: &str) -> bool {
    if a == b || a == "." || b == "." {
        return true;
    }
    let a_low = a.to_ascii_lowercase();
    let b_low = b.to_ascii_lowercase();
    if a_low == b_low {
        return true;
    }
    let (short, long) = if a_low.len() <= b_low.len() {
        (a_low.as_str(), b_low.as_str())
    } else {
        (b_low.as_str(), a_low.as_str())
    };
    long.starts_with(short) && long.as_bytes().get(short.len()) == Some(&b'/')
}

/// Runtime guard for an `edit` subagent that declared explicit `scope_paths`.
/// Rejects path arguments resolving outside the declared relative prefixes.
pub fn enforce_subagent_scope_paths(
    tool_name: &str,
    args: &serde_json::Value,
    workspace: &Path,
    scope_paths: &[String],
) -> Result<(), String> {
    if scope_paths.is_empty() || READ_ONLY_TOOL_NAMES.contains(&tool_name) {
        return Ok(());
    }
    let path_keys = ["path", "file_path", "target_file", "filename"];
    let ws_norm = workspace
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    for key in path_keys {
        let Some(raw) = args.get(key).and_then(|v| v.as_str()) else {
            continue;
        };
        let candidate = raw.trim().replace('\\', "/");
        if candidate.is_empty() {
            continue;
        }
        let rel = if Path::new(raw).is_absolute() {
            let low = candidate.to_ascii_lowercase();
            let prefix = format!("{ws_norm}/");
            if let Some(stripped) = low.strip_prefix(&prefix) {
                stripped.to_string()
            } else {
                return Err(format!(
                    "`{tool_name}` target `{raw}` is outside this subagent's declared scope_paths ({})",
                    scope_paths.join(", ")
                ));
            }
        } else {
            candidate
                .trim_start_matches("./")
                .trim_end_matches('/')
                .to_ascii_lowercase()
        };
        if rel.split('/').any(|seg| seg == "..") {
            return Err(format!(
                "`{tool_name}` target `{raw}` cannot escape declared scope_paths via `..`"
            ));
        }
        let allowed = scope_paths.iter().any(|scope| paths_overlap(scope, &rel));
        if !allowed {
            return Err(format!(
                "`{tool_name}` target `{raw}` is outside this subagent's declared scope_paths ({})",
                scope_paths.join(", ")
            ));
        }
    }
    Ok(())
}

// ─── Task & Tool Spec contracts ─────────────────────────────────────────────

/// A subtask the orchestrator wants to delegate.
#[derive(Debug, Clone)]
pub struct SubagentTask {
    /// Short goal, e.g. "research X".
    pub goal: String,
    /// Profile name (`researcher`, `reviewer`, `coder`, `general`, or custom).
    pub agent: String,
    /// Capability mode resolved from the profile.
    pub mode: AgentMode,
    /// Optional relative paths this edit worker is allowed to modify.
    pub scope_paths: Vec<String>,
    /// Tool-call turn budget for the child (capped at [`SUBAGENT_BUDGET_TURNS`]).
    pub budget_turns: u32,
}

impl SubagentTask {
    pub fn new(goal: impl Into<String>, budget_turns: u32) -> Self {
        Self {
            goal: goal.into(),
            agent: "general".to_string(),
            mode: AgentMode::Edit,
            scope_paths: Vec::new(),
            budget_turns: budget_turns.clamp(1, SUBAGENT_BUDGET_TURNS),
        }
    }
}

/// Render the compact summary a child returns to the parent.
/// Parent context sees only this, never raw subtask output.
pub fn render_subagent_summary(task: &SubagentTask, findings: &str) -> String {
    format!(
        "[SUBAGENT goal=\"{}\" agent={} mode={} budget={}] {}",
        task.goal,
        task.agent,
        task.mode.as_str(),
        task.budget_turns,
        findings.trim()
    )
}

/// Render a batch summary preserving original task order.
pub fn render_subagent_batch_summary(entries: &[(String, Result<String, String>)]) -> String {
    let mut parts = Vec::with_capacity(entries.len());
    for (idx, (label, outcome)) in entries.iter().enumerate() {
        match outcome {
            Ok(summary) => parts.push(format!("### Task {} ({label})\n{summary}", idx + 1)),
            Err(err) => parts.push(format!(
                "### Task {} ({label})\n[SUBAGENT_ERROR] {err}",
                idx + 1
            )),
        }
    }
    parts.join("\n\n")
}

/// Parsed arguments for the single `subagent` tool.
#[derive(Debug, Clone)]
pub struct SubagentArgs {
    pub goal: String,
    pub agent: Option<String>,
    pub budget_turns: Option<u32>,
    pub scope_paths: Vec<String>,
}

/// Parse `subagent` tool arguments. Rejects empty goals so a confused model
/// cannot burn a child budget on nothing.
pub fn parse_subagent_args(args: &serde_json::Value) -> Result<SubagentArgs, String> {
    let goal = args
        .get("goal")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing required parameter `goal` (non-empty string)".to_string())?;
    let agent = args
        .get("agent")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let budget_turns = args
        .get("budget_turns")
        .and_then(|v| v.as_u64())
        .map(|n| (n.min(u64::from(u32::MAX)) as u32).clamp(1, SUBAGENT_BUDGET_TURNS));
    let scope_paths = args
        .get("scope_paths")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect::<Vec<_>>()
        })
        .map(|raw| normalize_scope_paths(&raw))
        .unwrap_or_default();
    Ok(SubagentArgs {
        goal: goal.to_string(),
        agent,
        budget_turns,
        scope_paths,
    })
}

/// Parse arguments for the parallel `subagents` batch tool.
pub fn parse_subagent_batch_args(args: &serde_json::Value) -> Result<Vec<SubagentArgs>, String> {
    let tasks = args
        .get("tasks")
        .and_then(|v| v.as_array())
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| "Missing required parameter `tasks` (non-empty array)".to_string())?;
    if tasks.len() > MAX_CONCURRENT_SUBAGENTS * 2 {
        return Err(format!(
            "Too many subagent tasks ({}); max {} per batch",
            tasks.len(),
            MAX_CONCURRENT_SUBAGENTS * 2
        ));
    }
    let mut parsed = Vec::with_capacity(tasks.len());
    for (idx, item) in tasks.iter().enumerate() {
        parsed.push(
            parse_subagent_args(item)
                .map_err(|e| format!("Invalid tasks[{idx}]: {e}"))?,
        );
    }
    Ok(parsed)
}

fn format_profiles_for_description(profiles: &[AgentProfile]) -> String {
    let enabled: Vec<&AgentProfile> = profiles.iter().filter(|p| p.enabled).collect();
    if enabled.is_empty() {
        return "general (edit)".to_string();
    }
    enabled
        .iter()
        .map(|p| {
            let desc = if p.description.is_empty() {
                "custom agent"
            } else {
                p.description.as_str()
            };
            format!("- {} ({}): {}", p.name, p.mode.as_str(), desc)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// [`ToolSpec`] advertised to the parent model for single delegation.
pub fn subagent_tool_spec() -> ToolSpec {
    subagent_tool_spec_with_profiles(&builtin_profiles())
}

/// Profile-aware [`ToolSpec`] for single delegation (deterministically ordered).
pub fn subagent_tool_spec_with_profiles(profiles: &[AgentProfile]) -> ToolSpec {
    subagent_tool_spec_with_profiles_and_limit(profiles, MAX_CONCURRENT_SUBAGENTS)
}

/// Single-delegation spec advertising the configured global concurrency cap.
pub fn subagent_tool_spec_with_profiles_and_limit(
    profiles: &[AgentProfile],
    max_concurrent: usize,
) -> ToolSpec {
    let list = format_profiles_for_description(profiles);
    let names: Vec<&str> = profiles
        .iter()
        .filter(|p| p.enabled)
        .map(|p| p.name.as_str())
        .collect();
    let max_concurrent = max_concurrent.clamp(1, crate::config::MAX_ORCHESTRATION_CONCURRENCY);
    ToolSpec {
        name: SUBAGENT_TOOL_NAME.to_string(),
        description: Some(format!(
            "Delegate a self-contained subtask to a named child agent with a fresh context. \
             The child returns a compact summary only; nested delegation is disabled; up to \
             {max_concurrent} child agents may run concurrently.\n\
             Available profiles:\n{list}"
        )),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "goal": {
                    "type": "string",
                    "description": "Self-contained goal for the child, e.g. 'research auth flow and cite files'"
                },
                "agent": {
                    "type": "string",
                    "description": format!("Agent profile name (default 'general'). Available: {}", names.join(", "))
                },
                "budget_turns": {
                    "type": "integer",
                    "description": "Child turn budget, 1-10 (defaults to profile max_turns)",
                    "minimum": 1,
                    "maximum": 10
                },
                "scope_paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Optional relative file/dir paths an edit agent is restricted to (enables conflict-safe parallelism)"
                }
            },
            "required": ["goal"]
        }),
    }
}

/// Profile-aware [`ToolSpec`] for dynamic parallel fan-out delegation.
pub fn subagents_batch_tool_spec_with_profiles(profiles: &[AgentProfile]) -> ToolSpec {
    subagents_batch_tool_spec_with_profiles_and_limit(profiles, MAX_CONCURRENT_SUBAGENTS)
}

/// Batch-delegation spec advertising the configured global concurrency cap.
pub fn subagents_batch_tool_spec_with_profiles_and_limit(
    profiles: &[AgentProfile],
    max_concurrent: usize,
) -> ToolSpec {
    let list = format_profiles_for_description(profiles);
    let names: Vec<&str> = profiles
        .iter()
        .filter(|p| p.enabled)
        .map(|p| p.name.as_str())
        .collect();
    let max_concurrent = max_concurrent.clamp(1, crate::config::MAX_ORCHESTRATION_CONCURRENCY);
    ToolSpec {
        name: SUBAGENTS_BATCH_TOOL_NAME.to_string(),
        description: Some(format!(
            "Delegate multiple independent subtasks in one batch. Read-only agents and edit agents \
             with non-overlapping `scope_paths` run concurrently (up to {max_concurrent} \
             at a time); overlapping or unscoped edit tasks serialize safely. Returns one compact \
             summary per task in input order.\n\
             Available profiles:\n{list}"
        )),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "tasks": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_CONCURRENT_SUBAGENTS * 2,
                    "items": {
                        "type": "object",
                        "properties": {
                            "goal": {
                                "type": "string",
                                "description": "Self-contained goal for this child agent"
                            },
                            "agent": {
                                "type": "string",
                                "description": format!("Profile name (default 'general'). Available: {}", names.join(", "))
                            },
                            "budget_turns": {
                                "type": "integer",
                                "minimum": 1,
                                "maximum": 10
                            },
                            "scope_paths": {
                                "type": "array",
                                "items": { "type": "string" },
                                "description": "Optional relative file/dir paths this edit agent may modify"
                            }
                        },
                        "required": ["goal"]
                    }
                }
            },
            "required": ["tasks"]
        }),
    }
}

/// Zero-token deterministic classifier for automatic Swarm routing.
///
/// Keeps short prompts, questions, and quick follow-ups on the fast
/// single-agent path, while automatically escalating multi-part requests
/// (research + build, multi-file edits, cross-area audits, task lists) into
/// active Swarm mode (`Plan → Parallel Fan-Out → Synthesize`).
pub fn should_auto_swarm(prompt: &str) -> bool {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    let words: Vec<&str> = trimmed.split_whitespace().collect();

    // Explicit delegation keywords always escalate.
    if lower.contains("subagent")
        || lower.contains("swarm")
        || lower.contains("in parallel")
        || lower.contains("parallelize")
    {
        return true;
    }

    // Short prompts / simple follow-ups stay fast on the single-agent loop.
    if words.len() < 6 || trimmed.len() < 36 {
        return false;
    }

    let is_short_followup = words.len() <= 16
        && [
            "make it",
            "change it",
            "fix it",
            "fix this",
            "fix that",
            "update it",
            "update that",
            "explain ",
            "why ",
            "what is ",
            "how does ",
            "continue",
            "try again",
            "retry",
            "looks good",
        ]
        .iter()
        .any(|p| lower.starts_with(p));
    if is_short_followup {
        return false;
    }

    // Structured multi-item lists (2+ numbered or bulleted items).
    let list_items = trimmed
        .lines()
        .filter(|line| {
            let l = line.trim_start();
            l.starts_with("- ")
                || l.starts_with("* ")
                || (l.len() >= 3
                    && l.as_bytes()[0].is_ascii_digit()
                    && (l.as_bytes()[1] == b'.' || l.as_bytes()[1] == b')'))
        })
        .count();
    if list_items >= 2 && trimmed.len() >= 50 {
        return true;
    }

    // Distinct file references with common source/doc extensions.
    let file_exts = [
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".css", ".html", ".htm", ".md", ".toml", ".json",
        ".py", ".go", ".svg",
    ];
    let mut distinct_files: HashSet<String> = HashSet::new();
    for tok in &words {
        let cleaned = tok
            .trim_matches(|c: char| matches!(c, ',' | '.' | ':' | ';' | '(' | ')' | '[' | ']' | '"' | '\'' | '`'))
            .to_ascii_lowercase();
        if file_exts.iter().any(|ext| cleaned.ends_with(ext) && cleaned.len() > ext.len()) {
            distinct_files.insert(cleaned);
        }
    }
    if distinct_files.len() >= 2 {
        return true;
    }

    // Multiple distinct workstream verbs connected across a request.
    let action_verbs = [
        "research",
        "investigate",
        "audit",
        "review",
        "analyze",
        "analyse",
        "inspect",
        "compare",
        "build",
        "create",
        "implement",
        "write",
        "design",
        "refactor",
        "migrate",
        "split",
        "test",
        "verify",
        "summarize",
        "summarise",
        "document",
    ];
    let verb_hits: usize = action_verbs
        .iter()
        .filter(|v| {
            lower
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|tok| tok == **v)
        })
        .count();
    let has_multi_clause = lower.contains(" and ")
        || lower.contains(" then ")
        || lower.contains(" plus ")
        || lower.contains(" also ")
        || lower.contains(',');

    // Cross-layer mentions (backend + frontend + docs) also signal multi-part work.
    let layers = ["backend", "frontend", "docs", "readme", "config", "settings", "database", "api", "ui"]
        .iter()
        .filter(|k| {
            lower
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(|tok| tok == **k)
        })
        .count();

    if trimmed.len() >= 48 && ((verb_hits >= 2 && has_multi_clause) || (verb_hits >= 1 && layers >= 2)) {
        return true;
    }

    false
}

/// Parse arguments for active Swarm mode's `plan_tasks` tool, returning
/// `(tasks, optional_shared_contract)`.
pub fn parse_plan_tasks_args(
    args: &serde_json::Value,
) -> Result<(Vec<SubagentArgs>, Option<String>), String> {
    let tasks = parse_subagent_batch_args(args)?;
    let contract = args
        .get("contract")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    Ok((tasks, contract))
}

/// Profile-aware [`ToolSpec`] for active Swarm mode's planning step.
/// Offered as the *only* tool during planning so even smaller/free models
/// reliably decompose a request into parallel subtasks before execution.
pub fn plan_tasks_tool_spec_with_profiles(profiles: &[AgentProfile]) -> ToolSpec {
    plan_tasks_tool_spec_with_profiles_and_limit(profiles, MAX_CONCURRENT_SUBAGENTS)
}

/// Swarm planner spec advertising the configured global concurrency cap.
pub fn plan_tasks_tool_spec_with_profiles_and_limit(
    profiles: &[AgentProfile],
    max_concurrent: usize,
) -> ToolSpec {
    let max_concurrent = max_concurrent.clamp(1, crate::config::MAX_ORCHESTRATION_CONCURRENCY);
    let base = subagents_batch_tool_spec_with_profiles_and_limit(profiles, max_concurrent);
    let list = format_profiles_for_description(profiles);
    let mut params = base.parameters;
    if let Some(props) = params.get_mut("properties").and_then(|p| p.as_object_mut()) {
        props.insert(
            "contract".to_string(),
            serde_json::json!({
                "type": "string",
                "description": "Shared interface contract injected into every coder worker: exact filenames, DOM IDs, CSS classes, exported function names, and argument signatures so parallel files wire together cleanly on the first try."
            }),
        );
    }
    ToolSpec {
        name: PLAN_TASKS_TOOL_NAME.to_string(),
        description: Some(format!(
            "Decompose the user's request into 1-{} independent subtasks that will be executed in \
             parallel immediately by the orchestrator. Always include `contract` when multiple \
             `coder` workers edit related files. Use `researcher`/`reviewer` for read-only work \
             and `coder` with non-overlapping `scope_paths` for edits.\n\
             Available profiles:\n{list}",
            MAX_CONCURRENT_SUBAGENTS * 2
        )),
        parameters: params,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_is_clamped() {
        assert_eq!(SubagentTask::new("r", 0).budget_turns, 1);
        assert_eq!(
            SubagentTask::new("r", 99).budget_turns,
            SUBAGENT_BUDGET_TURNS
        );
    }

    #[test]
    fn summary_carries_goal_and_findings() {
        let task = SubagentTask::new("research X", 5);
        let summary = render_subagent_summary(&task, "found Y");
        assert!(summary.contains("research X"));
        assert!(summary.contains("agent=general"));
        assert!(summary.contains("found Y"));
        assert!(summary.starts_with("[SUBAGENT"));
    }

    #[test]
    fn args_require_nonempty_goal_and_clamp_budget() {
        let args = parse_subagent_args(&serde_json::json!({"goal": "  do X  "})).unwrap();
        assert_eq!(args.goal, "do X");
        assert_eq!(args.budget_turns, None);
        assert!(args.agent.is_none());

        let args = parse_subagent_args(
            &serde_json::json!({"goal": "do X", "agent": "researcher", "budget_turns": 99, "scope_paths": ["./src\\auth/"]}),
        )
        .unwrap();
        assert_eq!(args.agent.as_deref(), Some("researcher"));
        assert_eq!(args.budget_turns, Some(SUBAGENT_BUDGET_TURNS));
        assert_eq!(args.scope_paths, vec!["src/auth"]);

        let args =
            parse_subagent_args(&serde_json::json!({"goal": "do X", "budget_turns": 0})).unwrap();
        assert_eq!(args.budget_turns, Some(1));

        assert!(parse_subagent_args(&serde_json::json!({})).is_err());
        assert!(parse_subagent_args(&serde_json::json!({"goal": "   "})).is_err());
    }

    #[test]
    fn parse_profile_frontmatter_and_read_only_safety() {
        let md = r#"---
name: auditor
description: "Security auditor"
mode: read_only
tools: [read_file, write_to_file, grep, run_terminal_cmd]
disallowed_tools:
  - web_fetch
model: claude-sonnet-4
max_turns: 42
---
Inspect code for vulnerabilities.
"#;
        let p = parse_agent_profile_md(md, "fallback", "local", None).unwrap();
        assert_eq!(p.name, "auditor");
        assert_eq!(p.description, "Security auditor");
        assert_eq!(p.mode, AgentMode::ReadOnly);
        // write_to_file & run_terminal_cmd must be stripped in read_only mode!
        assert_eq!(p.tools, vec!["read_file", "grep"]);
        assert_eq!(p.disallowed_tools, vec!["web_fetch"]);
        assert_eq!(p.model.as_deref(), Some("claude-sonnet-4"));
        assert_eq!(p.max_turns, SUBAGENT_BUDGET_TURNS);

        let filter = ToolFilter::from_profile(&p);
        assert!(filter.is_allowed("read_file"));
        assert!(filter.is_allowed("grep"));
        assert!(!filter.is_allowed("write_to_file"));
        assert!(!filter.is_allowed("run_terminal_cmd"));
        assert!(!filter.is_allowed("subagent"));
        assert!(!filter.is_allowed("subagents"));
    }

    #[test]
    fn load_profiles_respects_scope_precedence() {
        let tmp = std::env::temp_dir().join(format!(
            "maverick-agents-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let user_dir = tmp.join("app").join("agents");
        let ws_dir = tmp.join("repo").join("ws");
        let local_dir = ws_dir.join(".maverick").join("agents");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::create_dir_all(&local_dir).unwrap();

        std::fs::write(
            user_dir.join("researcher.md"),
            "---\nname: researcher\ndescription: user override\nmode: read_only\n---\nUser prompt",
        )
        .unwrap();
        std::fs::write(
            local_dir.join("researcher.md"),
            "---\nname: researcher\ndescription: local override\nmode: read_only\n---\nLocal prompt",
        )
        .unwrap();
        std::fs::write(
            local_dir.join("docs.md"),
            "---\nname: docs\ndescription: doc writer\nmode: edit\n---\nWrite docs.",
        )
        .unwrap();

        let loaded = load_agent_profiles(Some(&tmp.join("app")), Some(&ws_dir));
        let r = resolve_profile(&loaded, Some("researcher")).unwrap();
        assert_eq!(r.description, "local override");
        assert_eq!(r.scope, "local");
        assert!(resolve_profile(&loaded, Some("docs")).is_ok());
        assert!(resolve_profile(&loaded, Some("nonexistent")).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scope_conflict_detection_and_runtime_guard() {
        assert!(!edit_scopes_conflict(
            &["src/auth".into()],
            &["src/billing".into()]
        ));
        assert!(edit_scopes_conflict(
            &["src/auth".into()],
            &["src/auth/jwt.rs".into()]
        ));
        assert!(edit_scopes_conflict(&[], &["src/auth".into()]));

        let ws = Path::new("/repo");
        assert!(
            enforce_subagent_scope_paths(
                "write_to_file",
                &serde_json::json!({"path": "src/auth/mod.rs"}),
                ws,
                &["src/auth".into()]
            )
            .is_ok()
        );
        assert!(
            enforce_subagent_scope_paths(
                "write_to_file",
                &serde_json::json!({"path": "src/billing/mod.rs"}),
                ws,
                &["src/auth".into()]
            )
            .is_err()
        );
        assert!(
            enforce_subagent_scope_paths(
                "write_to_file",
                &serde_json::json!({"path": "src/auth/../../etc/passwd"}),
                ws,
                &["src/auth".into()]
            )
            .is_err()
        );
    }

    #[test]
    fn batch_args_validate_nonempty_and_items() {
        assert!(parse_subagent_batch_args(&serde_json::json!({"tasks": []})).is_err());
        assert!(parse_subagent_batch_args(&serde_json::json!({})).is_err());
        let ok = parse_subagent_batch_args(&serde_json::json!({
            "tasks": [
                {"goal": "read A", "agent": "researcher"},
                {"goal": "edit B", "agent": "coder", "scope_paths": ["src/b"]}
            ]
        }))
        .unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(ok[0].agent.as_deref(), Some("researcher"));
        assert_eq!(ok[1].scope_paths, vec!["src/b"]);
    }

    #[test]
    fn spec_shape_matches_contract() {
        let spec = subagent_tool_spec();
        assert_eq!(spec.name, SUBAGENT_TOOL_NAME);
        assert!(
            spec.description
                .as_deref()
                .unwrap_or_default()
                .contains("Delegate")
        );
        let batch = subagents_batch_tool_spec_with_profiles(&builtin_profiles());
        assert_eq!(batch.name, SUBAGENTS_BATCH_TOOL_NAME);
    }

    #[test]
    fn auto_swarm_classifier_routes_correctly() {
        // Simple chats / follow-ups MUST skip the planner.
        assert!(!should_auto_swarm("hi"));
        assert!(!should_auto_swarm("make the car red"));
        assert!(!should_auto_swarm("fix this typo please"));
        assert!(!should_auto_swarm("explain step 2 again"));
        assert!(!should_auto_swarm("why did that fail?"));
        assert!(!should_auto_swarm("continue"));
        assert!(!should_auto_swarm("what is the capital of France?"));

        // Multi-part / cross-layer / multi-file / explicit prompts auto-enter Swarm.
        assert!(should_auto_swarm(
            "Research the Blood programming language and build a playable 3D car racing game"
        ));
        assert!(should_auto_swarm(
            "Audit Maverick's backend config, UI settings panel, and README setup docs"
        ));
        assert!(should_auto_swarm(
            "Update src-tauri/src/agent_loop.rs and frontend/src/components/Chat.tsx to add timers"
        ));
        assert!(should_auto_swarm(
            "Do these:\n1. Research Blood lang\n2. Build index.html racing game"
        ));
        assert!(should_auto_swarm("use subagents to check this"));
    }

    #[test]
    fn orchestration_overrides_apply_and_disable_profiles() {
        use crate::config::{AgentOverride, OrchestrationConfig};
        use std::collections::HashMap;

        let mut agents = HashMap::new();
        agents.insert(
            "Researcher".to_string(),
            AgentOverride {
                model: Some("claude-haiku".into()),
                reasoning_effort: Some("HIGH".into()),
                max_turns: Some(3),
                max_tokens: Some(1500),
                max_concurrent: Some(2),
                enabled: Some(false),
            },
        );
        let mut profiles = builtin_profiles();
        apply_orchestration(
            &mut profiles,
            &OrchestrationConfig {
                max_concurrent_subagents: 2,
                agents,
            },
        );
        let r = profiles.iter().find(|p| p.name == "researcher").unwrap();
        assert_eq!(r.model.as_deref(), Some("claude-haiku"));
        assert_eq!(r.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(r.max_turns, 3);
        assert_eq!(r.max_tokens, Some(1500));
        assert_eq!(r.max_concurrent, Some(2));
        assert!(!r.enabled);
        assert!(resolve_profile(&profiles, Some("researcher")).is_err());

        let spec = subagent_tool_spec_with_profiles_and_limit(&profiles, 2);
        let desc = spec.description.unwrap_or_default();
        assert!(!desc.contains("- researcher"));
        assert!(desc.contains("up to 2 child agents"));

        let dto = AgentProfileDto::from(r);
        assert_eq!(dto.max_tokens, Some(1500));
        assert_eq!(dto.max_concurrent, Some(2));
        assert!(!dto.enabled);
    }

    #[test]
    fn parse_plan_tasks_extracts_shared_contract() {
        let (tasks, contract) = parse_plan_tasks_args(&serde_json::json!({
            "contract": "index.html exposes #game-container; scene.js exports init(container) and update()",
            "tasks": [
                {"goal": "Create index.html", "agent": "coder", "scope_paths": ["index.html"]},
                {"goal": "Create scene.js", "agent": "coder", "scope_paths": ["scene.js"]}
            ]
        }))
        .unwrap();
        assert_eq!(tasks.len(), 2);
        assert!(contract.unwrap().contains("#game-container"));
    }
}
