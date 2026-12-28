import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type {
  AgentOverride,
  AgentProfileDto,
  OrchestrationConfig,
  ProviderInfo,
  SubagentRunState,
} from '../types';
import { fmtTokens, fmtUsd } from './RunStatusBar';
import { ChevronIcon, PanelIcon } from './icons';

/** Mirrors `MAX_ORCHESTRATION_CONCURRENCY` / `SUBAGENT_BUDGET_TURNS` in Rust. */
const MAX_GLOBAL = 8;
const MAX_TURNS = 10;
const EFFORTS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'];
const FALLBACK_CONFIG: OrchestrationConfig = { max_concurrent_subagents: 4, agents: {} };

function fmtElapsed(ms: number): string {
  if (ms < 10_000) return `${(ms / 1000).toFixed(1)}s`;
  return `${(ms / 1000).toFixed(0)}s`;
}

function normalizeConfig(raw: unknown): OrchestrationConfig {
  const c = (raw && typeof raw === 'object' ? raw : {}) as Partial<OrchestrationConfig>;
  const concurrency = Number(c.max_concurrent_subagents);
  return {
    max_concurrent_subagents:
      Number.isFinite(concurrency) && concurrency > 0
        ? Math.min(MAX_GLOBAL, Math.max(1, Math.round(concurrency)))
        : FALLBACK_CONFIG.max_concurrent_subagents,
    agents: c.agents && typeof c.agents === 'object' ? c.agents : {},
  };
}

function cleanOverride(ov: AgentOverride): AgentOverride {
  const out: AgentOverride = {};
  if (typeof ov.model === 'string' && ov.model.trim()) out.model = ov.model.trim();
  if (typeof ov.reasoning_effort === 'string' && ov.reasoning_effort.trim()) {
    out.reasoning_effort = ov.reasoning_effort.trim().toLowerCase();
  }
  if (typeof ov.max_turns === 'number' && Number.isFinite(ov.max_turns)) {
    out.max_turns = Math.min(MAX_TURNS, Math.max(1, Math.floor(ov.max_turns)));
  }
  if (typeof ov.max_tokens === 'number' && Number.isFinite(ov.max_tokens)) {
    out.max_tokens = Math.max(1, Math.floor(ov.max_tokens));
  }
  if (typeof ov.max_concurrent === 'number' && Number.isFinite(ov.max_concurrent)) {
    out.max_concurrent = Math.min(MAX_GLOBAL, Math.max(1, Math.floor(ov.max_concurrent)));
  }
  if (typeof ov.enabled === 'boolean') out.enabled = ov.enabled;
  return out;
}

function parseOptionalInt(raw: string): number | undefined {
  if (raw.trim() === '') return undefined;
  const n = Number(raw);
  if (!Number.isFinite(n)) return undefined;
  return Math.max(1, Math.floor(n));
}

interface OrchestrationPanelProps {
  sessionId: string;
  runs: SubagentRunState[];
  providers: ProviderInfo[];
  onClose?: () => void;
}

/**
 * Right-dock subagent orchestration: global concurrency allocation, live run
 * token/cost telemetry, and per-agent limits (model, reasoning effort, max
 * turns, max tokens, max concurrency, enabled). Persists to config.toml.
 */
