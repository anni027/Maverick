import { lazy, Suspense, useEffect, useRef, useState } from 'react';
import type { Artifact, ProviderInfo, SubagentRunState } from '../types';
import WorkspacePanel from './WorkspacePanel';

// Both panels render on demand (preview expanded / Agents tab): split them so a
// chat-only session never downloads the artifact drawer or the orchestration UI.
const ArtifactDrawer = lazy(() => import('./ArtifactDrawer'));
const OrchestrationPanel = lazy(() => import('./OrchestrationPanel'));

interface RightDockProps {
  sessionId: string;
  artifacts: Artifact[];
  activeArtifactId: string | null;
  artifactOpen: boolean;
  subagentRuns: SubagentRunState[];
  providers: ProviderInfo[];
  /** Controlled active tab (optional — falls back to local storage). */
  tab?: DockTab;
  onTabChange?: (next: DockTab) => void;
  onSelectArtifact: (id: string) => void;
  onCloseTab: (id: string) => void;
  onOpenPreview: () => void;
  onCollapsePreview: () => void;
  onClosePreview: () => void;
  onCloseDock: () => void;
}

type DockTab = 'workspace' | 'agents';
const DOCK_WIDTH_STORAGE = 'maverick.dockWidth';
const PREVIEW_SPLIT_STORAGE = 'maverick.previewSplitPct';
const DOCK_TAB_STORAGE = 'maverick.dockTab';
const DOCK_MIN_W = 300;
const DOCK_MAX_W = 560;

/**
 * Right-hand dock: an in-layout section (like the left rail / ChatGPT sidebar)
 * sitting beside the chat, not a floating window. Width is resizable by
 * dragging its left edge and persists. Holds the Preview card above switchable
 * Workspace (files + agent-created files) and Agents (subagent orchestration,
 * limits, usage) tabs.
 */
