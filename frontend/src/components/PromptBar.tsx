import React, {
  Fragment,
  isValidElement,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type PointerEvent,
  type ReactNode
} from 'react';
import { useReducedMotion } from 'motion/react';
import { HugeiconsIcon, type IconSvgElement } from '@hugeicons/react';
import {
  ArrowDown01Icon,
  Attachment01Icon,
  Calendar03Icon,
  Cancel01Icon,
  ChartLineData01Icon,
  File02Icon,
  Globe02Icon,
  Mail01Icon,
  Mic01Icon,
  PlusSignIcon,
  SparklesIcon,
  Tick02Icon
} from '@hugeicons/core-free-icons';
import './PromptBar.css';

export interface PromptBarSource {
  key: string;
  name: string;
  description?: string;
  icon?: ReactNode | IconSvgElement;
  attach?: boolean;
}

export interface PromptBarCommand {
  key: string;
  name: string;
  description?: string;
}

export interface PromptBarModel {
  key: string;
  name: string;
  tag?: string;
  description?: string;
  /** Group heading when models are shown in a grouped catalog. */
  group?: string;
  /** Secondary badges shown right-aligned (context size, free, reasoning). */
  badges?: string[];
  /** Searchable text (id + provider); defaults to name + tag + description. */
  search?: string;
  /** Reasoning tiers this model accepts (`none`…`max`); empty = none. */
  efforts?: string[];
  /** Parent provider id (catalog rows) for effort persistence. */
  providerId?: string;
}

export interface PromptBarSendDetail {
  attachments: string[];
  model?: PromptBarModel;
  effort?: string;
}

export interface PromptBarChip {
  key: string;
  name: string;
  meta?: string;
}

export interface PromptBarProps {
  placeholder?: string;
  sources?: PromptBarSource[];
  commands?: PromptBarCommand[];
  models?: PromptBarModel[];
  defaultModel?: string;
  efforts?: string[];
  defaultEffort?: string;
  onEffortChange?: (effort: string) => void;
  onModelChange?: (key: string) => void;
  /** Select a catalog model AND its reasoning tier in one action. */
  onModelChoice?: (key: string, effort: string) => void;
  busy?: boolean;
  onSend?: (text: string, detail: PromptBarSendDetail) => void;
  onStop?: () => void;
  onAttach?: () => string | string[] | void | Promise<string | string[] | void>;
  onDictate?: () => string | void | Promise<string | void>;
  /** Controlled draft — mirrors Chat's `input` state (suggestions/skill inserts). */
  value?: string;
  onChange?: (value: string) => void;
  /** External owner for the textarea element (caret-aware inserts). */
  inputRef?: React.RefObject<HTMLTextAreaElement>;
  /** Hide the sources (+) button — the host renders its own attach menu. */
  showPlus?: boolean;
  /** Host element rendered at the left of the footer (its own attach menu) —
   *  takes precedence over the internal + button. */
  leftSlot?: React.ReactNode;
  /** Host node rendered under the model-menu rows (e.g. a "Save current as
   *  preset…" action). Only shown while the model menu is open. */
  modelMenuFooter?: React.ReactNode;
  /** Extra send enablement (e.g. attachments staged outside the bar). */
  extraCanSend?: boolean;
  /** Host-owned attachment chips rendered inside the field (overrides the
   *  bar's internal name-only chips; removal routes to `onRemoveChip`). */
  chips?: PromptBarChip[];
  onRemoveChip?: (key: string) => void;
  background?: string;
  color?: string;
  menuBackground?: string;
  sparkColor?: string;
  sparkBoost?: number;
  width?: number;
  radius?: number;
  maxRows?: number;
  morphDuration?: number;
  squash?: number;
  tilt?: number;
  pressScale?: number;
  className?: string;
}

type Row = {
  key: string;
  name: string;
  description?: string;
  tag?: string;
  group?: string;
  search?: string;
  efforts?: string[];
  icon?: ReactNode | IconSvgElement;
  attach?: boolean;
};

/// Wire tier → display label for per-model reasoning in the catalog.
const EFFORT_LABELS: Record<string, string> = {
  none: 'None',
  minimal: 'Minimal',
  low: 'Low',
  medium: 'Medium',
  high: 'High',
  xhigh: 'Extra',
  max: 'Max',
};
const effortLabelOf = (wire: string): string => EFFORT_LABELS[wire.toLowerCase()] ?? wire;
type Token = { kind: 'at' | 'slash'; query: string; start: number };
type Latest = Pick<
  PromptBarProps,
  'onSend' | 'onStop' | 'onAttach' | 'onDictate' | 'onEffortChange' | 'onModelChange' | 'onModelChoice' | 'onRemoveChip'
>;
type Spark = {
  x: number;
  y: number;
  r: number;
  vy: number;
  sway: number;
  phase: number;
  life: number;
  span: number;
};

interface SendGlyphProps {
  busy: boolean;
}
const LINE = 22;
const EDGE = 11;

