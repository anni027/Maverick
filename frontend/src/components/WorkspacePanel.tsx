import { useCallback, useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { open } from '@tauri-apps/plugin-dialog';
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

function fmtBytes(n?: number | null): string {
  if (n == null) return '';
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(1)} MB`;
}

/// Right-hand workspace panel: session workspace root + navigable file tree.
export default function WorkspacePanel({ sessionId, onClose, docked = false }: WorkspacePanelProps) {
  const [root, setRoot] = useState('');
  const [cwd, setCwd] = useState('');
  const [entries, setEntries] = useState<WorkspaceEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [choosing, setChoosing] = useState(false);
  const [error, setError] = useState<string | null>(null);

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

  useEffect(() => {
    let cancelled = false;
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
  }, [sessionId, load]);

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

  const chooseWorkspace = async () => {
    setChoosing(true);
    setError(null);
    try {
      const selected = await open({
        directory: true,
        multiple: false,
        defaultPath: root || undefined,
      });
      if (typeof selected !== 'string' || !selected.trim()) return;
      if (sessionId) {
        await invoke('set_session_workspace', { session_id: sessionId, path: selected });
        const info = await invoke<{ path: string; is_default: boolean }>('get_session_workspace', {
          session_id: sessionId,
        });
        setRoot(info.path);
      } else {
        const d = await invoke<string | null>('set_default_workspace', { path: selected });
        if (d) setRoot(d);
      }
      await load('');
    } catch (e) {
      setError(String(e));
    } finally {
      setChoosing(false);
    }
  };

  return (
    <aside className={docked ? 'mv-workspace-card mv-workspace-card--docked' : 'mv-workspace-card'}>
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '16px 16px 10px' }}>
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
            disabled={choosing}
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

      {/* Breadcrumb */}
      <div style={{ display: 'flex', alignItems: 'center', gap: '4px', padding: '0 12px 10px', flexWrap: 'wrap' }}>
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
        {error && (
          <div className="mono" style={{ padding: '12px 10px', fontSize: '11px', color: 'var(--error)', lineHeight: 1.5 }}>{error}</div>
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
          const previewable = !entry.is_dir && /\.(html?|svg|md|markdown)$/i.test(entry.name);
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