export default function RightDock({
  sessionId,
  artifacts,
  activeArtifactId,
  artifactOpen,
  subagentRuns,
  providers,
  tab: controlledTab,
  onTabChange,
  onSelectArtifact,
  onCloseTab,
  onOpenPreview,
  onCollapsePreview,
  onClosePreview,
  onCloseDock,
}: RightDockProps) {
  const active = artifacts.find(a => a.id === activeArtifactId) ?? artifacts[artifacts.length - 1] ?? null;
  const isExpanded = artifactOpen && !!active;
  const [maximized, setMaximized] = useState(false);

  const [localTab, setLocalTab] = useState<DockTab>(() => {
    try {
      return localStorage.getItem(DOCK_TAB_STORAGE) === 'agents' ? 'agents' : 'workspace';
    } catch {
      return 'workspace';
    }
  });
  const tab = controlledTab ?? localTab;
  const selectTab = (next: DockTab) => {
    setLocalTab(next);
    onTabChange?.(next);
    try {
      localStorage.setItem(DOCK_TAB_STORAGE, next);
    } catch { /* private mode */ }
  };

  const runningCount = subagentRuns.filter(r => r.status === 'running').length;

  // Drop maximize if the preview closes.
  useEffect(() => {
    if (!isExpanded) setMaximized(false);
  }, [isExpanded]);

  // Section width: drag the left edge to resize (300–560px), persisted.
  const [width, setWidth] = useState<number>(() => {
    try {
      const raw = localStorage.getItem(DOCK_WIDTH_STORAGE);
      const n = raw ? Number(raw) : NaN;
      if (Number.isFinite(n) && n >= DOCK_MIN_W && n <= DOCK_MAX_W) return n;
    } catch { /* private mode */ }
    return 340;
  });
  const widthRef = useRef(width);
  widthRef.current = width;

  const startResizeX = (e: React.PointerEvent) => {
    e.preventDefault();
    const startX = e.clientX;
    const startW = widthRef.current;
    const onMove = (ev: PointerEvent) => {
      const max = Math.max(DOCK_MIN_W, Math.min(DOCK_MAX_W, Math.round(window.innerWidth * 0.5)));
      const next = Math.min(max, Math.max(DOCK_MIN_W, Math.round(startW + (startX - ev.clientX))));
      setWidth(next);
    };
    const onUp = () => {
      document.removeEventListener('pointermove', onMove);
      document.removeEventListener('pointerup', onUp);
      document.body.style.cursor = '';
      document.body.style.userSelect = '';
      try {
        localStorage.setItem(DOCK_WIDTH_STORAGE, String(widthRef.current));
      } catch { /* private mode */ }
    };
    document.addEventListener('pointermove', onMove);
    document.addEventListener('pointerup', onUp);
    document.body.style.cursor = 'col-resize';
    document.body.style.userSelect = 'none';
  };

  // Vertical share given to Preview while expanded (percentage of dock height).
  const [splitPct, setSplitPct] = useState<number>(() => {
    try {
      const raw = localStorage.getItem(PREVIEW_SPLIT_STORAGE);
      const n = raw ? Number(raw) : NaN;
      if (Number.isFinite(n) && n >= 25 && n <= 85) return n;
    } catch { /* private mode */ }
    return 65;
  });
  const splitRef = useRef(splitPct);
  splitRef.current = splitPct;
  const dockRef = useRef<HTMLDivElement>(null);

  const startResizeY = (e: React.PointerEvent) => {
    e.preventDefault();
    const rect = dockRef.current?.getBoundingClientRect();
    if (!rect || rect.height <= 0) return;
    const onMove = (ev: PointerEvent) => {
      const pct = ((ev.clientY - rect.top) / rect.height) * 100;
      setSplitPct(Math.min(84, Math.max(25, Math.round(pct))));
    };
    const onUp = () => {
      document.removeEventListener('pointermove', onMove);
      document.removeEventListener('pointerup', onUp);
      document.body.style.cursor = '';
      try {
        localStorage.setItem(PREVIEW_SPLIT_STORAGE, String(splitRef.current));
      } catch { /* private mode */ }
    };
    document.addEventListener('pointermove', onMove);
    document.addEventListener('pointerup', onUp);
    document.body.style.cursor = 'ns-resize';
  };

  return (
    <div
      ref={dockRef}
      className="mv-right-dock"
      style={{ width: `${width}px` }}
    >
      {/* Left-edge width drag handle (like the sidebar resizer). */}
      <div
        className="mv-dock-resize-x"
        onPointerDown={startResizeX}
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize panel"
        title="Drag to resize panel"
      />

      {/* Section header: title only — the top-right panel button, the rail
          icons, and the logo menu all toggle this section, so a close button
          here would sit under those floating controls. */}
      <div className="mv-dock-head">
        <span className="mv-dock-head__title mono">
          {tab === 'agents' ? 'Agents' : 'Workspace'}
        </span>
      </div>

      {/* Preview card (always right above the dock tabs) */}
      {isExpanded && active ? (
        <div
          className="mv-preview-card mv-preview-card--expanded"
          style={maximized ? { flex: 1, minHeight: 0 } : { flex: `0 0 ${splitPct}%`, minHeight: '180px' }}
        >
          <Suspense fallback={null}>
          <ArtifactDrawer
            docked
            artifacts={artifacts}
            activeId={active.id}
            onSelect={onSelectArtifact}
            onClose={onClosePreview}
            onCloseTab={onCloseTab}
            onCollapse={onCollapsePreview}
            maximized={maximized}
            onToggleMaximize={() => setMaximized(v => !v)}
          />
          </Suspense>
        </div>
      ) : (
        <button
          type="button"
          className="mv-preview-card mv-preview-card--collapsed"
          onClick={() => {
            if (active) {
              if (activeArtifactId !== active.id) onSelectArtifact(active.id);
              onOpenPreview();
            }
          }}
          disabled={!active}
          title={active ? `Expand preview (${active.title})` : 'Preview opens automatically when an HTML, SVG, or Markdown file is created'}
        >
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 }}>
            <span style={{ fontWeight: 650, fontSize: '13px', letterSpacing: '-0.01em', color: 'var(--text)' }}>
              Preview
            </span>
            {active ? (
              <span
                className="mono"
                style={{
                  fontSize: '10.5px',
                  color: 'var(--muted)',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                  whiteSpace: 'nowrap',
                }}
              >
                {active.title}
              </span>
            ) : (
              <span className="mono" style={{ fontSize: '10px', color: 'var(--faint)' }}>
                waiting for file…
              </span>
            )}
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: '6px', flexShrink: 0 }}>
            {artifacts.length > 0 && (
              <span
                className="mono"
                style={{
                  fontSize: '10px',
                  padding: '1px 6px',
                  borderRadius: '999px',
                  background: 'var(--control-bg)',
                  border: '1px solid var(--line)',
                  color: 'var(--muted)',
                }}
              >
                {artifacts.length}
              </span>
            )}
            <svg
              width="12"
              height="12"
              viewBox="0 0 12 12"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
              style={{ color: active ? 'var(--muted)' : 'var(--faint)' }}
            >
              <path d="M2.5 4.5L6 8l3.5-3.5" />
            </svg>
          </div>
        </button>
      )}

      {/* Vertical height divider between Preview and the dock body */}
      {isExpanded && !maximized && (
        <div
          className="mv-dock-resize-y"
          onPointerDown={startResizeY}
          title="Drag to resize Preview / dock split"
        >
          <span className="mv-dock-resize-y__grip" />
        </div>
      )}

      {/* Workspace / Agents switch */}
      {!maximized && (
        <div className="mv-dock-tabs" role="tablist" aria-label="Right dock sections">
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'workspace'}
            className="mv-dock-tab"
            data-on={tab === 'workspace' ? '' : undefined}
            onClick={() => selectTab('workspace')}
          >
            Workspace
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={tab === 'agents'}
            className="mv-dock-tab"
            data-on={tab === 'agents' ? '' : undefined}
            onClick={() => selectTab('agents')}
          >
            Agents
            {runningCount > 0 ? (
              <span className="mv-dock-tab-badge" data-live="true" title={`${runningCount} running`}>
                {runningCount}
              </span>
            ) : subagentRuns.length > 0 ? (
              <span className="mv-dock-tab-badge" title={`${subagentRuns.length} runs`}>
                {subagentRuns.length}
              </span>
            ) : null}
          </button>
        </div>
      )}

      {/* Active panel below Preview */}
      {!maximized && (
        tab === 'agents' ? (
          <Suspense fallback={null}>
          <OrchestrationPanel
            sessionId={sessionId}
            runs={subagentRuns}
            providers={providers}
            onClose={onCloseDock}
          />
          </Suspense>
        ) : (
          <WorkspacePanel
            docked
            sessionId={sessionId}
            onClose={onCloseDock}
          />
        )
      )}
    </div>
  );
}
