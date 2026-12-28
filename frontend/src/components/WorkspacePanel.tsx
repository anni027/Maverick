import { useCallback, useEffect, useMemo, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
import type { AgentFileEvent } from '../types';
import { clearAgentFiles, getAgentFiles, subscribeAgentFiles } from '../agentFiles';
import { ChevronIcon, FileIcon, FolderIcon, PanelIcon } from './icons';

export interface WorkspaceEntry {
  path: string;
  name: string;
  is_dir: boolean;
  size?: number | null;
}

interface WorkspacePanelProps {
  sessionId: string;
  onClose: () => void;
  docked?: boolean;
}

const PREVIEWABLE = /\.(html?|htm|svg|md|markdown)$/i;

function fmtBytes(n?: number | null): string {
  if (n == null) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

function normPath(p: string): string {
  return p.replace(/\\/g, '/');
}

function baseName(p: string): string {
  const parts = normPath(p).replace(/\/+$/, '').split('/');
  return parts[parts.length - 1] || p;
}

function relativeTo(root: string, p: string): string {
  const n = normPath(p);
  const r = normPath(root).replace(/\/+$/, '');
  if (r && n.toLowerCase().startsWith(r.toLowerCase() + '/')) {
    return n.slice(r.length + 1);
  }
  return n;
}

/// Right-hand workspace panel: editable workspace URL/path, recents, a
/// navigable file tree, and files created by the agent or subagents.
export default function WorkspacePanel({ sessionId, onClose, docked = false }: WorkspacePanelProps) {
  const [root, setRoot] = useState('');
  const [cwd, setCwd] = useState('');
  const [entries, setEntries] = useState<WorkspaceEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [choosing, setChoosing] = useState(false);
  const [applying, setApplying] = useState(false);
  const [input, setInput] = useState('');
  const [recents, setRecents] = useState<string[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [agentFiles, setAgentFiles] = useState<AgentFileEvent[]>(() => getAgentFiles(sessionId));

  const load = useCallback(async (path: string) => {
    setLoading(true);
    setError(null);
    try {
      const list = await invoke<WorkspaceEntry[]>('list_workspace_files', {
        path,
        session_id: sessionId || null,
      });
      // Directories first, then files, alphabetical.
      list.sort((a, b) => (a.is_dir === b.is_dir ? a.name.localeCompare(b.name) : a.is_dir ? -1 : 1));
      setEntries(list);
      setCwd(path);
    } catch (e) {
      setError(String(e));
      setEntries([]);
    } finally {
      setLoading(false);
    }
  }, [sessionId]);

  const loadRecents = useCallback(async () => {
    try {
      const list = await invoke<string[]>('list_recent_workspaces');
      setRecents(Array.isArray(list) ? list : []);
    } catch {
      setRecents([]);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    void loadRecents();
    (async () => {
      try {
        const info = await invoke<{ path: string; is_default: boolean }>('get_session_workspace', {
          session_id: sessionId,
        });
        if (!cancelled) setRoot(info.path);
      } catch {
        /* root is informational only */
      }
      if (!cancelled) void load('');
    })();
    return () => { cancelled = true; };
  }, [sessionId, load, loadRecents]);

  // Agent-created files stream in from the shared per-session store, so a
  // write that lands while the dock is hidden still appears on reopen.
  useEffect(() => {
    const sync = () => setAgentFiles(getAgentFiles(sessionId));
    sync();
    return subscribeAgentFiles(sync);
  }, [sessionId]);

  // Auto-refresh the file tree when the agent writes or modifies files.
  useEffect(() => {
    const onRefresh = () => { void load(cwd); };
    window.addEventListener('maverick:workspace-refresh', onRefresh);
    return () => window.removeEventListener('maverick:workspace-refresh', onRefresh);
  }, [cwd, load]);

  const crumbs = cwd.split('/').filter(Boolean);
  const goUp = () => {
    const parent = crumbs.slice(0, -1).join('/');
    void load(parent);
  };

  /** Accept local paths, `file://` URLs, `~/…`, or remote git URLs. */
  const applyWorkspace = async (raw: string) => {
    const value = raw.trim();
    if (!value || applying) return;
    setApplying(true);
    setError(null);
    try {
      let resolved: string | null = null;
      if (sessionId) {
        resolved = await invoke<string | null>('set_session_workspace', {
          session_id: sessionId,
          path: value,
        });
        if (!resolved) {
          const info = await invoke<{ path: string; is_default: boolean }>('get_session_workspace', {
            session_id: sessionId,
          });
          resolved = info.path;
        }
      } else {
        resolved = await invoke<string | null>('set_default_workspace', { path: value });
      }
      if (resolved) setRoot(resolved);
      setInput('');
      setCwd('');
      clearAgentFiles(sessionId);
      await load('');
      void loadRecents();
    } catch (e) {
      setError(String(e));
    } finally {
      setApplying(false);
    }
  };

  const chooseWorkspace = async () => {
    setChoosing(true);
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        defaultPath: root || undefined,
      });
      if (typeof selected !== 'string' || !selected.trim()) return;
      await applyWorkspace(selected);
    } catch (e) {
      setError(String(e));
    } finally {
      setChoosing(false);
    }
  };

  const shownRecents = useMemo(
    () => recents.filter(p => normPath(p).toLowerCase() !== normPath(root).toLowerCase()).slice(0, 4),
    [recents, root],
  );

  return (
    <aside className={`mv-workspace-card liquid-glass${docked ? ' mv-workspace-card--docked' : ''}`}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '16px 16px 8px' }}>
        <div style={{ minWidth: 0 }}>
          <div style={{ fontWeight: 650, fontSize: '13.5px', letterSpacing: '-0.01em' }}>Workspace</div>
          <div
            className="mono"
            title={root || undefined}
            style={{ fontSize: '10.5px', color: 'var(--faint)', whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis', maxWidth: '210px' }}
          >
            {root ? root.replace(/^.*[\\/]/, '…/') : 'Resolving workspace…'}
          </div>
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: '4px' }}>
          <button
            type="button"
            className="btn-ghost btn-ico"
            onClick={() => void chooseWorkspace()}
            disabled={choosing || applying}
            aria-label="Choose workspace folder"
            title="Choose workspace folder…"
            style={{ padding: '6px', color: 'var(--muted)' }}
          >
            <FolderIcon size={14} />
          </button>
          <button
            type="button"
            className="btn-ghost btn-ico"
            onClick={() => void load(cwd)}
            aria-label="Refresh files"
            title="Refresh"
            style={{ padding: '6px', color: 'var(--muted)' }}
          >
            <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round">
              <path d="M13.5 8a5.5 5.5 0 1 1-1.6-3.9" />
              <path d="M13.5 2.5v3h-3" />
            </svg>
          </button>
          <button
            type="button"
            className="btn-ghost btn-ico"
            onClick={onClose}
            aria-label="Close workspace panel"
            title="Close panel"
            style={{ padding: '6px', color: 'var(--muted)' }}
          >
            <PanelIcon size={15} />
          </button>
        </div>
      </div>

      {/* Editable workspace URL / path */}
      <form
        className="mv-ws-pick"
        onSubmit={e => {
          e.preventDefault();
          void applyWorkspace(input);
        }}
      >
        <input
          className="mv-ws-input mono"
          value={input}
          onChange={e => setInput(e.target.value)}
          placeholder="Paste path or git URL…"
          aria-label="Workspace path or git URL"
          title="Local folder, file:// URL, ~/path, or git https/ssh URL (cloned on first use)"
          disabled={applying}
          spellCheck={false}
          autoComplete="off"
        />
        <button
          type="submit"
          className="mv-ws-apply mono"
          disabled={applying || !input.trim()}
          title="Use this workspace"
        >
          {applying ? '…' : 'Set'}
        </button>
      </form>
      {applying && (
        <div className="mv-ws-applying mono">Resolving workspace… cloning git URLs on first use</div>
      )}

      {shownRecents.length > 0 && (
        <div className="mv-ws-recents" aria-label="Recent workspaces">
          <span className="mono mv-ws-recents-label">Recent</span>
          {shownRecents.map(p => (
            <button
              key={p}
              type="button"
              className="mv-ws-recent mono"
              title={p}
              onClick={() => void applyWorkspace(p)}
              disabled={applying}
            >
              {baseName(p)}
            </button>
          ))}
        </div>
      )}

      {/* Breadcrumb */}
      <div style={{ display: 'flex', alignItems: 'center', gap: '4px', padding: '6px 12px 8px', flexWrap: 'wrap' }}>
        <button
          type="button"
          onClick={() => void load('')}
          style={{ border: 'none', background: 'transparent', padding: '2px 4px', fontSize: '11px', color: cwd ? 'var(--muted)' : 'var(--text)', cursor: 'pointer' }}
        >
          root
        </button>
        {crumbs.map((c, i) => {
          const path = crumbs.slice(0, i + 1).join('/');
          const last = i === crumbs.length - 1;
          return (
            <span key={path} style={{ display: 'inline-flex', alignItems: 'center', gap: '4px' }}>
              <ChevronIcon size={10} />
              <button
                type="button"
                onClick={() => void load(path)}
                style={{ border: 'none', background: 'transparent', padding: '2px 4px', fontSize: '11px', color: last ? 'var(--text)' : 'var(--muted)', cursor: 'pointer' }}
              >
                {c}
              </button>
            </span>
          );
        })}
      </div>

      <div style={{ flex: 1, overflowY: 'auto', padding: '0 10px 14px' }}>
        {error && (
          <div className="mono" style={{ padding: '10px', fontSize: '11px', color: 'var(--error)', lineHeight: 1.5, wordBreak: 'break-word' }}>{error}</div>
        )}

        {agentFiles.length > 0 && (
          <div className="mv-ws-agent-files">
            <div className="mv-ws-section-head mono">
              <span>Created by agents</span>
              <span className="mv-ws-count">{agentFiles.length}</span>
            </div>
            {agentFiles.map(f => {
              const rel = relativeTo(root, f.path);
              const name = rel.split('/').pop() || baseName(f.path);
              const dir = rel.includes('/') ? rel.slice(0, rel.lastIndexOf('/')) : '';
              const previewable = PREVIEWABLE.test(name);
              return (
                <button
                  key={f.path}
                  type="button"
                  className="mv-ws-row mv-ws-agent-row"
                  title={previewable ? `Preview ${f.path}` : f.path}
                  onClick={() => {
                    if (previewable) {
                      window.dispatchEvent(new CustomEvent('maverick:preview-file', { detail: { path: f.path } }));
                    }
                  }}
                  style={{ cursor: previewable ? 'pointer' : 'default' }}
                >
                  <span style={{ color: 'var(--faint)', display: 'inline-flex', flexShrink: 0 }}>
                    <FileIcon size={14} />
                  </span>
                  <span className="mv-ws-agent-info">
                    <span className="mv-ws-agent-name">{name}</span>
                    <span className="mono mv-ws-agent-meta">
                      {f.agent}
                      {dir ? ` · ${dir}` : ''}
                    </span>
                  </span>
                  {previewable && (
                    <span className="mono" style={{ fontSize: '9.5px', color: 'var(--muted)', flexShrink: 0 }}>
                      preview
                    </span>
                  )}
                </button>
              );
            })}
            <div className="mv-ws-divider" />
          </div>
        )}

        {cwd && (
          <button type="button" className="mv-ws-row" onClick={goUp}>
            <span style={{ width: 16, display: 'inline-flex', justifyContent: 'center', transform: 'rotate(180deg)' }}>
              <ChevronIcon size={12} />
            </span>
            <span>..</span>
          </button>
        )}
        {loading && entries.length === 0 && (
          <div className="mono" style={{ padding: '18px 10px', fontSize: '11px', color: 'var(--muted)' }}>Loading…</div>
        )}
        {!loading && !error && entries.length === 0 && (
          <div style={{ padding: '26px 12px', textAlign: 'center', display: 'flex', flexDirection: 'column', alignItems: 'center', gap: '10px' }}>
            <div>
              <div style={{ fontSize: '12.5px', color: 'var(--muted)' }}>This folder is empty</div>
              <div className="mono" style={{ fontSize: '10.5px', color: 'var(--faint)', marginTop: '4px' }}>
                Files created by tools appear here
              </div>
            </div>
            <button
              type="button"
              className="btn-ghost"
              onClick={() => void chooseWorkspace()}
              disabled={choosing}
              style={{ borderRadius: '999px', fontSize: '11.5px', padding: '6px 12px', border: '1px solid var(--line)' }}
            >
              {choosing ? 'Opening…' : 'Choose workspace…'}
            </button>
          </div>
        )}
        {entries.map(entry => {
          const previewable = !entry.is_dir && PREVIEWABLE.test(entry.name);
          return (
            <button
              key={entry.path}
              type="button"
              className="mv-ws-row"
              title={previewable ? `Preview ${entry.name}` : entry.path}
              onClick={() => {
                if (entry.is_dir) {
                  void load(entry.path);
                } else if (previewable) {
                  window.dispatchEvent(new CustomEvent('maverick:preview-file', { detail: { path: entry.path } }));
                }
              }}
              style={{ cursor: entry.is_dir || previewable ? 'pointer' : 'default' }}
            >
              <span style={{ color: entry.is_dir ? 'var(--accent)' : 'var(--faint)', display: 'inline-flex' }}>
                {entry.is_dir ? <FolderIcon size={15} /> : <FileIcon size={14} />}
              </span>
              <span style={{ flex: 1, minWidth: 0, whiteSpace: 'nowrap', overflow: 'hidden', textOverflow: 'ellipsis' }}>
                {entry.name}
              </span>
              {previewable && (
                <span className="mono" style={{ fontSize: '9.5px', color: 'var(--muted)', flexShrink: 0 }}>
                  preview
                </span>
              )}
              {!entry.is_dir && !previewable && entry.size != null && (
                <span className="mono" style={{ fontSize: '10px', color: 'var(--faint)', flexShrink: 0 }}>
                  {fmtBytes(entry.size)}
                </span>
              )}
            </button>
          );
        })}
      </div>
    </aside>
  );
}