export default function OrchestrationPanel({
  sessionId,
  runs,
  providers,
  onClose,
}: OrchestrationPanelProps) {
  const [config, setConfig] = useState<OrchestrationConfig | null>(null);
  const configRef = useRef<OrchestrationConfig | null>(null);
  const [profiles, setProfiles] = useState<AgentProfileDto[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [savedAt, setSavedAt] = useState<number | null>(null);
  const [expanded, setExpanded] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());

  const saveTimer = useRef<number | null>(null);
  const editVersionRef = useRef(0);
  const sessionRef = useRef(sessionId);
  sessionRef.current = sessionId;

  const loadProfiles = useCallback(async (sid: string) => {
    try {
      const list = await invoke<AgentProfileDto[]>('list_agent_profiles', {
        session_id: sid || null,
      });
      setProfiles(Array.isArray(list) ? list : []);
    } catch (e) {
      setError(String(e));
    }
  }, []);

  const load = useCallback(async () => {
    setError(null);
    try {
      const [cfg] = await Promise.all([
        invoke<OrchestrationConfig>('get_orchestration_config'),
        loadProfiles(sessionRef.current),
      ]);
      const next = normalizeConfig(cfg);
      configRef.current = next;
      setConfig(next);
    } catch (e) {
      setError(String(e));
    }
  }, [loadProfiles]);

  useEffect(() => {
    void load();
  }, [load]);

  // Workspace-scoped profiles can change when the session/workspace changes.
  useEffect(() => {
    setExpanded(null);
    void loadProfiles(sessionId);
  }, [sessionId, loadProfiles]);

  useEffect(
    () => () => {
      if (saveTimer.current) window.clearTimeout(saveTimer.current);
    },
    [],
  );

  const runningRuns = useMemo(() => runs.filter(r => r.status === 'running'), [runs]);

  useEffect(() => {
    if (runningRuns.length === 0) return;
    const id = window.setInterval(() => setNow(Date.now()), 500);
    return () => window.clearInterval(id);
  }, [runningRuns.length]);

  const persist = (next: OrchestrationConfig) => {
    configRef.current = next;
    setConfig(next);
    setSaving(true);
    setError(null);
    const version = ++editVersionRef.current;
    if (saveTimer.current) window.clearTimeout(saveTimer.current);
    saveTimer.current = window.setTimeout(async () => {
      saveTimer.current = null;
      try {
        const saved = await invoke<OrchestrationConfig>('set_orchestration_config', {
          orchestration: next,
        });
        if (version === editVersionRef.current) {
          const normalized = normalizeConfig(saved);
          configRef.current = normalized;
          setConfig(normalized);
          setSaving(false);
          setSavedAt(Date.now());
        }
        void loadProfiles(sessionRef.current);
      } catch (e) {
        if (version === editVersionRef.current) {
          setSaving(false);
          setError(String(e));
        }
      }
    }, 420);
  };

  const setGlobalConcurrency = (n: number) => {
    const cur = configRef.current;
    if (!cur) return;
    const clamped = Math.min(MAX_GLOBAL, Math.max(1, Math.round(n)));
    if (clamped === cur.max_concurrent_subagents) return;
    persist({ ...cur, max_concurrent_subagents: clamped });
  };

  const patchAgent = (name: string, patch: Partial<AgentOverride>) => {
    const cur = configRef.current;
    if (!cur) return;
    const merged = cleanOverride({ ...(cur.agents[name] ?? {}), ...patch });
    const agents = { ...cur.agents };
    if (Object.keys(merged).length === 0) delete agents[name];
    else agents[name] = merged;
    persist({ ...cur, agents });
  };

  const resetAgent = (name: string) => {
    const cur = configRef.current;
    if (!cur || !(name in cur.agents)) return;
    const agents = { ...cur.agents };
    delete agents[name];
    persist({ ...cur, agents });
  };

  const modelOptions = useMemo(
    () => Array.from(new Set(providers.map(p => p.model).filter((m): m is string => !!m))),
    [providers],
  );

  const totals = useMemo(
    () => ({
      tokens: runs.reduce((sum, r) => sum + (r.totalTokens ?? 0), 0),
      cost: runs.reduce((sum, r) => sum + (r.costUsd ?? 0), 0),
      done: runs.filter(r => r.status === 'done').length,
      failed: runs.filter(r => r.status === 'failed').length,
    }),
    [runs],
  );

  // Active first, then failed, then done; newest first within each group.
  const sortedRuns = useMemo(() => {
    const rank = (r: SubagentRunState) =>
      r.status === 'running' ? 0 : r.status === 'failed' ? 1 : 2;
    return [...runs].sort((a, b) => rank(a) - rank(b) || b.startedAt - a.startedAt);
  }, [runs]);

  const globalLimit = config?.max_concurrent_subagents ?? FALLBACK_CONFIG.max_concurrent_subagents;

  return (
    <aside className="mv-orch-card liquid-glass" aria-label="Subagent orchestration">
      <div className="mv-orch-head">
        <div style={{ minWidth: 0 }}>
          <div style={{ fontWeight: 650, fontSize: '13.5px', letterSpacing: '-0.01em' }}>
            Orchestration
          </div>
          <div className="mono mv-orch-sub">
            {saving ? 'Saving…' : error ? 'Save failed' : savedAt ? 'Saved' : 'Subagent limits'}
          </div>
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: '2px' }}>
          <button
            type="button"
            className="btn-ghost btn-ico"
            onClick={() => void load()}
            aria-label="Reload orchestration settings"
            title="Reload"
            style={{ padding: '6px', color: 'var(--muted)' }}
          >
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round">
              <path d="M13.5 8a5.5 5.5 0 1 1-1.6-3.9" />
              <path d="M13.5 2.5v3h-3" />
            </svg>
          </button>
          {onClose && (
            <button
              type="button"
              className="btn-ghost btn-ico"
              onClick={onClose}
              aria-label="Close right dock"
              title="Close panel"
              style={{ padding: '6px', color: 'var(--muted)' }}
            >
              <PanelIcon size={15} />
            </button>
          )}
        </div>
      </div>

      <div className="mv-orch-scroll">
        {error && <div className="mv-orch-error mono">{error}</div>}
        {!config && !error && (
          <div className="mono" style={{ padding: '18px 4px', fontSize: '11px', color: 'var(--muted)' }}>
            Loading…
          </div>
        )}

        {config && (
          <>
            {/* ── Global capacity allocation ─────────────────────────── */}
            <div className="mv-orch-panel">
              <div className="mv-orch-panel-head">
                <span className="mv-orch-label">Concurrent subagents</span>
                <span className="mono mv-orch-dim">
                  {runningRuns.length}/{globalLimit} active
                </span>
              </div>
              <div className="mv-orch-alloc">
                <div className="mv-orch-stepper">
                  <button
                    type="button"
                    onClick={() => setGlobalConcurrency(globalLimit - 1)}
                    disabled={globalLimit <= 1}
                    aria-label="Decrease concurrent subagents"
                  >
                    −
                  </button>
                  <span className="mono mv-orch-stepper-val">{globalLimit}</span>
                  <button
                    type="button"
                    onClick={() => setGlobalConcurrency(globalLimit + 1)}
                    disabled={globalLimit >= MAX_GLOBAL}
                    aria-label="Increase concurrent subagents"
                  >
                    +
                  </button>
                </div>
                <div className="mv-orch-slots" aria-hidden="true">
                  {Array.from({ length: globalLimit }).map((_, i) => (
                    <span
                      key={i}
                      className="mv-orch-slot"
                      data-on={i < runningRuns.length ? 'true' : undefined}
                    />
                  ))}
                </div>
              </div>
              <div className="mv-orch-hint">
                Global cap for parallel child agents (1–{MAX_GLOBAL}). Per-agent caps below are further bounded by this.
              </div>
            </div>

            {/* ── Session usage summary ──────────────────────────────── */}
            <div className="mv-orch-stats" aria-label="Subagent usage in this session">
              <div className="mv-orch-stat">
                <span className="mv-orch-stat-k mono">Tokens</span>
                <span className="mv-orch-stat-v mono">{fmtTokens(totals.tokens)}</span>
              </div>
              <div className="mv-orch-stat">
                <span className="mv-orch-stat-k mono">Cost</span>
                <span className="mv-orch-stat-v mono">{fmtUsd(totals.cost)}</span>
              </div>
              <div className="mv-orch-stat">
                <span className="mv-orch-stat-k mono">Runs</span>
                <span className="mv-orch-stat-v mono">
                  {runs.length}
                  {totals.failed > 0 ? ` · ${totals.failed}✕` : ''}
                </span>
              </div>
            </div>

            {/* ── Live / recent runs ─────────────────────────────────── */}
            <div className="mv-orch-section">
              <div className="mv-orch-section-title">
                <span>Runs</span>
                <span className="mono mv-orch-dim">
                  {runningRuns.length > 0 ? `${runningRuns.length} running` : 'session'}
                </span>
              </div>
              {sortedRuns.length === 0 ? (
                <div className="mv-orch-empty mono">No subagent runs in this session yet.</div>
              ) : (
                <div className="mv-orch-runs">
                  {sortedRuns.map(run => {
                    const profile = profiles.find(p => p.name.toLowerCase() === run.agent.toLowerCase());
                    const tokenCap = profile?.max_tokens ?? null;
                    const tokens = run.totalTokens ?? 0;
                    const elapsed =
                      run.durationMs ?? Math.max(0, now - run.startedAt);
                    const budget = Math.max(1, run.budgetTurns);
                    const turnsPct = Math.min(100, (run.turnsUsed / budget) * 100);
                    const tokenPct =
                      tokenCap && tokenCap > 0 ? Math.min(100, (tokens / tokenCap) * 100) : null;
                    return (
                      <div key={run.id} className="mv-orch-run" data-status={run.status}>
                        <div className="mv-orch-run-top">
                          <span className="mv-orch-run-dot" data-status={run.status} />
                          <span className="mv-orch-run-agent mono">{run.agent}</span>
                          <span className="mono mv-orch-run-status" data-status={run.status}>
                            {run.status}
                          </span>
                          <span className="mono mv-orch-run-time">{fmtElapsed(elapsed)}</span>
                        </div>
                        <div className="mv-orch-run-goal" title={run.goal}>
                          {run.goal}
                        </div>
                        {run.status === 'failed' && run.error && (
                          <div className="mv-orch-run-error mono" title={run.error}>
                            {run.error}
                          </div>
                        )}
                        {run.status === 'done' && run.summary && (
                          <div className="mv-orch-run-summary" title={run.summary}>
                            {run.summary}
                          </div>
                        )}
                        <div className="mv-orch-run-bar">
                          <span style={{ width: `${turnsPct}%` }} />
                        </div>
                        <div className="mv-orch-run-meta mono">
                          <span>
                            t{run.turnsUsed}/{run.budgetTurns}
                          </span>
                          <span>
                            {fmtTokens(tokens)}
                            {tokenCap ? ` / ${fmtTokens(tokenCap)} tok` : ' tok'}
                          </span>
                          {typeof run.costUsd === 'number' && run.costUsd > 0 && (
                            <span>{fmtUsd(run.costUsd)}</span>
                          )}
                        </div>
                        {tokenPct != null && (
                          <div className="mv-orch-run-bar mv-orch-run-bar--tokens" title="Token cap used">
                            <span style={{ width: `${tokenPct}%` }} />
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {/* ── Per-agent limits & model selection ─────────────────── */}
            <div className="mv-orch-section">
              <div className="mv-orch-section-title">
                <span>Agents</span>
                <span className="mono mv-orch-dim">{profiles.length} profiles</span>
              </div>
              {profiles.length === 0 && (
                <div className="mv-orch-empty mono">No agent profiles found.</div>
              )}
              <div className="mv-orch-agents">
                {profiles.map(p => {
                  const ov: AgentOverride = config.agents[p.name] ?? {};
                  const hasOv = Object.keys(ov).length > 0;
                  const enabled = ov.enabled ?? p.enabled ?? true;
                  const isOpen = expanded === p.name;
                  const effModel = ov.model ?? p.model ?? null;
                  const effEffort = ov.reasoning_effort ?? p.reasoning_effort ?? null;
                  const effTurns = ov.max_turns ?? p.max_turns;
                  const effTokens = ov.max_tokens ?? p.max_tokens ?? null;
                  const effConc = ov.max_concurrent ?? p.max_concurrent ?? null;
                  const models =
                    ov.model && !modelOptions.includes(ov.model)
                      ? [ov.model, ...modelOptions]
                      : modelOptions;
                  const effortValue = ov.reasoning_effort ?? '';
                  const effortChoices =
                    p.reasoning_effort && !EFFORTS.includes(p.reasoning_effort)
                      ? [p.reasoning_effort, ...EFFORTS]
                      : EFFORTS;
                  return (
                    <div
                      key={`${p.scope}-${p.name}`}
                      className={`mv-orch-agent${enabled ? '' : ' mv-orch-agent--off'}`}
                    >
                      <div className="mv-orch-agent-head">
                        <button
                          type="button"
                          className="mv-orch-agent-toggle"
                          onClick={() => setExpanded(isOpen ? null : p.name)}
                          aria-expanded={isOpen}
                        >
                          <ChevronIcon
                            size={11}
                            className={`mv-orch-chev${isOpen ? ' mv-orch-chev--open' : ''}`}
                          />
                          <span className="mv-orch-agent-name">{p.name}</span>
                          <span className="mono mv-orch-badge">{p.mode === 'read_only' ? 'read' : 'edit'}</span>
                          {hasOv && <span className="mono mv-orch-badge mv-orch-badge--custom">custom</span>}
                        </button>
                        <label
                          className="mv-orch-switch"
                          title={enabled ? 'Disable this agent' : 'Enable this agent'}
                        >
                          <input
                            type="checkbox"
                            checked={enabled}
                            onChange={e =>
                              patchAgent(p.name, { enabled: e.target.checked ? undefined : false })
                            }
                          />
                          <span className="mv-orch-switch-track" aria-hidden="true">
                            <span className="mv-orch-switch-knob" />
                          </span>
                        </label>
                      </div>
                      <button
                        type="button"
                        className="mv-orch-agent-summary mono"
                        onClick={() => setExpanded(isOpen ? null : p.name)}
                        title={`${effModel ?? 'inherit model'} · ${effEffort ?? 'inherit effort'} · ${effTurns} turns · ${effTokens ? `${effTokens} token cap` : 'no token cap'} · ${effConc ? `${effConc} concurrent` : 'global concurrency'}`}
                      >
                        {effModel ?? 'inherit'} · {effEffort ?? 'inherit'} · {effTurns}t ·{' '}
                        {effTokens ? `${fmtTokens(effTokens)} tok` : 'uncapped'} ·{' '}
                        {effConc ? `${effConc} conc` : 'global conc'}
                      </button>

                      {isOpen && (
                        <div className="mv-orch-agent-body">
                          <label className="mv-orch-field">
                            <span className="mono">Model</span>
                            <select
                              className="mv-orch-input mono"
                              value={ov.model ?? ''}
                              onChange={e => patchAgent(p.name, { model: e.target.value })}
                            >
                              <option value="">Inherit default</option>
                              {models.map(m => (
                                <option key={m} value={m}>
                                  {m}
                                </option>
                              ))}
                            </select>
                          </label>
                          <label className="mv-orch-field">
                            <span className="mono">Reasoning</span>
                            <select
                              className="mv-orch-input mono"
                              value={effortValue}
                              onChange={e =>
                                patchAgent(p.name, {
                                  reasoning_effort: e.target.value || undefined,
                                })
                              }
                            >
                              <option value="">Inherit default</option>
                              {effortChoices.map(e => (
                                <option key={e} value={e}>
                                  {e}
                                </option>
                              ))}
                            </select>
                          </label>
                          <label className="mv-orch-field">
                            <span className="mono">Max turns</span>
                            <input
                              type="number"
                              className="mv-orch-input mono"
                              min={1}
                              max={MAX_TURNS}
                              step={1}
                              value={ov.max_turns ?? ''}
                              placeholder={String(p.max_turns)}
                              onChange={e =>
                                patchAgent(p.name, { max_turns: parseOptionalInt(e.target.value) })
                              }
                            />
                          </label>
                          <label className="mv-orch-field">
                            <span className="mono">Max tokens</span>
                            <input
                              type="number"
                              className="mv-orch-input mono"
                              min={1}
                              step={1000}
                              value={ov.max_tokens ?? ''}
                              placeholder="uncapped"
                              onChange={e =>
                                patchAgent(p.name, { max_tokens: parseOptionalInt(e.target.value) })
                              }
                            />
                          </label>
                          <label className="mv-orch-field">
                            <span className="mono">Max parallel</span>
                            <input
                              type="number"
                              className="mv-orch-input mono"
                              min={1}
                              max={MAX_GLOBAL}
                              step={1}
                              value={ov.max_concurrent ?? ''}
                              placeholder={`global ${globalLimit}`}
                              onChange={e =>
                                patchAgent(p.name, {
                                  max_concurrent: parseOptionalInt(e.target.value),
                                })
                              }
                            />
                          </label>
                          <div className="mv-orch-agent-foot">
                            <span className="mono mv-orch-hint">
                              Applies to new subagent runs.
                            </span>
                            {hasOv && (
                              <button
                                type="button"
                                className="btn-ghost mv-orch-reset"
                                onClick={() => resetAgent(p.name)}
                              >
                                Reset
                              </button>
                            )}
                          </div>
                        </div>
                      )}
                    </div>
                  );
                })}
              </div>
            </div>
          </>
        )}
      </div>
    </aside>
  );
}
