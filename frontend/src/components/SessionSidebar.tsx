import React, { useState, useRef, useEffect } from 'react';
import ApertureLogo from './ApertureLogo';
import { CheckIcon, SettingsIcon, EditIcon, TrashIcon, FolderIcon } from './icons';

interface SessionSidebarProps {
  sessions: string[];
  /** id -> title recorded from each chat's first prompt. */
  titles?: Record<string, string>;
  currentSession: string;
  onSelect: (id: string) => void;
  onNew: () => void;
  onDelete: (id: string) => void;
  onRenameTitle: (id: string, title: string) => void;
  onOpenSettings: () => void;
  onToggleSidebar: () => void;
  onToggleWorkspace?: () => void;
  workspaceOpen?: boolean;
  onOpenAgents?: () => void;
  agentsOpen?: boolean;
}

export default function SessionSidebar({
  sessions,
  titles,
  currentSession,
  onSelect,
  onNew,
  onDelete,
  onRenameTitle,
  onOpenSettings,
  onToggleSidebar,
  onToggleWorkspace,
  workspaceOpen = false,
  onOpenAgents,
  agentsOpen = false,
}: SessionSidebarProps) {
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editName, setEditName] = useState('');
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);
  const historyRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (searchOpen) searchRef.current?.focus();
  }, [searchOpen]);

  useEffect(() => {
    if (editingId && inputRef.current) {
      inputRef.current.focus();
      inputRef.current.select();
    }
  }, [editingId]);

  const handleStartRename = (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    setConfirmDeleteId(null);
    setEditingId(id);
    // Edit the display title, not the immutable session id.
    setEditName(titles?.[id] || id);
  };

  const handleSaveRename = (e?: React.MouseEvent | React.FormEvent) => {
    if (e) e.stopPropagation();
    if (!editingId) return;
    const trimmed = editName.trim().slice(0, 120);
    if (trimmed && trimmed !== (titles?.[editingId] || editingId)) {
      onRenameTitle(editingId, trimmed);
    }
    setEditingId(null);
  };

  const handleCancelRename = (e?: React.MouseEvent) => {
    if (e) e.stopPropagation();
    setEditingId(null);
  };

  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (e.key === 'Enter') {
      e.preventDefault();
      handleSaveRename();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      handleCancelRename();
    }
  };

  const handleStartDelete = (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    setEditingId(null);
    setConfirmDeleteId(id);
  };

  const handleConfirmDelete = (e: React.MouseEvent, id: string) => {
    e.stopPropagation();
    onDelete(id);
    setConfirmDeleteId(null);
  };

  const handleCancelDelete = (e: React.MouseEvent) => {
    e.stopPropagation();
    setConfirmDeleteId(null);
  };

  const renderRow = (id: string) => {
    const selected = id === currentSession;
    const isEditing = editingId === id;
    const isConfirmingDelete = confirmDeleteId === id;

    if (isEditing) {
      return (
        <div
          key={id}
          style={{
            padding: '6px 8px',
            borderRadius: '10px',
            background: 'var(--panel)',
            border: '1px solid var(--accent-border)',
            display: 'flex',
            alignItems: 'center',
            gap: '6px',
          }}
          onClick={e => e.stopPropagation()}
        >
          <input
            ref={inputRef}
            value={editName}
            onChange={e => setEditName(e.target.value)}
            onKeyDown={handleKeyDown}
            style={{
              flex: 1,
              minWidth: 0,
              background: 'var(--panel-2)',
              border: '1px solid var(--line)',
              color: 'var(--text)',
              borderRadius: '6px',
              padding: '4px 8px',
              fontSize: '12px',
              outline: 'none',
            }}
          />
          <button
            onClick={handleSaveRename}
            title="Save title"
            style={{
              padding: '4px',
              background: 'transparent',
              border: 'none',
              color: 'var(--accent-2)',
              cursor: 'pointer',
              display: 'flex',
              alignItems: 'center',
            }}
          >
            <CheckIcon size={13} />
          </button>
          <button
            onClick={handleCancelRename}
            title="Cancel"
            style={{
              padding: '4px',
              background: 'transparent',
              border: 'none',
              color: 'var(--muted)',
              cursor: 'pointer',
              display: 'flex',
              alignItems: 'center',
            }}
          >
            <svg width="13" height="13" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8">
              <path d="M3 3 L9 9 M9 3 L3 9" />
            </svg>
          </button>
        </div>
      );
    }

    if (isConfirmingDelete) {
      return (
        <div
          key={id}
          style={{
            padding: '8px 10px',
            borderRadius: '10px',
            background: 'var(--error-bg)',
            border: '1px solid var(--error-border)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: '8px',
          }}
          onClick={e => e.stopPropagation()}
        >
          <span className="mono" style={{ fontSize: '11px', color: 'var(--error)', fontWeight: 600 }}>
            Delete chat?
          </span>
          <div style={{ display: 'flex', alignItems: 'center', gap: '4px' }}>
            <button
              onClick={e => handleConfirmDelete(e, id)}
              style={{
                padding: '3px 8px',
                background: 'var(--danger-solid)',
                border: 'none',
                color: 'var(--danger-solid-text)',
                borderRadius: '5px',
                fontSize: '11px',
                cursor: 'pointer',
                fontWeight: 600,
              }}
            >
              Delete
            </button>
            <button
              onClick={handleCancelDelete}
              style={{
                padding: '3px 8px',
                background: 'var(--panel)',
                border: '1px solid var(--line)',
                color: 'var(--muted)',
                borderRadius: '5px',
                fontSize: '11px',
                cursor: 'pointer',
              }}
            >
              Cancel
            </button>
          </div>
        </div>
      );
    }

    return (
      <div
        key={id}
        className="session-row-wrap"
        style={{ position: 'relative' }}
      >
        <button
          type="button"
          onClick={() => onSelect(id)}
          onDoubleClick={e => handleStartRename(e, id)}
          aria-current={selected ? 'true' : undefined}
          className="session-row"
          style={{
            width: '100%',
            padding: '8px 12px',
            display: 'flex',
            alignItems: 'center',
            gap: '8px',
            background: selected ? 'var(--control-hover)' : 'transparent',
            color: selected ? 'var(--text)' : 'var(--muted)',
            border: 'none',
            borderRadius: '8px',
            cursor: 'pointer',
            transition: 'all .12s ease',
            fontFamily: 'inherit',
            textAlign: 'left',
            fontSize: '13.5px',
            // Reserve room for the hover rename/delete actions.
            paddingRight: '58px',
          }}
          title={`Double-click to rename title\nID: ${id}`}
        >
          <span
            title={titles?.[id] ? `${titles[id]}\nID: ${id}` : id}
            style={{
              whiteSpace: 'nowrap',
              overflow: 'hidden',
              textOverflow: 'ellipsis',
              flex: 1,
              fontWeight: selected ? 500 : 400,
              color: selected ? 'var(--text)' : 'inherit',
            }}
          >
            {titles?.[id] || id}
          </span>
        </button>

        <div
          className="session-actions"
          style={{
            position: 'absolute',
            right: '8px',
            top: '50%',
            transform: 'translateY(-50%)',
            display: 'flex',
            alignItems: 'center',
            gap: '2px',
          }}
        >
          <button
            type="button"
            onClick={e => handleStartRename(e, id)}
            title="Rename chat"
            className="btn-ghost"
            style={{
              padding: '4px',
              borderRadius: '4px',
              color: 'var(--muted)',
              display: 'flex',
              alignItems: 'center',
              cursor: 'pointer',
              border: 'none',
            }}
          >
            <EditIcon size={12} />
          </button>
          <button
            type="button"
            onClick={e => handleStartDelete(e, id)}
            title="Delete chat"
            className="btn-ghost"
            style={{
              padding: '4px',
              borderRadius: '4px',
              color: 'var(--muted)',
              display: 'flex',
              alignItems: 'center',
              cursor: 'pointer',
              border: 'none',
            }}
          >
            <TrashIcon size={12} />
          </button>
        </div>
      </div>
    );

  };

  // ChatGPT-style single Recents list, filtered by the search field.
  const q = query.trim().toLowerCase();
  const recents = q
    ? sessions.filter(id => (titles?.[id] || id).toLowerCase().includes(q))
    : sessions;

  return (
    <aside style={{ flex: 1, display: 'flex', flexDirection: 'column', minHeight: 0, background: 'transparent', padding: '10px' }}>
      {/* Header — ChatGPT-style: brand left, search + collapse right */}
      <div className="mv-flyout-head">
        <div className="mv-flyout-brand">
          <ApertureLogo size={22} />
          <span className="mv-flyout-brand__name">Maverick</span>
          <svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" style={{ color: 'var(--faint)' }}>
            <path d="M2.5 4.5 6 8l3.5-3.5" />
          </svg>
        </div>
        <div className="mv-flyout-head-actions">
          <button
            type="button"
            className="mv-flyout-icon"
            aria-label="Search chats"
            aria-expanded={searchOpen}
            data-on={searchOpen ? '' : undefined}
            onClick={() => setSearchOpen(v => !v)}
            title="Search chats"
          >
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <circle cx="11" cy="11" r="7" />
              <path d="m20 20-3.5-3.5" />
            </svg>
          </button>
          <button
            type="button"
            className="mv-flyout-icon"
            onClick={onToggleSidebar}
            aria-label="Close menu"
            title="Close menu"
          >
            <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <rect x="3" y="4" width="18" height="16" rx="3" />
              <path d="M15 4v16" />
            </svg>
          </button>
        </div>
      </div>

      {/* Search field (toggled) */}
      {searchOpen && (
        <div className="mv-flyout-search">
          <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true">
            <circle cx="11" cy="11" r="7" />
            <path d="m20 20-3.5-3.5" />
          </svg>
          <input
            ref={searchRef}
            value={query}
            onChange={e => setQuery(e.target.value)}
            onKeyDown={e => {
              if (e.key === 'Escape') { setSearchOpen(false); setQuery(''); }
            }}
            placeholder="Search chats…"
            aria-label="Search chats"
            spellCheck={false}
          />
        </div>
      )}

      {/* Icon nav — ChatGPT-style rows: pen, clock, folder, agents, settings */}
      <div className="mv-flyout-nav">
        <button type="button" className="mv-nav-item" onClick={onNew}>
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M12 20h8" />
            <path d="M16.2 3.8a2.1 2.1 0 0 1 3 3L8.4 17.6 4.5 19l1.4-3.9z" />
          </svg>
          <span>New chat</span>
        </button>
        <button
          type="button"
          className="mv-nav-item"
          onClick={() => historyRef.current?.scrollIntoView({ block: 'start' })}
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <circle cx="12" cy="12" r="8.5" />
            <path d="M12 7.2v5.1l3.2 1.9" />
          </svg>
          <span style={{ flex: 1 }}>Chats</span>
        </button>
        <button
          type="button"
          className="mv-nav-item"
          data-active={workspaceOpen && !agentsOpen ? '' : undefined}
          onClick={onToggleWorkspace}
        >
          <FolderIcon size={16} />
          <span style={{ flex: 1 }}>Workspace</span>
          {workspaceOpen && !agentsOpen && (
            <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" aria-hidden="true" style={{ color: 'var(--faint)' }}>
              <path d="M3.5 8.5 6.5 11.5 12.5 5" />
            </svg>
          )}
        </button>
        <button
          type="button"
          className="mv-nav-item"
          data-active={agentsOpen ? '' : undefined}
          onClick={onOpenAgents}
        >
          <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <rect x="4" y="4" width="6.2" height="6.2" rx="1.5" />
            <rect x="13.8" y="4" width="6.2" height="6.2" rx="1.5" />
            <rect x="4" y="13.8" width="6.2" height="6.2" rx="1.5" />
            <rect x="13.8" y="13.8" width="6.2" height="6.2" rx="1.5" />
          </svg>
          <span>Agents</span>
        </button>
        <button type="button" className="mv-nav-item" onClick={onOpenSettings}>
          <SettingsIcon size={16} />
          <span>Settings</span>
        </button>
      </div>

      <div style={{ padding: '0 10px' }}>
        <div style={{ height: 1, background: 'var(--line)' }} />
      </div>

      {/* Recents — plain text rows, ChatGPT-style */}
      <div ref={historyRef} className="mv-flyout-recents">
        <div className="mv-flyout-section mono">Recents</div>
        {recents.length === 0 ? (
          <div className="mv-flyout-empty">
            <div style={{ fontSize: '13px', color: 'var(--muted)' }}>
              {q ? 'No matches' : 'No chats yet'}
            </div>
            <div className="mono" style={{ fontSize: '10.5px', color: 'var(--faint)', marginTop: 4 }}>
              {q ? 'Try another search' : 'Start one with New chat'}
            </div>
          </div>
        ) : (
          <div style={{ display: 'flex', flexDirection: 'column', gap: 1 }}>
            {recents.map(renderRow)}
          </div>
        )}
      </div>

      {/* Footer — user + settings */}
      <div style={{ padding: '8px 2px 2px' }}>
        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            gap: 10,
            padding: '8px 10px',
            borderRadius: 14,
            border: '1px solid var(--line)',
            background: 'var(--panel-3)',
          }}
        >
          <div
            style={{
              width: 28,
              height: 28,
              borderRadius: '50%',
              background: 'var(--accent-gradient)',
              color: 'var(--accent-on)',
              fontSize: 11,
              fontWeight: 700,
              display: 'flex',
              alignItems: 'center',
              justifyContent: 'center',
              flexShrink: 0,
            }}
          >
            OP
          </div>
          <div style={{ minWidth: 0, flex: 1, lineHeight: 1.2 }}>
            <div style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--text)' }}>Operator</div>
            <div className="mono" style={{ fontSize: 9.5, color: 'var(--faint)' }}>local session</div>
          </div>
          <button
            className="btn-ghost btn-ico"
            onClick={onOpenSettings}
            aria-label="Settings"
            title="Settings"
            style={{ color: 'var(--muted)', padding: '5px', width: 30, height: 30 }}
          >
            <SettingsIcon size={14} />
          </button>
        </div>
      </div>

      <style>{`
        .session-row-wrap .session-actions { opacity: 0; transition: opacity 0.12s ease-in-out; }
        .session-row-wrap .session-time { opacity: 1; transition: opacity 0.12s ease-in-out; }
        .session-row-wrap:hover .session-time,
        .session-row-wrap:focus-within .session-time { opacity: 0; }
        .session-row-wrap:hover .session-actions,
        .session-row-wrap:focus-within .session-actions { opacity: 1; }
        .session-row:hover { background: var(--control-hover) !important; }
        .session-row:focus-visible { outline: 1px solid var(--accent); outline-offset: -1px; }
      `}</style>
    </aside>
  );
}

