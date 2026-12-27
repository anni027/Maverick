import { useEffect, useRef, useState } from 'react';
import type { Artifact } from '../types';
import MarkdownRenderer from './MarkdownRenderer';

interface ArtifactDrawerProps {
  artifacts: Artifact[];
  activeId: string | null;
  onSelect: (id: string) => void;
  onClose: () => void;
  /** Optional handler to close an individual file tab (Chrome-style ×). */
  onCloseTab?: (id: string) => void;
  /** Current width in px, reported upward so the chat can narrow beside it. */
  onWidthChange?: (w: number) => void;
  /** When true, fills the docked Preview card inside RightDock instead of rendering as a fixed overlay. */
  docked?: boolean;
  /** Docked-mode maximize state (Preview fills full dock height). */
  maximized?: boolean;
  onToggleMaximize?: () => void;
  onCollapse?: () => void;
}

function extFor(a: Artifact): string {
  return a.language === 'html' ? 'html' : a.language === 'svg' ? 'svg' : 'md';
}

/**
 * Right overlay drawer for the artifact viewer (Claude-style): Preview/Code
 * tabs, prev/next across the session's artifacts, copy + download. HTML/SVG
 * render in a sandboxed iframe (`allow-scripts`, no same-origin), Markdown
 * through our own renderer. Draggable left edge; Esc closes.
 */