const DEFAULT_SOURCES: PromptBarSource[] = [
  {
    key: 'files',
    name: 'Photos & files',
    description: 'Upload from this device',
    icon: Attachment01Icon,
    attach: true
  },
  { key: 'web', name: 'Web search', description: 'Live results', icon: Globe02Icon },
  { key: 'sales', name: 'Sales data', description: 'Revenue and churn', icon: ChartLineData01Icon },
  { key: 'docs', name: 'Documents', description: 'Specs, notes, briefs', icon: File02Icon },
  { key: 'mail', name: 'Mail', description: 'Read and draft mail', icon: Mail01Icon },
  { key: 'calendar', name: 'Calendar', description: 'Events and availability', icon: Calendar03Icon }
];
const DEFAULT_COMMANDS: PromptBarCommand[] = [
  { key: 'summarize', name: '/summarize', description: 'Digest the thread so far' },
  { key: 'compare', name: '/compare', description: 'Two options side by side' },
  { key: 'draft', name: '/draft', description: 'Write a first version' },
  { key: 'explain', name: '/explain', description: 'A plain-language walkthrough' },
  { key: 'tasks', name: '/tasks', description: 'Turn this into a to-do list' }
];
const DEFAULT_MODELS: PromptBarModel[] = [
  { key: 'nova-3', name: 'Nova 3', tag: 'Flagship' },
  { key: 'nova-mini', name: 'Nova Mini', tag: 'Fast' },
  { key: 'nova-2', name: 'Nova 2', tag: 'Legacy' }
];
const DEFAULT_EFFORTS = ['Low', 'Medium', 'High', 'Extra', 'Max'];

const parseToken = (draft: string): Token | null => {
  const m = /(^|\s)([@/])([\w-]*)$/.exec(draft);
  if (!m) return null;
  return { kind: m[2] === '@' ? 'at' : 'slash', query: m[3].toLowerCase(), start: m.index + m[1].length };
};

const renderIcon = (icon: ReactNode | IconSvgElement, size: number) =>
  isValidElement(icon) ? icon : <HugeiconsIcon icon={icon as IconSvgElement} size={size} strokeWidth={1.8} />;

/// Canvas 2D cannot parse `var(--x)` — resolve through a probe element so the
/// spark particles paint with the real token color instead of invalid-paint
/// fallback black (invisible on the dark field).
const resolveCanvasColor = (value: string): string => {
  if (!value.includes('var(')) return value;
  const probe = document.createElement('i');
  probe.style.color = value;
  probe.style.position = 'fixed';
  probe.style.visibility = 'hidden';
  document.body.appendChild(probe);
  const resolved = getComputedStyle(probe).color || value;
  probe.remove();
  return resolved;
};

/**
 * Send / stop glyph. Instead of an up-arrow, idle shows a crisp enter-key
 * (↵) badge; busy cross-fades to a stop square. Same circular button shape,
 * mini scale+fade animation (React Bits style) toggled via `data-busy`.
 */
function SendGlyph(_props: SendGlyphProps) {
  return (
    <span className="prompt-bar__glyph-wrap" aria-hidden="true">
      <svg
        className="prompt-bar__glyph prompt-bar__glyph--send"
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth="2"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <path d="M19 7v5a3 3 0 0 1-3 3H6" />
        <path d="M9.5 11.5 6 15l3.5 3.5" />
      </svg>
      <svg
        className="prompt-bar__glyph prompt-bar__glyph--stop"
        viewBox="0 0 24 24"
        fill="currentColor"
      >
        <rect x="7" y="7" width="10" height="10" rx="2" />
      </svg>
    </span>
  );
}

