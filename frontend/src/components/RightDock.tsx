import { useEffect, useRef, useState } from 'react';
import type { Artifact } from '../types';
import ArtifactDrawer from './ArtifactDrawer';
import WorkspacePanel from './WorkspacePanel';

interface RightDockProps {
  sessionId: string;
  artifacts: Artifact[];
  activeArtifactId: string | null;
  artifactOpen: boolean;
  onSelectArtifact: (id: string) => void;
  onCloseTab: (id: string) => void;
  onOpenPreview: () => void;
  onCollapsePreview: () => void;
  onClosePreview: () => void;
  onCloseDock: () => void;
}

const DOCK_DEFAULT_WIDTH = 300;
const DOCK_EXPANDED_WIDTH_STORAGE = 'maverick.dockExpandedWidth';
const PREVIEW_SPLIT_STORAGE = 'maverick.previewSplitPct';

/**
 * Unified right-hand dock: Preview card stacked directly above the Workspace
 * file browser. Stays compact (a slim 44px bar above Workspace) when idle, and
 * smoothly grows wider & taller when a file, web app, or game is created or
 * opened for preview.
 */
export default function RightDock({
  sessionId,
  artifacts,
  activeArtifactId,
  artifactOpen,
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

  // Drop maximize if the preview closes.
  useEffect(() => {
    if (!isExpanded) setMaximized(false);
  }, [isExpanded]);

  // Expanded dock width (only used while Preview is open; idle collapses to 300px).
  const [expandedWidth, setExpandedWidth] = useState<number>(() => {
    const fallback = Math.min(580, Math.max(380, Math.round(window.innerWidth * 0.44)));
    try {
      const raw = localStorage.getItem(DOCK_EXPANDED_WIDTH_STORAGE);
      const n = raw ? Number(raw) : NaN;
      if (Number.isFinite(n) && n >= 340) {
        return Math.min(n, Math.max(360, Math.round(window.innerWidth * 0.56)));
      }
    } catch { /* private mode */ }
    return fallback;
  });
  const widthRef = useRef(expandedWidth);
  widthRef.current = expandedWidth;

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

  // Clamp expanded width on window resize so Chat + composer remain usable.
  useEffect(() => {
    const onResize = () => {
      const maxAllowed = Math.max(340, Math.round(window.innerWidth * 0.58));
      setExpandedWidth(prev => (prev > maxAllowed ? maxAllowed : prev));
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  const startResizeX = (e: React.PointerEvent) => {
    e.preventDefault();
    const startX = e.clientX;
    const startW = widthRef.current;
    const onMove = (ev: PointerEvent) => {
      const maxW = Math.max(340, Math.round(window.innerWidth * 0.60));
      const next = Math.min(maxW, Math.max(320, Math.round(startW + (startX - ev.clientX))));
      setExpandedWidth(next);
    };
    const onUp = () => {
      document.removeEventListener('pointermove', onMove);
      document.removeEventListener('pointerup', onUp);
      document.body.style.cursor = '';
      try {
        localStorage.setItem(DOCK_EXPANDED_WIDTH_STORAGE, String(widthRef.current));
      } catch { /* private mode */ }
    };
    document.addEventListener('pointermove', onMove);
    document.addEventListener('pointerup', onUp);
    document.body.style.cursor = 'ew-resize';
  };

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

  const dockWidth = isExpanded ? expandedWidth : DOCK_DEFAULT_WIDTH;

  return (
    <div
      ref={dockRef}
      className="mv-right-dock"
      style={{ width: `${dockWidth}px` }}
    >
      {/* Horizontal width drag handle (visible & active when expanded) */}
      {isExpanded && (
        <div
          className="mv-dock-resize-x"
          onPointerDown={startResizeX}
          title="Drag to resize preview & workspace"
        />
      )}

      {/* Preview card (always right above Workspace) */}
      {isExpanded && active ? (
        <div
          className="mv-preview-card mv-preview-card--expanded"
          style={maximized ? { flex: 1, minHeight: 0 } : { flex: `0 0 ${splitPct}%`, minHeight: '180px' }}
        >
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

      {/* Vertical height divider between Preview and Workspace */}
      {isExpanded && !maximized && (
        <div
          className="mv-dock-resize-y"
          onPointerDown={startResizeY}
          title="Drag to resize Preview / Workspace split"
        >
          <span className="mv-dock-resize-y__grip" />
        </div>
      )}

      {/* Workspace file browser below Preview */}
      {!maximized && (
        <WorkspacePanel
          docked
          sessionId={sessionId}
          onClose={onCloseDock}
        />
      )}
    </div>
  );
}