export default function ArtifactDrawer({
  artifacts,
  activeId,
  onSelect,
  onClose,
  onCloseTab,
  onWidthChange,
  docked = false,
  maximized = false,
  onToggleMaximize,
  onCollapse,
}: ArtifactDrawerProps) {
  const active = artifacts.find(a => a.id === activeId) ?? null;
  const index = active ? artifacts.findIndex(a => a.id === active.id) : -1;
  const [tab, setTab] = useState<'preview' | 'code'>('preview');
  const [copied, setCopied] = useState(false);

  // Fresh artifact → Preview tab, uncopied.
  useEffect(() => {
    setTab('preview');
    setCopied(false);
  }, [activeId]);

  // Esc closes (the composer + menu have their own handlers when open).
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);

  // Draggable left edge (sidebar pattern). Persists across opens.
  const [width, setWidth] = useState<number>(() => {
    const maxDefault = Math.max(360, Math.round(window.innerWidth * 0.44));
    try {
      const raw = localStorage.getItem('maverick.artifactWidth');
      const n = raw ? Number(raw) : NaN;
      if (Number.isFinite(n) && n >= 360) return Math.min(n, maxDefault);
    } catch { /* corrupted — fall back */ }
    return Math.min(520, maxDefault);
  });
  const widthRef = useRef(width);
  widthRef.current = width;
  // Clamp drawer width on window resize so the chat column + composer stay usable.
  useEffect(() => {
    const onResize = () => {
      const maxAllowed = Math.max(340, Math.round(window.innerWidth * 0.52));
      setWidth(prev => (prev > maxAllowed ? maxAllowed : prev));
    };
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);
  // Report the live width upward so the chat column narrows beside the
  // overlay drawer (unused in docked mode, where flex handles layout).
  useEffect(() => {
    if (!docked) onWidthChange?.(width);
  }, [docked, width, onWidthChange]);
  const startResize = (e: React.PointerEvent) => {
    e.preventDefault();
    const startX = e.clientX;
    const startW = widthRef.current;
    const onMove = (ev: PointerEvent) => {
      const w = Math.min(
        Math.max(200, window.innerWidth - 100),
        Math.max(360, Math.round(startW + (startX - ev.clientX))),
      );
      setWidth(w);
    };
    const onUp = () => {
      document.removeEventListener('pointermove', onMove);
      document.removeEventListener('pointerup', onUp);
      document.body.style.cursor = '';
      try {
        localStorage.setItem('maverick.artifactWidth', String(widthRef.current));
      } catch { /* private mode — session-only width */ }
    };
    document.addEventListener('pointermove', onMove);
    document.addEventListener('pointerup', onUp);
    document.body.style.cursor = 'ew-resize';
  };

  if (!active) return null;

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(active.code);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch { /* clipboard unavailable */ }
  };
  const download = () => {
    const base = active.title.split(/[\\/]/).pop()?.trim() || `artifact-${index + 1}`;
    const name = /\.[a-z0-9]+$/i.test(base) ? base : `${base}.${extFor(active)}`;
    const type = active.language === 'html' ? 'text/html' : active.language === 'svg' ? 'image/svg+xml' : 'text/markdown';
    const blob = new Blob([active.code], { type: `${type};charset=utf-8` });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = name;
    a.click();
    setTimeout(() => URL.revokeObjectURL(url), 5000);
  };
  // A workspace file renders from the loopback preview server (so its relative
  // CSS/JS resolve); a bare chat snippet has no file behind it, so it inlines
  // through `srcDoc`.
  const served = !!active.url;
  const tabLabel = (a: Artifact) => a.title.split(/[\\/]/).pop()?.trim() || a.title || `file.${extFor(a)}`;

  return (
    <div
      style={
        docked
          ? {
              position: 'relative',
              width: '100%',
              height: '100%',
              display: 'flex',
              flexDirection: 'column',
              overflow: 'hidden',
            }
          : {
              position: 'fixed',
              top: 14,
              right: 14,
              bottom: 14,
              width: `${width}px`,
              maxWidth: 'calc(100vw - 100px)',
              zIndex: 60,
              background: 'var(--surface)',
              backdropFilter: 'blur(24px) saturate(1.15)',
              WebkitBackdropFilter: 'blur(24px) saturate(1.15)',
              border: '1px solid rgba(255,255,255,0.55)',
              borderRadius: '26px',
              boxShadow: '0 32px 64px -32px rgba(0,0,0,0.40)',
              display: 'flex',
              flexDirection: 'column',
              overflow: 'hidden',
            }
      }
      role={docked ? 'region' : 'dialog'}
      aria-label="Artifact viewer"
    >
      {/* Drag handle (overlay mode only; docked mode uses RightDock handles) */}
      {!docked && (
        <div
          onPointerDown={startResize}
          title="Drag to resize"
          style={{
            position: 'absolute',
            left: '-6px',
            top: 0,
            bottom: 0,
            width: '12px',
            cursor: 'ew-resize',
            zIndex: 2,
            touchAction: 'none',
          }}
        />
      )}
      {/* Chrome-style tab bar */}
      <div className="mv-chrome-tabbar">
        <div className="mv-chrome-tabstrip" role="tablist" aria-label="Preview tabs">
          {artifacts.map(a => {
            const isActive = a.id === active.id;
            return (
              <div
                key={a.id}
                role="tab"
                aria-selected={isActive}
                title={a.title}
                onClick={() => onSelect(a.id)}
                className={`mv-chrome-tab${isActive ? ' is-active' : ''}`}
              >
                <span className="mv-chrome-tab__ext mono">{extFor(a)}</span>
                <span className="mv-chrome-tab__label">{tabLabel(a)}</span>
                {onCloseTab && artifacts.length > 1 && (
                  <button
                    type="button"
                    className="mv-chrome-tab__close"
                    aria-label={`Close ${tabLabel(a)}`}
                    onClick={e => {
                      e.stopPropagation();
                      onCloseTab(a.id);
                    }}
                  >
                    <svg width="9" height="9" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round">
                      <path d="M2.5 2.5 L9.5 9.5 M9.5 2.5 L2.5 9.5" />
                    </svg>
                  </button>
                )}
              </div>
            );
          })}
        </div>
        <div style={{ display: 'flex', alignItems: 'center', gap: '2px', paddingRight: '8px', flexShrink: 0 }}>
          {docked && onCollapse && (
            <button
              type="button"
              className="btn-ghost btn-ico"
              onClick={onCollapse}
              aria-label="Collapse preview"
              title="Collapse preview"
              style={{ borderRadius: '999px', flexShrink: 0 }}
            >
              <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round"><path d="M2.5 8.5h7" /></svg>
            </button>
          )}
          {docked && onToggleMaximize && (
            <button
              type="button"
              className="btn-ghost btn-ico"
              onClick={onToggleMaximize}
              aria-label={maximized ? 'Restore split view' : 'Expand preview'}
              title={maximized ? 'Show workspace below' : 'Expand preview'}
              style={{ borderRadius: '999px', flexShrink: 0 }}
            >
              {maximized ? (
                <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinecap="round" strokeLinejoin="round">
                  <rect x="2" y="4" width="6" height="6" rx="1" />
                  <path d="M4.5 4V2.5a.5.5 0 0 1 .5-.5h4.5a.5.5 0 0 1 .5.5V7a.5.5 0 0 1-.5.5H8" />
                </svg>
              ) : (
                <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round">
                  <rect x="2" y="2" width="8" height="8" rx="1.2" />
                </svg>
              )}
            </button>
          )}
          <button className="btn-ghost btn-ico" onClick={onClose} aria-label="Close viewer" title="Close preview" style={{ borderRadius: '999px', flexShrink: 0 }}>
            <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.5"><path d="M2 2 L10 10 M10 2 L2 10" /></svg>
          </button>
        </div>
      </div>
      {/* Toolbar row */}
      <div style={{ display: 'flex', alignItems: 'center', gap: '6px', padding: '8px 12px', borderBottom: '1px solid var(--line)', background: 'var(--surface)' }}>
        <div style={{ display: 'flex', gap: '4px', background: 'var(--bg)', border: '1px solid var(--line)', borderRadius: 999, padding: '2px' }}>
          {(['preview', 'code'] as const).map(t => (
            <button
              key={t}
              onClick={() => setTab(t)}
              style={{
                padding: '4px 14px',
                borderRadius: 999,
                border: 'none',
                background: tab === t ? 'var(--text)' : 'transparent',
                color: tab === t ? 'var(--bg)' : 'var(--muted)',
                fontSize: '12px',
                cursor: 'pointer',
                textTransform: 'capitalize',
              }}
            >
              {t}
            </button>
          ))}
        </div>
        <span style={{ flex: 1 }} />
        <button className="btn-ghost" onClick={copy} style={{ borderRadius: 999, fontSize: '12px' }}>
          {copied ? 'Copied!' : 'Copy'}
        </button>
        <button className="btn-ghost" onClick={download} style={{ borderRadius: 999, fontSize: '12px' }}>
          Download
        </button>
      </div>
      {/* Content */}
      <div style={{ flex: 1, minHeight: 0, display: 'flex', flexDirection: 'column', overflow: 'hidden' }}>
        {tab === 'preview' ? (
          active.language === 'markdown' ? (
            <div style={{ flex: 1, overflowY: 'auto', padding: '16px 18px' }}>
              <MarkdownRenderer content={active.code} />
            </div>
          ) : served ? (
            /* Workspace file → served over loopback, so relative assets and
               module scripts resolve against a real origin. `allow-same-origin`
               is safe here: the frame is cross-origin to the app (127.0.0.1 vs
               the Tauri origin), so it can't reach into the parent document. */
            <iframe
              key={`${active.id}-${active.rev ?? 0}`}
              title={active.title}
              sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-popups"
              src={active.url}
              style={{ flex: 1, width: '100%', border: 'none', background: '#fff' }}
            />
          ) : (
            /* Chat snippet — no file behind it, so inline it. */
            <iframe
              key={`${active.id}-${active.rev ?? 0}`}
              title={active.title}
              sandbox="allow-scripts"
              srcDoc={active.code}
              style={{ flex: 1, width: '100%', border: 'none', background: '#fff' }}
            />
          )
        ) : (
          <div style={{ flex: 1, minHeight: 0, overflow: 'auto', padding: '14px 16px' }}>
            {active.note && (
              <div className="mono" style={{ fontSize: '11px', color: 'var(--muted)', marginBottom: '10px' }}>
                {active.note}
              </div>
            )}
            <pre
              className="mono"
              style={{
                margin: 0,
                padding: '12px 14px',
                borderRadius: '12px',
                background: 'var(--panel-2)',
                border: '1px solid var(--line)',
                fontSize: '12px',
                lineHeight: 1.6,
                whiteSpace: 'pre-wrap',
                wordBreak: 'break-word',
                color: 'var(--text)',
              }}
            >
              <code>{active.code}</code>
            </pre>
          </div>
        )}
      </div>
    </div>
  );
}