const PromptBar: React.FC<PromptBarProps> = ({
  placeholder = 'Ask anything',
  sources = DEFAULT_SOURCES,
  commands = DEFAULT_COMMANDS,
  models = DEFAULT_MODELS,
  defaultModel = '',
  efforts = DEFAULT_EFFORTS,
  defaultEffort = '',
  onEffortChange,
  onModelChange,
  onModelChoice,
  busy = false,
  onSend,
  onStop,
  onAttach,
  onDictate,
  value,
  onChange,
  inputRef: inputRefProp,
  showPlus = true,
  leftSlot,
  modelMenuFooter,
  extraCanSend = false,
  chips,
  onRemoveChip,
  background = '#27272a',
  color = '#f5f5f5',
  menuBackground = '#323236',
  sparkColor = '#b39dff',
  sparkBoost = 1,
  width = 400,
  radius = 16,
  maxRows = 5,
  pressScale = 0.96,
  className = ''
}) => {
  const reduce = useReducedMotion();
  const rootRef = useRef<HTMLDivElement>(null);
  const innerInputRef = useRef<HTMLTextAreaElement>(null);
  const inputRef = inputRefProp ?? innerInputRef;
  const glowRef = useRef<HTMLSpanElement>(null);
  const sparkRef = useRef<HTMLCanvasElement>(null);
  const typing = useRef({ energy: 0, strokes: 0 });
  const boost = useRef(sparkBoost);
  boost.current = sparkBoost;
  const rowRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const lastOpen = useRef<string | null>(null);
  const dictation = useRef(0);
  const latest = useRef<Latest>({});
  latest.current = { onSend, onStop, onAttach, onDictate, onEffortChange, onModelChange, onModelChoice, onRemoveChip };

  const [innerDraft, setInnerDraft] = useState('');
  const draft = value !== undefined ? value : innerDraft;
  const setDraft = (next: string) => {
    setInnerDraft(next);
    onChange?.(next);
  };
  const [attachments, setAttachments] = useState<string[]>([]);
  const [modelKey, setModelKey] = useState(defaultModel);
  const [plusOpen, setPlusOpen] = useState(false);
  const [modelOpen, setModelOpen] = useState(false);
  const [modelQuery, setModelQuery] = useState('');
  const [effortOpen, setEffortOpen] = useState(false);
  const modelSearchRef = useRef<HTMLInputElement>(null);
  // Anchor the dropdown to the button that opened it: store the trigger's
  // left edge relative to the bar root so the menu opens straight below it.
  const modelBtnRef = useRef<HTMLButtonElement>(null);
  const effortBtnRef = useRef<HTMLButtonElement>(null);
  const [anchorLeft, setAnchorLeft] = useState<number | null>(null);
  const [anchorFlip, setAnchorFlip] = useState(false);
  // The model row clicked in the catalog: it expands inline to show that
  // model's reasoning levels (a slider/stepper) before the menu closes.
  const [expandedModel, setExpandedModel] = useState<string | null>(null);
  // Two-step pick: after choosing a model with reasoning tiers, the compact
  // effort popover opens for THAT model (its own tier list, not the previous
  // model's), letting you pick the reasoning level right after.
  const [effortTiers, setEffortTiers] = useState<string[] | null>(null);
  const [effortModelName, setEffortModelName] = useState<string | null>(null);
  const [effortModelKey, setEffortModelKey] = useState<string | null>(null);
  const [effortIndex, setEffortIndex] = useState(() => {
    const i = efforts.indexOf(defaultEffort);
    return i >= 0 ? i : Math.max(0, Math.floor((efforts.length - 1) / 2));
  });
  // The host owns the selected model/effort — follow external switches
  // (Settings, header badge) and clamp the effort cursor to the list.
  useEffect(() => {
    setModelKey(defaultModel);
  }, [defaultModel]);
  useEffect(() => {
    // While the model's reasoning popover is open, the active tier list is
    // THAT model's own (raw wire tiers). Syncing against the host's older —
    // often shorter — label list is what snapped the slider straight back
    // the moment you dragged it to Max.
    if (effortOpen && effortTiers) {
      const tiers = effortTiers;
      setEffortIndex(prev => {
        const i = tiers.findIndex(w => effortLabelOf(w) === defaultEffort);
        if (i >= 0) return i;
        return Math.max(0, Math.min(prev, tiers.length - 1));
      });
      return;
    }
    setEffortIndex(prev => {
      const i = efforts.indexOf(defaultEffort);
      if (i >= 0) return i;
      return Math.max(0, Math.min(prev, efforts.length - 1));
    });
  }, [efforts, defaultEffort, effortTiers, effortOpen]);
  const [dismissed, setDismissed] = useState(false);
  const [active, setActive] = useState(0);
  const [listening, setListening] = useState(false);
  const [pressed, setPressed] = useState(false);

  const model = models.find(m => m.key === modelKey) ?? models[0];
  const rawToken = dismissed ? null : parseToken(draft);
  // Empty source/command lists are valid (host renders its own + menu) —
  // don't pop an empty "No matches" box when @ or / is typed.
  const token =
    rawToken &&
    ((rawToken.kind === 'at' && sources.length > 0) || (rawToken.kind === 'slash' && commands.length > 0))
      ? rawToken
      : null;
  const open = plusOpen ? 'at' : (token?.kind ?? (modelOpen ? 'model' : effortOpen ? 'effort' : null));
  const query = plusOpen ? '' : (modelOpen ? modelQuery : (token?.query ?? ''));
  const list = useMemo<Row[]>(() => {
    if (open === 'at') return sources.filter(s => s.name.toLowerCase().includes(query));
    if (open === 'slash') return commands.filter(c => c.name.replace(/^\//, '').toLowerCase().startsWith(query));
    if (open === 'model') {
      const q = query.trim().toLowerCase();
      if (!q) return models;
      return models.filter(m =>
        `${m.name} ${m.tag ?? ''} ${m.description ?? ''} ${m.group ?? ''} ${m.search ?? ''}`
          .toLowerCase()
          .includes(q),
      );
    }
    return [];
  }, [open, query, sources, commands, models]);
  const cursor = Math.min(active, Math.max(0, list.length - 1));
  const canSend = draft.trim().length > 0 || attachments.length > 0 || extraCanSend;
  const armed = busy || canSend;
  const level = efforts[effortIndex] ?? '';
  const maxed = efforts.length > 1 && effortIndex === efforts.length - 1;
  const activeTiers = effortOpen && effortTiers ? effortTiers : efforts;
  const activeEffortIdx = Math.min(effortIndex, Math.max(0, activeTiers.length - 1));
  const menuLevel = activeTiers[activeEffortIdx] ?? '';

  const focusInput = () => inputRef.current?.focus({ preventScroll: true });
  const closeMenus = useCallback(() => {
    setPlusOpen(false);
    setModelOpen(false);
    setModelQuery('');
    setEffortOpen(false);
    setEffortTiers(null);
    setEffortModelName(null);
    setEffortModelKey(null);
  }, []);

  // Focus the search field inside the model catalog when it opens.
  useEffect(() => {
    if (!modelOpen) return;
    const id = window.setTimeout(() => modelSearchRef.current?.focus(), 30);
    return () => window.clearTimeout(id);
  }, [modelOpen]);

  // Anchor the menu under its trigger button (falls back to the root's left
  // edge when the trigger isn't mounted yet). Clamp so the dropdown never
  // spills off the right edge of the viewport, and flip it UPWARD when the
  // composer sits near the bottom (after a prompt is sent it leaves the
  // vertical centre, so a downward menu would fall off-screen).
  const anchorTo = useCallback((el: HTMLElement | null, menuWidth: number, menuHeight: number) => {
    const root = rootRef.current;
    if (!el || !root) {
      setAnchorLeft(null);
      setAnchorFlip(false);
      return;
    }
    const r = root.getBoundingClientRect();
    const b = el.getBoundingClientRect();
    // Clamp to the CHAT CARD, not the window: the right dock sits between the
    // chat card and the window edge, so a window-based clamp let the menu run
    // into (and get clipped by) the Workspace/Agents panel.
    const card = (root.closest('.mv-chat-card') as HTMLElement | null) ?? document.documentElement;
    const cr = card.getBoundingClientRect();
    const leftLimit = Math.max(0, cr.left + 10 - r.left);
    const rightLimit = Math.max(leftLimit, Math.min(window.innerWidth - 12, cr.right - 10) - r.left);
    const desired = b.left - r.left;
    const maxLeft = Math.max(leftLimit, rightLimit - menuWidth);
    setAnchorLeft(Math.round(Math.min(Math.max(desired, leftLimit), maxLeft)));
    const spaceBelow = window.innerHeight - b.bottom;
    const spaceAbove = b.top;
    // Flip up only when it doesn't fit below AND above is the roomier side —
    // i.e. once the composer has left the vertical centre for the bottom.
    setAnchorFlip(spaceBelow < menuHeight + 16 && spaceAbove >= spaceBelow);
  }, []);

  useLayoutEffect(() => {
    const glow = glowRef.current;
    if (!glow || !open) return;
    const row = rowRefs.current[cursor];
    if (!row) {
      glow.style.opacity = '0';
      return;
    }
    const fresh = lastOpen.current !== open;
    lastOpen.current = open;
    if (fresh) glow.style.transition = 'none';
    glow.style.top = `${row.offsetTop}px`;
    glow.style.height = `${row.offsetHeight}px`;
    glow.style.opacity = '1';
    if (fresh) {
      void glow.offsetHeight;
      glow.style.transition = '';
    }
  }, [open, cursor, list]);
  useEffect(() => {
    if (!open) lastOpen.current = null;
  }, [open]);

  useEffect(() => {
    if (!plusOpen && !modelOpen && !effortOpen) return undefined;
    const onDown = (e: globalThis.PointerEvent) => {
      if (!rootRef.current?.contains(e.target as Node)) closeMenus();
    };
    document.addEventListener('pointerdown', onDown);
    return () => document.removeEventListener('pointerdown', onDown);
  }, [plusOpen, modelOpen, effortOpen, closeMenus]);

  useLayoutEffect(() => {
    const el = inputRef.current;
    if (!el) return;
    // Grow with content up to `maxRows`, then scroll. The pill stays a pill
    // at one line and widens vertically into a rounded block as text wraps.
    el.style.height = 'auto';
    const max = LINE * maxRows;
    const next = Math.min(el.scrollHeight, max);
    el.style.height = `${next}px`;
    el.style.overflowY = el.scrollHeight > max + 1 ? 'auto' : 'hidden';
    el.dataset.wrapped = el.scrollHeight > LINE + 1 ? 'true' : undefined;
  }, [draft, maxRows]);

  useEffect(
    () => () => {
      dictation.current += 1;
    },
    []
  );

  useEffect(() => {
    const canvas = sparkRef.current;
    if (!maxed || reduce || !canvas) return undefined;
    const ctx = canvas.getContext('2d');
    if (!ctx) return undefined;
    const paintColor = resolveCanvasColor(sparkColor);
    typing.current.strokes = 0;
    let raf = 0;
    let last = performance.now();
    let w = 0;
    let h = 0;
    let due = 0;
    let speed = 1;
    let pulse = 0;
    const parts: Spark[] = [];
    const resize = () => {
      const rect = canvas.getBoundingClientRect();
      const dpr = Math.min(2, window.devicePixelRatio || 1);
      w = rect.width;
      h = rect.height;
      canvas.width = Math.round(w * dpr);
      canvas.height = Math.round(h * dpr);
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    const spawn = (burst: boolean) => {
      parts.push({
        x: Math.random() * w,
        y: burst ? h * (0.2 + Math.random() * 0.8) : h + 3,
        r: 0.9 + Math.random() * 1.1,
        vy: -(7 + Math.random() * 9),
        sway: (Math.random() - 0.5) * 10,
        phase: Math.random() * Math.PI * 2,
        life: burst ? Math.random() * 1.2 : 0,
        span: 2.4 + Math.random() * 2.4
      });
    };
    const tick = (now: number) => {
      const dt = Math.min(0.05, (now - last) / 1000);
      last = now;
      const typed = typing.current;
      const gain = boost.current;
      typed.energy *= Math.exp(-dt / 0.8);
      pulse *= Math.exp(-dt / 0.16);
      if (typed.strokes > 0) {
        typed.strokes = 0;
        if (gain > 0) pulse = 1;
      }
      const energy = typed.energy * gain;
      speed += (1 + energy * 6 - speed) * (1 - Math.exp(-dt / 0.15));
      due += dt;
      while (due > 0.14) {
        due -= 0.14;
        if (parts.length < 30) spawn(false);
      }
      ctx.clearRect(0, 0, w, h);
      ctx.fillStyle = paintColor;
      ctx.shadowColor = paintColor;
      ctx.shadowBlur = 6 + energy * 10 + pulse * 6;
      for (let i = parts.length - 1; i >= 0; i -= 1) {
        const p = parts[i];
        p.life += dt;
        if (p.life > p.span) {
          parts.splice(i, 1);
          continue;
        }
        const k = p.life / p.span;
        const twinkle = 0.7 + 0.3 * Math.sin((now / 160) * (1 + energy) + p.phase);
        p.y += p.vy * dt * speed;
        if (p.y < -4) {
          p.y = h + 3;
          p.x = Math.random() * w;
        }
        const edge = Math.min(1, Math.max(0, p.y / 14), Math.max(0, (h - p.y) / 14));
        ctx.globalAlpha = Math.min(1, Math.sin(k * Math.PI) * (0.9 + energy * 0.25) * twinkle) * edge;
        ctx.beginPath();
        ctx.arc(
          p.x + Math.sin((now / 900) * (1 + energy * 0.8) + p.phase) * p.sway,
          p.y,
          p.r * twinkle * (1 + energy * 0.35),
          0,
          Math.PI * 2
        );
        ctx.fill();
      }
      raf = requestAnimationFrame(tick);
    };
    resize();
    for (let i = 0; i < 26; i += 1) spawn(true);
    const ro = new ResizeObserver(resize);
    ro.observe(canvas);
    raf = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      ctx.clearRect(0, 0, w, h);
    };
  }, [maxed, reduce, sparkColor]);

  const setEffort = (i: number) => {
    const tiers = effortOpen && effortTiers ? effortTiers : efforts;
    const next = Math.max(0, Math.min(tiers.length - 1, i));
    if (next === effortIndex) return;
    setEffortIndex(next);
    const wire = tiers[next];
    latest.current.onEffortChange?.(effortLabelOf(wire));
    // When the popover belongs to a just-picked catalog model, commit the
    // model + effort together so the host persists the pair.
    if (effortModelKey != null && effortTiers) {
      latest.current.onModelChoice?.(effortModelKey, wire);
    }
  };
  const effortFromPointer = (e: PointerEvent<HTMLDivElement>) => {
    const rect = e.currentTarget.getBoundingClientRect();
    const k = (e.clientX - rect.left - EDGE) / Math.max(1, rect.width - 2 * EDGE);
    setEffort(Math.round(k * (activeTiers.length - 1)));
  };
  const onEffortKey = (e: KeyboardEvent<HTMLDivElement>) => {
    const step =
      e.key === 'ArrowRight' || e.key === 'ArrowUp' ? 1 : e.key === 'ArrowLeft' || e.key === 'ArrowDown' ? -1 : 0;
    if (step) {
      e.preventDefault();
      setEffort(effortIndex + step);
    } else if (e.key === 'Home') {
      e.preventDefault();
      setEffort(0);
    } else if (e.key === 'End') {
      e.preventDefault();
      setEffort(activeTiers.length - 1);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      setEffortOpen(false);
      setEffortTiers(null);
      setEffortModelName(null);
      setEffortModelKey(null);
      focusInput();
    }
  };
  const stepAt = (i: number) => `calc(${EDGE}px + (100% - ${EDGE * 2}px) * ${i / Math.max(1, activeTiers.length - 1)})`;
  const fillAt = (i: number) => (i === activeTiers.length - 1 ? '100%' : `calc(${stepAt(i)} + 7px)`);

  // Reasoning tier selection for an expanded catalog row. Updates the model's
  // effort immediately (the host persists it per model) and keeps the row open
  // so the user can fine-tune before closing.
  const pickCatalogEffort = (row: Row, effort: string) => {
    latest.current.onModelChoice?.(row.key, effort);
  };

  const pick = (row: Row) => {
    if (open === 'model') {
      setModelKey(row.key);
      setModelOpen(false);
      setExpandedModel(null);
      setModelQuery('');
      latest.current.onModelChange?.(row.key);
      const tiers = row.efforts ?? [];
      if (tiers.length > 1) {
        // Step 2: reasoning popover for the model just selected, anchored to
        // the effort chip on the bar. No close-focus so the popover stays open.
        setEffortTiers(tiers);
        setEffortModelName(row.name);
        setEffortModelKey(row.key);
        const idx = Math.max(0, tiers.findIndex(e => effortLabelOf(e) === level));
        setEffortIndex(idx);
        anchorTo(effortBtnRef.current, 300, 260);
        setEffortOpen(true);
      } else {
        focusInput();
      }
      return;
    }
    const head = token ? draft.slice(0, token.start) : draft;
    if (row.attach) {
      setDraft(head);
      Promise.resolve(latest.current.onAttach?.()).then(files => {
        if (!files) return;
        setAttachments(a => [...a, ...(Array.isArray(files) ? files : [files])]);
      });
    } else if (open === 'at') {
      setDraft(`${head}@${row.name} `);
    } else {
      setDraft(`${head}${row.name} `);
    }
    setPlusOpen(false);
    setDismissed(false);
    focusInput();
  };

  const send = () => {
    if (!canSend || busy) return;
    latest.current.onSend?.(draft.trim(), { attachments, model, effort: level });
    setDraft('');
    setAttachments([]);
    setDismissed(false);
    closeMenus();
    focusInput();
  };

  const toggleListen = () => {
    if (listening) {
      dictation.current += 1;
      setListening(false);
      return;
    }
    const seq = ++dictation.current;
    setListening(true);
    Promise.resolve(latest.current.onDictate?.()).then(
      text => {
        if (seq !== dictation.current) return;
        setListening(false);
        if (text) setDraft(draft.trim() ? `${draft.trimEnd()} ${text}` : text);
        focusInput();
      },
      () => {
        if (seq === dictation.current) setListening(false);
      }
    );
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (open && list.length) {
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        setActive((cursor + (e.key === 'ArrowDown' ? 1 : list.length - 1)) % list.length);
        return;
      }
      if ((e.key === 'Enter' && !e.shiftKey) || e.key === 'Tab') {
        e.preventDefault();
        pick(list[cursor]);
        return;
      }
    }
    if (e.key === 'Escape') {
      if (open) {
        e.preventDefault();
        setDismissed(true);
        closeMenus();
      }
      return;
    }
    if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
      e.preventDefault();
      send();
    }
  };

  const down = (e: PointerEvent<HTMLButtonElement>) => {
    if (e.button !== 0 || !armed) return;
    setPressed(true);
  };
  const up = () => setPressed(false);

  return (
    <div
      ref={rootRef}
      className={`prompt-bar${className ? ` ${className}` : ''}`}
      data-busy={busy ? '' : undefined}
      data-max={maxed ? '' : undefined}
      style={
        {
          '--pb-bg': background,
          '--pb-ink': color,
          '--pb-menu': menuBackground,
          '--pb-w': `${width}px`,
          '--pb-radius': `${radius}px`,
          '--pb-spark': sparkColor,
          '--pb-press': pressScale
        } as CSSProperties
      }
    >
      {open ? (
        <div
          className="prompt-bar__menu"
          role={open === 'effort' ? 'dialog' : 'listbox'}
          aria-label={
            open === 'at' ? 'Sources' : open === 'slash' ? 'Commands' : open === 'model' ? 'Models' : 'Thinking level'
          }
          data-kind={open}
          style={open === 'model' || open === 'effort'
            ? {
                left: anchorLeft == null ? undefined : `${anchorLeft}px`,
                right: 'auto',
                // Flip above the trigger when the composer is low on screen.
                ...(anchorFlip
                  ? { bottom: 'calc(100% + 8px)', top: 'auto', transformOrigin: 'bottom left' }
                  : { top: 'calc(100% + 8px)', bottom: 'auto', transformOrigin: 'top left' }),
                ...(open === 'effort' ? { width: '300px' } : {}),
              }
            : undefined}
        >
          {open === 'effort' ? (
            <>
              <div className="prompt-bar__effort-head">
                <span className="prompt-bar__effort-title" title="Higher reasoning levels think longer before answering">
                  <HugeiconsIcon icon={SparklesIcon} size={13} strokeWidth={2} />
                </span>
                <div className="prompt-bar__effort-headtext">
                  <span className="prompt-bar__effort-level" aria-live="polite">{level || effortLabelOf(efforts[0] ?? '')}</span>
                  {effortModelName && (
                    <span className="prompt-bar__effort-model mono" title={effortModelName}>
                      {effortModelName}
                    </span>
                  )}
                </div>
                <button
                  type="button"
                  className="prompt-bar__effort-help"
                  title="Reset reasoning level"
                  aria-label="Reset reasoning level"
                  onMouseDown={e => e.preventDefault()}
                  onClick={() => setEffort(0)}
                >
                  <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
                    <path d="M3 12a9 9 0 1 0 3-6.7L3 8" />
                    <path d="M3 3v5h5" />
                  </svg>
                </button>
              </div>
              <div
                className="prompt-bar__effort-track"
                role="slider"
                tabIndex={0}
                aria-label="Thinking level"
                aria-valuemin={0}
                aria-valuemax={activeTiers.length - 1}
                aria-valuenow={activeEffortIdx}
                aria-valuetext={menuLevel}
                style={
                  { '--pb-effort-x': stepAt(activeEffortIdx), '--pb-effort-fill': fillAt(activeEffortIdx) } as CSSProperties
                }
                onPointerDown={e => {
                  if (e.button !== 0) return;
                  try {
                    e.currentTarget.setPointerCapture(e.pointerId);
                  } catch {}
                  e.currentTarget.focus({ preventScroll: true });
                  effortFromPointer(e);
                }}
                onPointerMove={e => {
                  if (e.buttons & 1) effortFromPointer(e);
                }}
                onKeyDown={onEffortKey}
              >
                <span className="prompt-bar__effort-fill" />
                {activeTiers.map((label, i) => (
                  <i key={label} className="prompt-bar__effort-dot" style={{ left: stepAt(i) }} />
                ))}
                <span className="prompt-bar__effort-thumb" />
              </div>
              <div className="prompt-bar__effort-ends">
                {activeTiers.map((t, i) => (
                  <span key={t} data-on={i === activeEffortIdx ? '' : undefined}>{effortLabelOf(t)}</span>
                ))}
              </div>
            </>
          ) : (
            <>
              {open === 'model' && (
                <div className="prompt-bar__model-search">
                  {/* Current model details: which provider + model is active,
                      and what it supports, before you pick another. */}
                  <div className="prompt-bar__model-current">
                    <span className="prompt-bar__model-current-dot" aria-hidden="true" />
                    <div className="prompt-bar__model-current-text">
                      <span className="prompt-bar__model-current-provider mono">
                        {model?.group ?? 'Provider'}
                      </span>
                      <span className="prompt-bar__model-current-name mono">{model?.name ?? 'model'}</span>
                    </div>
                    {model?.tag && (
                      <span className="prompt-bar__model-current-tag mono">{model.tag}</span>
                    )}
                    {(model?.efforts?.length ?? 0) > 1 && (
                      <span className="prompt-bar__model-current-tag mono" title="Reasoning effort levels">
                        {level || effortLabelOf(model!.efforts![0])}
                      </span>
                    )}
                  </div>
                  <input
                    ref={modelSearchRef}
                    className="prompt-bar__model-search-input"
                    value={modelQuery}
                    onChange={e => {
                      setModelQuery(e.target.value);
                      setActive(0);
                    }}
                    onKeyDown={e => {
                      if (e.key === 'Escape') {
                        e.preventDefault();
                        setModelOpen(false);
                        setModelQuery('');
                        focusInput();
                      } else if (e.key === 'Enter' && list[cursor]) {
                        e.preventDefault();
                        e.stopPropagation();
                        pick(list[cursor]);
                      } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                        e.preventDefault();
                        e.stopPropagation();
                        setActive(i => (i + (e.key === 'ArrowDown' ? 1 : list.length - 1)) % Math.max(1, list.length));
                      }
                    }}
                    placeholder="Search models or providers…"
                    aria-label="Search models"
                    spellCheck={false}
                    autoComplete="off"
                  />
                </div>
              )}
              {/* The cursor glow pill is positioned from row offsets, which
                  go stale inside the model list's scroll container and leave a
                  dark slab over the wrong rows — the model catalog uses each
                  row's own hover/selected background instead. */}
              {open !== 'model' && (
                <span ref={glowRef} className="prompt-bar__glow" aria-hidden="true" />
              )}
              <div className={open === 'model' ? 'prompt-bar__model-list' : undefined}>
                {list.map((row, i) => {
                  const prev = list[i - 1];
                  const showGroup = open === 'model' && !!row.group && row.group !== prev?.group;
                  const rowEfforts = row.efforts ?? [];
                  const expanded = open === 'model' && expandedModel === row.key && rowEfforts.length > 1;
                  const rowEffortIndex = expanded
                    ? Math.max(0, rowEfforts.findIndex(e => e === level || effortLabelOf(e) === level))
                    : 0;
                  const rowEffortValue = rowEfforts[rowEffortIndex] ?? '';
                  const rowEffortLabel = rowEfforts.length
                    ? effortLabelOf(rowEffortValue)
                    : '';
                  const isSelected = row.key === model?.key;
                  return (
                    <Fragment key={row.key}>
                      {showGroup && (
                        <div className="prompt-bar__group-label mono">{row.group}</div>
                      )}
                      <button
                        ref={el => {
                          rowRefs.current[i] = el;
                        }}
                        type="button"
                        role="option"
                        aria-selected={i === cursor}
                        aria-expanded={expanded || undefined}
                        className={`prompt-bar__row${expanded ? ' prompt-bar__row--expanded' : ''}`}
                        onMouseDown={e => e.preventDefault()}
                        onPointerEnter={() => setActive(i)}
                        onClick={() => pick(row)}
                      >
                        {open === 'at' ? <span className="prompt-bar__row-icon">{renderIcon(row.icon, 15)}</span> : null}
                        <span className="prompt-bar__row-name">{row.name}</span>
                        {row.description ? <span className="prompt-bar__row-desc">{row.description}</span> : null}
                        {open === 'model' ? (
                          <>
                            {rowEfforts.length > 1 && (
                              <span className="prompt-bar__row-effort-chip">
                                {expanded ? rowEffortLabel : isSelected ? level : rowEfforts.length + ' levels'}
                              </span>
                            )}
                            <span className="prompt-bar__row-tag">{row.tag}</span>
                            <span className="prompt-bar__row-check" data-on={isSelected ? '' : undefined}>
                              <HugeiconsIcon icon={Tick02Icon} size={13} strokeWidth={2.5} />
                            </span>
                          </>
                        ) : null}
                      </button>
                      {expanded && (
                        <div
                          className="prompt-bar__model-effort"
                          role="group"
                          aria-label={`Reasoning level for ${row.name}`}
                          onMouseDown={e => e.preventDefault()}
                        >
                          <div className="prompt-bar__model-effort-head">
                            <span className="mono">Reasoning</span>
                            <span className="prompt-bar__model-effort-level mono">{rowEffortLabel}</span>
                            <div className="prompt-bar__model-effort-steps">
                              <button
                                type="button"
                                className="prompt-bar__step-btn"
                                aria-label="Lower reasoning level"
                                disabled={rowEffortIndex <= 0}
                                onMouseDown={e => e.preventDefault()}
                                onClick={() =>
                                  pickCatalogEffort(row, rowEfforts[Math.max(0, rowEffortIndex - 1)] ?? '')
                                }
                              >
                                −
                              </button>
                              <button
                                type="button"
                                className="prompt-bar__step-btn"
                                aria-label="Raise reasoning level"
                                disabled={rowEffortIndex >= rowEfforts.length - 1}
                                onMouseDown={e => e.preventDefault()}
                                onClick={() =>
                                  pickCatalogEffort(
                                    row,
                                    rowEfforts[Math.min(rowEfforts.length - 1, rowEffortIndex + 1)] ?? '',
                                  )
                                }
                              >
                                +
                              </button>
                            </div>
                          </div>
                          <input
                            type="range"
                            className="prompt-bar__model-effort-range"
                            min={0}
                            max={Math.max(0, rowEfforts.length - 1)}
                            step={1}
                            value={rowEffortIndex}
                            aria-label={`Reasoning level for ${row.name}`}
                            onMouseDown={e => e.preventDefault()}
                            onChange={e => {
                              const next = rowEfforts[Number(e.target.value)] ?? '';
                              pickCatalogEffort(row, next);
                            }}
                          />
                          <div className="prompt-bar__model-effort-ends mono">
                            <span>{effortLabelOf(rowEfforts[0] ?? '')}</span>
                            <span>{effortLabelOf(rowEfforts[rowEfforts.length - 1] ?? '')}</span>
                          </div>
                          <button
                            type="button"
                            className="prompt-bar__model-effort-done"
                            onMouseDown={e => e.preventDefault()}
                            onClick={() => {
                              setModelKey(row.key);
                              setModelOpen(false);
                              setExpandedModel(null);
                              latest.current.onModelChange?.(row.key);
                              focusInput();
                            }}
                          >
                            Use {row.name} · {rowEffortLabel}
                          </button>
                        </div>
                      )}
                    </Fragment>
                  );
                })}
              </div>
              {list.length === 0 ? <div className="prompt-bar__empty">No matches for “{query}”</div> : null}
              {open === 'model' && modelMenuFooter ? (
                <div className="prompt-bar__menu-footer">{modelMenuFooter}</div>
              ) : null}
            </>
          )}
        </div>
      ) : null}

      <div
        className="prompt-bar__field"
        role="presentation"
        data-max={maxed ? '' : undefined}
        data-multiline={draft.includes('\n') || draft.length > 46 ? '' : undefined}
        onPointerDown={e => {
          if (e.target === e.currentTarget || e.target === inputRef.current) closeMenus();
        }}
        onClick={e => {
          // Only blank-field clicks focus the textarea. Clicking a picker or
          // button inside the pill must not steal focus — focusing the input
          // fires its onFocus={closeMenus} and would slam the menu shut.
          const t = e.target as HTMLElement;
          if (t.closest('button, input, textarea, select, a, [role="button"]')) return;
          focusInput();
        }}
      >
        <canvas ref={sparkRef} className="prompt-bar__sparks" aria-hidden="true" />
        {chips
          ? chips.length > 0 ? (
              <div className="prompt-bar__chips">
                {chips.map(chip => (
                  <span key={chip.key} className="prompt-bar__chip">
                    <HugeiconsIcon icon={File02Icon} size={12} strokeWidth={2} />
                    <span className="prompt-bar__chip-name">{chip.name}</span>
                    {chip.meta ? <span className="prompt-bar__chip-meta">{chip.meta}</span> : null}
                    <button
                      type="button"
                      className="prompt-bar__chip-x"
                      aria-label={`Remove ${chip.name}`}
                      onClick={() => latest.current.onRemoveChip?.(chip.key)}
                    >
                      <HugeiconsIcon icon={Cancel01Icon} size={10} strokeWidth={2.5} />
                    </button>
                  </span>
                ))}
              </div>
            ) : null
          : attachments.length > 0 ? (
              <div className="prompt-bar__chips">
                {attachments.map((file, i) => (
                  <span key={`${file}-${i}`} className="prompt-bar__chip">
                    <HugeiconsIcon icon={File02Icon} size={12} strokeWidth={2} />
                    <span className="prompt-bar__chip-name">{file}</span>
                    <button
                      type="button"
                      className="prompt-bar__chip-x"
                      aria-label={`Remove ${file}`}
                      onClick={() => setAttachments(a => a.filter((_, j) => j !== i))}
                    >
                      <HugeiconsIcon icon={Cancel01Icon} size={10} strokeWidth={2.5} />
                    </button>
                  </span>
                ))}
              </div>
            ) : null}

        <div className="prompt-bar__bar">
          {leftSlot ??
            (showPlus ? (
              <button
                type="button"
                className="prompt-bar__tool"
                aria-label="Add files and sources"
                aria-expanded={plusOpen}
                data-on={plusOpen ? '' : undefined}
                onMouseDown={e => e.preventDefault()}
                onClick={() => {
                  setModelOpen(false);
                  setEffortOpen(false);
                  setActive(0);
                  setPlusOpen(v => !v);
                  focusInput();
                }}
              >
                <HugeiconsIcon icon={PlusSignIcon} size={16} strokeWidth={2} />
              </button>
            ) : null)}
          <textarea
            ref={inputRef}
            className="prompt-bar__input"
            rows={1}
            value={draft}
            placeholder={listening ? 'Listening…' : placeholder}
            aria-label="Prompt"
            onChange={e => {
              setDraft(e.target.value);
              typing.current.energy = Math.min(1.6, typing.current.energy + 0.22);
              typing.current.strokes = Math.min(4, typing.current.strokes + 1);
              setDismissed(false);
              closeMenus();
              setActive(0);
            }}
            onFocus={closeMenus}
            onKeyDown={onKeyDown}
          />
          {models.length > 0 ? (
            <button
              ref={modelBtnRef}
              type="button"
              className="prompt-bar__pick"
              aria-label="Choose model"
              aria-expanded={modelOpen}
              data-on={modelOpen ? '' : undefined}
              onMouseDown={e => e.preventDefault()}
              onClick={() => {
                const next = !modelOpen;
                setPlusOpen(false);
                setEffortOpen(false);
                setActive(Math.max(0, models.indexOf(model)));
                setExpandedModel(null);
                setModelQuery('');
                setEffortTiers(null);
                setEffortModelName(null);
                setEffortModelKey(null);
                if (next) anchorTo(modelBtnRef.current, 480, 540);
                setModelOpen(next);
              }}
            >
              <span>{model.name}</span>
              <HugeiconsIcon icon={ArrowDown01Icon} size={12} strokeWidth={2.4} />
            </button>
          ) : null}
          {efforts.length > 0 ? (
            <button
              ref={effortBtnRef}
              type="button"
              className="prompt-bar__pick"
              aria-label="Choose thinking level"
              aria-expanded={effortOpen}
              data-on={effortOpen ? '' : undefined}
              data-max={maxed ? '' : undefined}
              onMouseDown={e => e.preventDefault()}
              onClick={() => {
                const next = !effortOpen;
                setPlusOpen(false);
                setModelOpen(false);
                if (next) {
                  // Opened directly from the chip: use the host's current
                  // model tiers, not a previously picked model's pending list.
                  setEffortTiers(null);
                  setEffortModelName(null);
                  setEffortModelKey(null);
                  anchorTo(effortBtnRef.current, 300, 260);
                }
                setEffortOpen(next);
              }}
            >
              <HugeiconsIcon icon={SparklesIcon} size={13} strokeWidth={2} />
              <span>{level}</span>
            </button>
          ) : null}
          <span className="prompt-bar__spacer" />
          {onDictate ? (
            <button
              type="button"
              className="prompt-bar__tool"
              aria-label={listening ? 'Stop dictation' : 'Dictate'}
              aria-pressed={listening}
              data-on={listening ? '' : undefined}
              onMouseDown={e => e.preventDefault()}
              onClick={toggleListen}
            >
              {listening ? (
                <span className="prompt-bar__eq" aria-hidden="true">
                  <i />
                  <i />
                  <i />
                </span>
              ) : (
                <HugeiconsIcon icon={Mic01Icon} size={15} strokeWidth={2} />
              )}
            </button>
          ) : null}
          <button
            type="button"
            className="prompt-bar__send"
            disabled={!armed}
            aria-label={busy ? 'Stop' : 'Send'}
            data-armed={armed ? '' : undefined}
            data-pressed={pressed ? '' : undefined}
            onMouseDown={e => e.preventDefault()}
            onPointerDown={down}
            onPointerUp={up}
            onPointerCancel={up}
            onPointerLeave={up}
            onClick={() => {
              if (busy) latest.current.onStop?.();
              else send();
            }}
          >
            <SendGlyph busy={busy} />
          </button>
        </div>
      </div>
    </div>
  );
};

export default PromptBar;



