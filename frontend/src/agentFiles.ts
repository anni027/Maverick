import type { AgentFileEvent } from './types';

/**
 * Session-scoped record of files written by the main agent or a subagent.
 * Kept outside React so writes that land while the right dock is hidden are
 * not lost — reopening the dock still shows the "Created by agents" list.
 */
const MAX_PER_SESSION = 30;
const bySession = new Map<string, AgentFileEvent[]>();
type Listener = () => void;
const listeners = new Set<Listener>();

function keyOf(sessionId?: string | null): string {
  return sessionId || '';
}

function notify(): void {
  listeners.forEach(l => l());
}

export function recordAgentFile(detail: AgentFileEvent): void {
  if (!detail.path) return;
  const key = keyOf(detail.sessionId);
  const cur = bySession.get(key) ?? [];
  const next = [detail, ...cur.filter(f => f.path !== detail.path)].slice(0, MAX_PER_SESSION);
  bySession.set(key, next);
  notify();
}

export function getAgentFiles(sessionId?: string | null): AgentFileEvent[] {
  return bySession.get(keyOf(sessionId)) ?? [];
}

export function clearAgentFiles(sessionId?: string | null): void {
  bySession.delete(keyOf(sessionId));
  notify();
}

export function subscribeAgentFiles(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

// Catch window-level notifications too, so emitters (including the chat write
// hooks and external integrations) do not depend on the dock panel being
// mounted when a file lands.
if (typeof window !== 'undefined') {
  window.addEventListener('maverick:agent-file', (ev: Event) => {
    const detail = (ev as CustomEvent<AgentFileEvent>).detail;
    if (detail?.path) recordAgentFile(detail);
  });
}
