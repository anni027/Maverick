import React, { useEffect, useState } from 'react';
import type { SubagentRunState } from '../types';
import { fmtTokens, fmtUsd } from './RunStatusBar';
import './SubagentCard.css';

interface SubagentCardProps {
  run: SubagentRunState;
}

function fmtElapsed(ms: number): string {
  if (ms < 10_000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(1)} s`;
}

export const SubagentCard: React.FC<SubagentCardProps> = ({ run }) => {
  // Expand automatically while running or on failure; collapse cleanly when done.
  const [expanded, setExpanded] = useState(run.status !== 'done');
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    if (run.status !== 'running') return;
    const id = window.setInterval(() => setNow(Date.now()), 250);
    return () => window.clearInterval(id);
  }, [run.status]);

  useEffect(() => {
    if (run.status === 'done') setExpanded(false);
    if (run.status === 'failed') setExpanded(true);
  }, [run.status]);

  const elapsedMs = run.durationMs ?? Math.max(0, now - run.startedAt);
  const statusLabel =
    run.status === 'running' ? 'running' : run.status === 'done' ? 'done' : 'failed';
  const modeLabel = run.mode === 'read_only' ? 'read-only' : 'edit';

  return (
    <div className="mv-subagent-card" data-status={run.status}>
      <button
        type="button"
        className="mv-subagent-head"
        onClick={() => setExpanded(v => !v)}
        aria-expanded={expanded}
      >
        <div className="mv-subagent-row">
          <span className="mv-subagent-role mono">{run.agent}</span>
          <span className="mv-subagent-mode mono">{modeLabel}</span>
          <span className="mv-subagent-status mono">{statusLabel}</span>
        </div>
        <div className="mv-subagent-goal" title={run.goal}>
          {run.goal}
        </div>
        <div className="mv-subagent-meta mono">
          <span>
            {Math.min(run.turnsUsed, run.budgetTurns)}/{run.budgetTurns} turns
            {run.turnsUsed > run.budgetTurns ? ' (wrap-up)' : ''}
          </span>
          <span>{fmtElapsed(elapsedMs)}</span>
          {typeof run.totalTokens === 'number' && run.totalTokens > 0 && (
            <span>{fmtTokens(run.totalTokens)} tok</span>
          )}
          {typeof run.costUsd === 'number' && run.costUsd > 0 && (
            <span>{fmtUsd(run.costUsd)}</span>
          )}
          <span className="mv-subagent-toggle">{expanded ? 'hide' : 'details'}</span>
        </div>
      </button>

      {expanded && (
        <div className="mv-subagent-body">
          {run.status === 'failed' && run.error && (
            <div className="mv-subagent-error mono">{run.error}</div>
          )}
          {run.status === 'done' && run.summary && (
            <div className="mv-subagent-summary">{run.summary}</div>
          )}
          {run.logs.length > 0 && (
            <div className="mv-subagent-logs mono">
              {run.logs.slice(-12).map((entry, idx) => (
                <div key={`${run.id}-${idx}`} className="mv-subagent-log" data-kind={entry.kind}>
                  <span className="mv-subagent-log-label">
                    {entry.kind === 'thinking'
                      ? `t${entry.turn}`
                      : entry.kind === 'tool_start'
                        ? `> ${entry.label}`
                        : `< ${entry.label}`}
                  </span>
                  <span className="mv-subagent-log-detail" title={entry.detail}>
                    {entry.detail}
                  </span>
                </div>
              ))}
            </div>
          )}
          {run.logs.length === 0 && run.status === 'running' && (
            <div className="mv-subagent-log mono">Waiting for child turn…</div>
          )}
        </div>
      )}
    </div>
  );
};

interface SubagentGroupProps {
  runs: SubagentRunState[];
}

export const SubagentGroup: React.FC<SubagentGroupProps> = ({ runs }) => {
  if (runs.length === 0) return null;
  const activeCount = runs.filter(r => r.status === 'running').length;
  const doneCount = runs.filter(r => r.status === 'done').length;
  const failedCount = runs.filter(r => r.status === 'failed').length;
  const totalCost = runs.reduce((sum, r) => sum + (r.costUsd ?? 0), 0);

  return (
    <div className="mv-subagent-group" role="region" aria-label="Subagent runs">
      <div className="mv-subagent-group-header mono">
        <span>
          {runs.length === 1 ? 'Subagent' : `${runs.length} subagents`}
        </span>
        {activeCount > 0 && <span>· {activeCount} running</span>}
        {doneCount > 0 && <span>· {doneCount} done</span>}
        {failedCount > 0 && <span>· {failedCount} failed</span>}
        {totalCost > 0 && <span>· {fmtUsd(totalCost)}</span>}
      </div>
      <div className="mv-subagent-grid">
        {runs.map(run => (
          <SubagentCard key={run.id} run={run} />
        ))}
      </div>
    </div>
  );
};

export default SubagentGroup;

