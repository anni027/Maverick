import ApertureLogo from './ApertureLogo';

interface IconRailProps {
  sessionsOpen: boolean;
  onToggleSessions: () => void;
  onNew: () => void;
  onToggleWorkspace: () => void;
  onOpenAgents: () => void;
  onOpenSettings: () => void;
  workspaceOpen: boolean;
  agentsOpen: boolean;
}

const iconProps = {
  width: 21,
  height: 21,
  viewBox: '0 0 24 24',
  fill: 'none',
  stroke: 'currentColor',
  strokeWidth: 1.55,
  strokeLinecap: 'round' as const,
  strokeLinejoin: 'round' as const,
  'aria-hidden': true,
};

/**
 * Slim icon-only navigation rail. The Maverick mark at the top opens the side
 * menu (chat history + pen/folder/agents nav); below it: compose, history,
 * workspace, agents; settings + avatar at the bottom. No labels, no cards.
 */
export default function IconRail({
  sessionsOpen,
  onToggleSessions,
  onNew,
  onToggleWorkspace,
  onOpenAgents,
  onOpenSettings,
  workspaceOpen,
  agentsOpen,
}: IconRailProps) {
  return (
    <nav className="mv-rail" aria-label="Primary navigation">
      {/* Logo opens the side menu (same panel as the clock button). */}
      <div className="mv-rail-logo">
        <button
          type="button"
          className={`mv-rail-logo__btn${sessionsOpen ? ' mv-rail-logo__btn--on' : ''}`}
          aria-label="Open menu"
          aria-expanded={sessionsOpen}
          title="Menu"
          onClick={onToggleSessions}
        >
          <ApertureLogo size={25} />
          <svg className="mv-rail-logo__chev" width="9" height="9" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
            <path d="M2.5 4.5 6 8l3.5-3.5" />
          </svg>
        </button>
      </div>

      <div className="mv-rail-group">
        <button
          type="button"
          className="mv-rail-btn mv-rail-btn--primary"
          onClick={onNew}
          aria-label="New chat"
          title="New chat"
        >
          <svg {...iconProps} width={20} height={20}>
            <path d="M12 20h8" />
            <path d="M16.2 3.8a2.1 2.1 0 0 1 3 3L8.4 17.6 4.5 19l1.4-3.9z" />
          </svg>
        </button>

        <button
          type="button"
          className="mv-rail-btn"
          data-active={sessionsOpen ? '' : undefined}
          onClick={onToggleSessions}
          aria-label="Chat history"
          aria-expanded={sessionsOpen}
          title="Chats"
        >
          <svg {...iconProps}>
            <circle cx="12" cy="12" r="8.5" />
            <path d="M12 7.2v5.1l3.2 1.9" />
          </svg>
        </button>

        <button
          type="button"
          className="mv-rail-btn"
          data-active={workspaceOpen && !agentsOpen ? '' : undefined}
          onClick={onToggleWorkspace}
          aria-label="Workspace"
          aria-pressed={workspaceOpen}
          title="Workspace"
        >
          <svg {...iconProps}>
            <path d="M3.5 7.2A1.7 1.7 0 0 1 5.2 5.5h3.4l1.9 2.2h8.3a1.7 1.7 0 0 1 1.7 1.7v7.4a1.7 1.7 0 0 1-1.7 1.7H5.2a1.7 1.7 0 0 1-1.7-1.7z" />
          </svg>
        </button>

        <button
          type="button"
          className="mv-rail-btn"
          data-active={workspaceOpen && agentsOpen ? '' : undefined}
          onClick={onOpenAgents}
          aria-label="Agents and orchestration"
          title="Agents"
        >
          <svg {...iconProps}>
            <rect x="4" y="4" width="6.2" height="6.2" rx="1.5" />
            <rect x="13.8" y="4" width="6.2" height="6.2" rx="1.5" />
            <rect x="4" y="13.8" width="6.2" height="6.2" rx="1.5" />
            <rect x="13.8" y="13.8" width="6.2" height="6.2" rx="1.5" />
          </svg>
        </button>
      </div>

      <div className="mv-rail-spacer" />

      <button
        type="button"
        className="mv-rail-btn"
        onClick={onOpenSettings}
        aria-label="Settings"
        title="Settings"
      >
        <svg {...iconProps}>
          <circle cx="12" cy="12" r="3" />
          <path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3h.1a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8v.1a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1z" />
        </svg>
      </button>

      <button type="button" className="mv-rail-avatar" title="Operator" aria-label="Account">
        M
      </button>
    </nav>
  );
}
