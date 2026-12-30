import { useCallback, useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ChevronIcon, FileIcon, FolderIcon } from './icons';

export interface WorkspacePickerEntry {
  path: string;
  name: string;
  is_dir: boolean;
  size?: number | null;
}

interface WorkspacePickerProps {
  sessionId: string;
  /** Called with the workspace root path after it changes (or on load). */
  onRootChange?: (root: string) => void;
  /** Currently staged workspace path sent with the next message. */
  selected: string | null;
  onSelect: (path: string | null) => void;
}

/**
 * Compact workspace file picker that lives under the composer, mirroring the
 * "/workspace" file browser from coding agents: path root, breadcrumb,
 * folders-first list. Picking a file stages it as context for the next
 * message (no attachment copy) and shows the chosen path on the composer.
 */
export default function WorkspacePicker({ sessionId, onRootChange, selected, onSelect }: WorkspacePickerProps) {
  const [open, setOpen] = useState(false);
  const [root, setRoot] = useState('');
  const [cwd, setCwd] = useState('');
  const [entries, setEntries] = useState<WorkspacePickerEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ref = useRef<HTMLDivElement>(null);

  const load = useCallback(
    async (path: string) => {
      setLoading(true);
      setError(null);
      try {
        const list = await invoke<WorkspacePickerEntry[]>('list_workspace_files', {
          path,
          session_id: sessionId || null,
        });
        list.sort((a, b) => (a.is_dir === b.is_dir ? a.name.localeCompare(b.name) : a.is_dir ? -1 : 1));
        setEntries(list);
        setCwd(path);
      } catch (e) {
        setError(String(e));
        setEntries([]);
      } finally {
        setLoading(false);
      }
    },
    [sessionId],
  );

  const loadRoot = useCallback(async () => {
    try {
      const info = await invoke<{ path: string }>('get_session_workspace', { session_id: sessionId });
      setRoot(info.path);
      onRootChange?.(info.path);
    } catch {
      /* workspace optional */
    }
    await load('');
  }, [sessionId, load, onRootChange]);

  useEffect(() => {
    if (!open) return;
    void loadRoot();
  }, [open, loadRoot]);

  // Refresh when the agent writes files while the picker is open.
  useEffect(() => {
    if (!open) return;
    const onRefresh = () => void load(cwd);
    window.addEventListener('maverick:workspace-refresh', onRefresh);
    return () => window.removeEventListener('maverick:workspace-refresh', onRefresh);
  }, [open, cwd, load]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener('mousedown', onDown);
    return () => document.removeEventListener('mousedown', onDown);
  }, [open]);

  const crumbs = cwd.split('/').filter(Boolean);
  const base = root ? root.replace(/^.*[\\/]/, '') : 'workspace';
  const selectedName = selected ? selected.replace(/\\/g, '/').split('/').pop() || selected : null;

  return (
    <div className="mv-wsp" ref={ref}>
      <button
        type="button"
        className={`mv-wsp-btn${selected ? ' mv-wsp-btn--set' : ''}`}
        onClick={() => setOpen(v => !v)}
        aria-expanded={open}
        title={selected ? `Workspace: ${selected}` : 'Choose a workspace file to include as context'}
      >
        <FolderIcon size={13} />
        <span className="mv-wsp-btn__label">{selected ? selectedName : 'Workspace'}</span>
        {selected && (
          <span
            role="button"
            tabIndex={0}
            className="mv-wsp-clear"
            aria-label="Clear workspace file"
            onClick={e => {
              e.stopPropagation();
              onSelect(null);
            }}
            onKeyDown={e => {
              if (e.key === 'Enter' || e.key === ' ') {
                e.stopPropagation();
                onSelect(null);
              }
            }}
          >
            ×
          </span>
        )}
        <ChevronIcon size={11} className={open ? 'mv-wsp-chev mv-wsp-chev--open' : 'mv-wsp-chev'} />
      </button>

      {open && (
        <div className="mv-wsp-pop" role="dialog" aria-label="Workspace files">
          <div className="mv-wsp-head">
            <div className="mv-wsp-root" title={root || undefined}>
              <span className="mv-wsp-root-dot" aria-hidden="true" />
              {base}
              {root && <span className="mv-wsp-root-path mono">{root}</span>}
            </div>
            <button
              type="button"
              className="mv-wsp-refresh"
              onClick={() => void load(cwd)}
              title="Refresh files"
              aria-label="Refresh workspace files"
            >
              <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round">
                <path d="M13.5 8a5.5 5.5 0 1 1-1.6-3.9" />
                <path d="M13.5 2.5v3h-3" />
              </svg>
            </button>
          </div>

          <div className="mv-wsp-crumbs mono">
            <button type="button" onClick={() => void load('')} data-current={!cwd ? '' : undefined}>
              root
            </button>
            {crumbs.map((c, i) => {
              const p = crumbs.slice(0, i + 1).join('/');
              return (
                <span key={p} className="mv-wsp-crumb">
                  <ChevronIcon size={9} />
                  <button
                    type="button"
                    onClick={() => void load(p)}
                    data-current={i === crumbs.length - 1 ? '' : undefined}
                  >
                    {c}
                  </button>
                </span>
              );
            })}
          </div>

          <div className="mv-wsp-list">
            {cwd && (
              <button
                type="button"
                className="mv-wsp-row"
                onClick={() => void load(crumbs.slice(0, -1).join('/'))}
              >
                <span className="mv-wsp-ic mv-wsp-ic--up"><ChevronIcon size={12} /></span>
                <span className="mv-wsp-name">..</span>
              </button>
            )}
            {loading && entries.length === 0 && <div className="mv-wsp-empty mono">Loading…</div>}
            {error && <div className="mv-wsp-error mono">{error}</div>}
            {!loading && !error && entries.length === 0 && (
              <div className="mv-wsp-empty mono">This folder is empty</div>
            )}
            {entries.map(entry => {
              const isSelected = !entry.is_dir && selected === entry.path;
              return (
                <button
                  key={entry.path}
                  type="button"
                  className={`mv-wsp-row${isSelected ? ' mv-wsp-row--on' : ''}`}
                  onClick={() => {
                    if (entry.is_dir) void load(entry.path);
                    else {
                      onSelect(entry.path);
                      setOpen(false);
                    }
                  }}
                  title={entry.path}
                >
                  <span className={`mv-wsp-ic${entry.is_dir ? ' mv-wsp-ic--dir' : ''}`}>
                    {entry.is_dir ? <FolderIcon size={14} /> : <FileIcon size={13} />}
                  </span>
                  <span className="mv-wsp-name">{entry.name}</span>
                  {isSelected && <span className="mv-wsp-tick">✓</span>}
                </button>
              );
            })}
          </div>

          <div className="mv-wsp-foot mono">Pick a file to include it with your next message</div>
        </div>
      )}
    </div>
  );
}
