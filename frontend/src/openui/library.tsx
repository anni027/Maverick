/**
 * Maverick generative-UI component library for OpenUI Lang.
 *
 * The agent emits these components inside ```openui-lang fenced blocks
 * (inline mode). `splitOpenUiSegments` carves a chat message into
 * prose segments (rendered by MarkdownRenderer) and UI segments
 * (rendered by OpenUI's <Renderer> with this library).
 *
 * Styling uses the app's CSS variables exclusively, so light/dark
 * theming follows automatically.
 */
import {
  ActionEvent,
  FormNameContext,
  Library,
  Renderer,
  createLibrary,
  defineComponent,
  useFormName,
  useIsStreaming,
  useSetFieldValue,
  useTriggerAction,
} from '@openuidev/react-lang';
import { z } from 'zod';
import React from 'react';
import MarkdownRenderer from '../components/MarkdownRenderer';
import { EMAIL_DRAFT_PROMPT_SECTION } from './email-routing';

export type { ActionEvent };

/** Artifact-preview handler type shared with MarkdownRenderer. */
export type OpenArtifactFn = (a: { language: string; code: string; title: string }) => void;

/**
 * How prose reaches the `Markdown` component without going through the
 * language: the client renders the constant program `root = Markdown()` and
 * hands the actual text down this context.
 *
 * The model can't be trusted to escape a whole markdown document into a
 * string literal (token cost + corruption risk), and re-parsing a giant
 * escaped literal every stream tick would be slower than the memoized
 * markdown engine we already have. Context side-channels the text instead:
 * the program string never changes, so the parser is a no-op per tick and
 * only the markdown engine re-runs — exactly today's cost.
 */
export interface MarkdownTextValue {
  /** Message prose for this segment (empty for UI segments). */
  text: string;
  /** Streaming flag forwarded to MarkdownRenderer (skips KaTeX per tick). */
  streaming?: boolean;
  /** Open-artifact handler (functions can't cross the wire as props). */
  onOpenArtifact?: OpenArtifactFn;
}

export const MarkdownTextContext = React.createContext<MarkdownTextValue>({ text: '' });

const card: React.CSSProperties = {
  background: 'var(--panel)',
  border: '1px solid var(--line)',
  borderRadius: 'var(--radius)',
  padding: '12px 14px',
};

/* ------------------------------------------------------------------ */
/* Static components                                                   */
/* ------------------------------------------------------------------ */

const Callout = defineComponent({
  name: 'Callout',
  description:
    'A highlighted note box. kind: info (neutral), success (green), warning (amber), error (red). Use for tips, warnings, and important asides.',
  props: z.object({
    kind: z.enum(['info', 'success', 'warning', 'error']).describe('Visual tone of the box'),
    title: z.string().optional().describe('Optional bold heading'),
    text: z.string().describe('Body text (plain, no markdown)'),
  }),
  component: ({ props }) => {
    const accent =
      props.kind === 'success'
        ? 'var(--ok)'
        : props.kind === 'warning'
          ? 'var(--warn)'
          : props.kind === 'error'
            ? 'var(--error)'
            : 'var(--link)';
    return (
      <div style={{ ...card, borderLeft: `3px solid ${accent}` }}>
        {props.title ? (
          <div style={{ fontWeight: 600, marginBottom: 4, color: 'var(--text)' }}>{props.title}</div>
        ) : null}
        <div style={{ color: 'var(--text)', fontSize: 14, whiteSpace: 'pre-wrap' }}>{props.text}</div>
      </div>
    );
  },
});

const Stat = defineComponent({
  name: 'Stat',
  description: 'A single KPI tile: a label with a big value and an optional delta (e.g. "+12%").',
  props: z.object({
    label: z.string().describe('Small caption above the value'),
    value: z.string().describe('The headline value'),
    delta: z.string().optional().describe('Optional change indicator, e.g. "+12% vs last week"'),
  }),
  component: ({ props }) => (
    <div style={{ ...card, minWidth: 140 }}>
      <div style={{ fontSize: 12, color: 'var(--muted)', marginBottom: 2 }}>{props.label}</div>
      <div style={{ fontSize: 22, fontWeight: 650, color: 'var(--text)' }}>{props.value}</div>
      {props.delta ? <div style={{ fontSize: 12, color: 'var(--ok-text)', marginTop: 2 }}>{props.delta}</div> : null}
    </div>
  ),
});

const Table = defineComponent({
  name: 'Table',
  description: 'A data table. columns are headers; each row must have exactly one cell per column.',
  props: z.object({
    columns: z.array(z.string()).describe('Header labels'),
    rows: z.array(z.array(z.string())).describe('Data rows, one string per column'),
  }),
  component: ({ props }) => (
    <div style={{ ...card, padding: 0, overflowX: 'auto' }}>
      <table style={{ width: '100%', borderCollapse: 'collapse', fontSize: 13 }}>
        <thead>
          <tr>
            {props.columns.map((c, i) => (
              <th
                key={i}
                style={{
                  textAlign: 'left',
                  padding: '8px 12px',
                  color: 'var(--muted)',
                  fontWeight: 600,
                  borderBottom: '1px solid var(--line)',
                  whiteSpace: 'nowrap',
                }}
              >
                {c}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {props.rows.map((row, i) => (
            <tr key={i}>
              {props.columns.map((_, j) => (
                <td
                  key={j}
                  style={{
                    padding: '8px 12px',
                    color: 'var(--text)',
                    borderBottom: i === props.rows.length - 1 ? 'none' : '1px solid var(--line)',
                  }}
                >
                  {row[j] ?? ''}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  ),
});

const BarChart = defineComponent({
  name: 'BarChart',
  description: 'A simple vertical bar chart. labels and values must have equal length.',
  props: z.object({
    title: z.string().optional().describe('Optional chart title'),
    labels: z.array(z.string()).describe('One label per bar'),
    values: z.array(z.number()).describe('One numeric value per bar'),
  }),
  component: ({ props }) => {
    const n = Math.max(props.labels.length, props.values.length, 1);
    const max = Math.max(1, ...props.values);
    const W = 560;
    const H = 220;
    const padL = 8;
    const padB = 28;
    const gap = 10;
    const bw = Math.max(8, (W - padL * 2 - gap * (n - 1)) / n);
    return (
      <div style={card}>
        {props.title ? <div style={{ fontWeight: 600, marginBottom: 8, color: 'var(--text)' }}>{props.title}</div> : null}
        <svg viewBox={`0 0 ${W} ${H}`} style={{ width: '100%', display: 'block' }} role="img">
          {Array.from({ length: n }, (_, i) => {
            const v = props.values[i] ?? 0;
            const h = Math.max(2, ((H - padB - 12) * v) / max);
            const x = padL + i * (bw + gap);
            const y = H - padB - h;
            return (
              <g key={i}>
                <rect x={x} y={y} width={bw} height={h} rx={4} fill="var(--accent)" opacity={0.85} />
                <text x={x + bw / 2} y={y - 4} textAnchor="middle" fontSize={11} fill="var(--muted)">
                  {v}
                </text>
                <text
                  x={x + bw / 2}
                  y={H - 10}
                  textAnchor="middle"
                  fontSize={11}
                  fill="var(--muted)"
                  style={{ maxWidth: bw + gap }}
                >
                  {(props.labels[i] ?? '').slice(0, 14)}
                </text>
              </g>
            );
          })}
        </svg>
      </div>
    );
  },
});

const Card = defineComponent({
  name: 'Card',
  description: 'A titled content card for a short summary, bio, or grouped facts.',
  props: z.object({
    title: z.string().describe('Card heading'),
    text: z.string().describe('Body text (plain, no markdown)'),
  }),
  component: ({ props }) => (
    <div style={card}>
      <div style={{ fontWeight: 600, marginBottom: 4, color: 'var(--text)' }}>{props.title}</div>
      <div style={{ fontSize: 14, color: 'var(--text)', whiteSpace: 'pre-wrap' }}>{props.text}</div>
    </div>
  ),
});

/* ------------------------------------------------------------------ */
/* Rich visualization components                                       */
/* ------------------------------------------------------------------ */

const SHADES = [1, 0.72, 0.5, 0.34, 0.22, 0.14];

const DonutChart = defineComponent({
  name: 'DonutChart',
  description: 'A donut/ring chart for parts of a whole. segments: label + numeric value.',
  props: z.object({
    title: z.string().optional().describe('Optional chart title'),
    segments: z
      .array(z.object({ label: z.string().describe('Segment label'), value: z.number().describe('Numeric value') }))
      .describe('Segments of the ring'),
    centerLabel: z.string().optional().describe('Small caption in the hole, e.g. total'),
  }),
  component: ({ props }) => {
    const total = Math.max(1, props.segments.reduce((s, x) => s + Math.max(0, x.value), 0));
    const r = 54;
    const c = 2 * Math.PI * r;
    let offset = 0;
    return (
      <div style={card}>
        {props.title ? <div style={{ fontWeight: 600, marginBottom: 8, color: 'var(--text)' }}>{props.title}</div> : null}
        <div style={{ display: 'flex', alignItems: 'center', gap: 18, flexWrap: 'wrap' }}>
          <svg viewBox="0 0 140 140" width={140} height={140} role="img" aria-label={props.title ?? 'donut chart'}>
            <circle cx={70} cy={70} r={r} fill="none" stroke="var(--line)" strokeWidth={16} />
            {props.segments.map((seg, i) => {
              const frac = Math.max(0, seg.value) / total;
              const dash = frac * c;
              const el = (
                <circle
                  key={i}
                  cx={70}
                  cy={70}
                  r={r}
                  fill="none"
                  stroke="var(--accent)"
                  strokeOpacity={SHADES[i % SHADES.length]}
                  strokeWidth={16}
                  strokeDasharray={`${dash} ${c - dash}`}
                  strokeDashoffset={-offset}
                  transform="rotate(-90 70 70)"
                />
              );
              offset += dash;
              return el;
            })}
            {props.centerLabel ? (
              <text x={70} y={74} textAnchor="middle" fontSize={12} fill="var(--muted)">
                {props.centerLabel}
              </text>
            ) : null}
          </svg>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6, minWidth: 150, flex: 1 }}>
            {props.segments.map((seg, i) => (
              <div key={i} style={{ display: 'flex', alignItems: 'center', gap: 8, fontSize: 12.5, color: 'var(--text)' }}>
                <span
                  style={{
                    width: 10,
                    height: 10,
                    borderRadius: 3,
                    background: 'var(--accent)',
                    opacity: SHADES[i % SHADES.length],
                    flexShrink: 0,
                  }}
                />
                <span style={{ flex: 1, minWidth: 0, overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                  {seg.label}
                </span>
                <span className="mono" style={{ color: 'var(--muted)', fontSize: 11.5 }}>
                  {Math.round((Math.max(0, seg.value) / total) * 100)}%
                </span>
              </div>
            ))}
          </div>
        </div>
      </div>
    );
  },
});

const LineChart = defineComponent({
  name: 'LineChart',
  description: 'A line chart for trends over time. labels and values must have equal length.',
  props: z.object({
    title: z.string().optional().describe('Optional chart title'),
    labels: z.array(z.string()).describe('X-axis labels'),
    values: z.array(z.number()).describe('Y values'),
  }),
  component: ({ props }) => {
    const n = Math.max(props.values.length, 2);
    const max = Math.max(1, ...props.values);
    const min = Math.min(0, ...props.values);
    const W = 560;
    const H = 220;
    const padL = 30;
    const padR = 14;
    const padT = 16;
    const padB = 30;
    const x = (i: number) => padL + (i * (W - padL - padR)) / (n - 1);
    const y = (v: number) => H - padB - ((v - min) / Math.max(1e-6, max - min)) * (H - padT - padB);
    const pts = props.values.map((v, i) => `${x(i)},${y(v)}`).join(' ');
    return (
      <div style={card}>
        {props.title ? <div style={{ fontWeight: 600, marginBottom: 8, color: 'var(--text)' }}>{props.title}</div> : null}
        <svg viewBox={`0 0 ${W} ${H}`} style={{ width: '100%', display: 'block' }} role="img" aria-label={props.title ?? 'line chart'}>
          {[0.25, 0.5, 0.75].map(f => (
            <line key={f} x1={padL} x2={W - padR} y1={padT + f * (H - padT - padB)} y2={padT + f * (H - padT - padB)} stroke="var(--line)" strokeWidth={1} />
          ))}
          <polyline points={pts} fill="none" stroke="var(--accent)" strokeWidth={2.5} strokeLinejoin="round" strokeLinecap="round" />
          {props.values.map((v, i) => (
            <g key={i}>
              <circle cx={x(i)} cy={y(v)} r={3.5} fill="var(--accent)" />
              <text x={x(i)} y={H - 10} textAnchor="middle" fontSize={10.5} fill="var(--muted)">
                {(props.labels[i] ?? '').slice(0, 12)}
              </text>
            </g>
          ))}
        </svg>
      </div>
    );
  },
});

const Progress = defineComponent({
  name: 'Progress',
  description: 'A list of labelled progress bars. value is the filled amount, max is the full amount (default 100).',
  props: z.object({
    title: z.string().optional().describe('Optional title'),
    items: z
      .array(
        z.object({
          label: z.string().describe('Row label'),
          value: z.number().describe('Filled amount'),
          max: z.number().optional().describe('Full amount (default 100)'),
          display: z.string().optional().describe('Text shown at the right, e.g. "72%"'),
        }),
      )
      .describe('Progress rows'),
  }),
  component: ({ props }) => (
    <div style={card}>
      {props.title ? <div style={{ fontWeight: 600, marginBottom: 8, color: 'var(--text)' }}>{props.title}</div> : null}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        {props.items.map((it, i) => {
          const max = it.max && it.max > 0 ? it.max : 100;
          const pct = Math.max(0, Math.min(100, (it.value / max) * 100));
          return (
            <div key={i}>
              <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: 12.5, marginBottom: 4, color: 'var(--text)' }}>
                <span>{it.label}</span>
                <span className="mono" style={{ color: 'var(--muted)', fontSize: 11.5 }}>
                  {it.display ?? `${Math.round(pct)}%`}
                </span>
              </div>
              <div style={{ height: 8, borderRadius: 999, background: 'var(--line)', overflow: 'hidden' }}>
                <div style={{ height: '100%', width: `${pct}%`, borderRadius: 999, background: 'var(--accent)' }} />
              </div>
            </div>
          );
        })}
      </div>
    </div>
  ),
});

const Badges = defineComponent({
  name: 'Badges',
  description: 'A row of small tag pills (skills, topics, keywords).',
  props: z.object({ items: z.array(z.string()).describe('Badge labels') }),
  component: ({ props }) => (
    <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
      {props.items.map((t, i) => (
        <span
          key={i}
          style={{
            fontSize: 12,
            padding: '3px 10px',
            borderRadius: 999,
            border: '1px solid var(--line)',
            background: 'var(--panel-2)',
            color: 'var(--text)',
          }}
        >
          {t}
        </span>
      ))}
    </div>
  ),
});

const KeyValue = defineComponent({
  name: 'KeyValue',
  description: 'A compact label/value fact list (specs, details, metadata).',
  props: z.object({
    title: z.string().optional().describe('Optional title'),
    items: z
      .array(z.object({ label: z.string().describe('Field label'), value: z.string().describe('Field value') }))
      .describe('Label/value pairs'),
  }),
  component: ({ props }) => (
    <div style={card}>
      {props.title ? <div style={{ fontWeight: 600, marginBottom: 8, color: 'var(--text)' }}>{props.title}</div> : null}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
        {props.items.map((it, i) => (
          <div key={i} style={{ display: 'flex', gap: 12, fontSize: 13, borderBottom: i === props.items.length - 1 ? 'none' : '1px solid var(--line)', paddingBottom: 6 }}>
            <span style={{ color: 'var(--muted)', minWidth: 110, flexShrink: 0 }}>{it.label}</span>
            <span style={{ color: 'var(--text)', fontWeight: 500 }}>{it.value}</span>
          </div>
        ))}
      </div>
    </div>
  ),
});

const Steps = defineComponent({
  name: 'Steps',
  description: 'A numbered step-by-step or timeline list.',
  props: z.object({
    title: z.string().optional().describe('Optional title'),
    items: z.array(z.string()).describe('Step texts in order'),
  }),
  component: ({ props }) => (
    <div style={card}>
      {props.title ? <div style={{ fontWeight: 600, marginBottom: 10, color: 'var(--text)' }}>{props.title}</div> : null}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
        {props.items.map((it, i) => (
          <div key={i} style={{ display: 'flex', gap: 10, alignItems: 'flex-start' }}>
            <span
              style={{
                width: 22,
                height: 22,
                borderRadius: '50%',
                background: 'var(--accent)',
                color: 'var(--accent-on)',
                fontSize: 11.5,
                fontWeight: 700,
                display: 'inline-flex',
                alignItems: 'center',
                justifyContent: 'center',
                flexShrink: 0,
              }}
            >
              {i + 1}
            </span>
            <span style={{ fontSize: 13.5, color: 'var(--text)', lineHeight: 1.55, paddingTop: 1 }}>{it}</span>
          </div>
        ))}
      </div>
    </div>
  ),
});

const List = defineComponent({
  name: 'List',
  description: 'A bulleted list of short items.',
  props: z.object({ items: z.array(z.string()).describe('List items') }),
  component: ({ props }) => (
    <ul style={{ ...card, margin: 0, paddingLeft: 26, display: 'flex', flexDirection: 'column', gap: 6 }}>
      {props.items.map((it, i) => (
        <li key={i} style={{ fontSize: 13.5, color: 'var(--text)', lineHeight: 1.55 }}>{it}</li>
      ))}
    </ul>
  ),
});

const Quote = defineComponent({
  name: 'Quote',
  description: 'A quoted passage with an optional source.',
  props: z.object({ text: z.string().describe('Quoted text'), author: z.string().optional().describe('Source/author') }),
  component: ({ props }) => (
    <blockquote style={{ ...card, borderLeft: '3px solid var(--accent)', fontStyle: 'italic', color: 'var(--text)', fontSize: 14 }}>
      <div style={{ whiteSpace: 'pre-wrap' }}>{props.text}</div>
      {props.author ? <div style={{ marginTop: 6, fontSize: 12, color: 'var(--muted)' }}>— {props.author}</div> : null}
    </blockquote>
  ),
});

const Checklist = defineComponent({
  name: 'Checklist',
  description: 'A checklist with done/pending items.',
  props: z.object({
    title: z.string().optional().describe('Optional title'),
    items: z.array(z.object({ text: z.string().describe('Item text'), done: z.boolean().optional().describe('Completed?') })).describe('Checklist items'),
  }),
  component: ({ props }) => (
    <div style={card}>
      {props.title ? <div style={{ fontWeight: 600, marginBottom: 8, color: 'var(--text)' }}>{props.title}</div> : null}
      <div style={{ display: 'flex', flexDirection: 'column', gap: 7 }}>
        {props.items.map((it, i) => (
          <div key={i} style={{ display: 'flex', alignItems: 'flex-start', gap: 9, fontSize: 13.5, color: 'var(--text)' }}>
            <span
              style={{
                width: 16,
                height: 16,
                borderRadius: 5,
                border: it.done ? 'none' : '1.5px solid var(--line-2)',
                background: it.done ? 'var(--accent)' : 'transparent',
                color: 'var(--accent-on)',
                fontSize: 11,
                display: 'inline-flex',
                alignItems: 'center',
                justifyContent: 'center',
                flexShrink: 0,
                marginTop: 2,
              }}
            >
              {it.done ? '✓' : ''}
            </span>
            <span style={{ textDecoration: it.done ? 'line-through' : 'none', opacity: it.done ? 0.65 : 1 }}>{it.text}</span>
          </div>
        ))}
      </div>
    </div>
  ),
});

const ImageBlock = defineComponent({
  name: 'Image',
  description: 'An image with optional caption. Use only with a real, publicly reachable image URL.',
  props: z.object({
    url: z.string().describe('Image URL'),
    alt: z.string().optional().describe('Alt text'),
    caption: z.string().optional().describe('Caption below the image'),
  }),
  component: ({ props }) => (
    <figure style={{ ...card, padding: 8 }}>
      <img src={props.url} alt={props.alt ?? ''} style={{ display: 'block', width: '100%', borderRadius: 10 }} />
      {props.caption ? <figcaption style={{ fontSize: 12, color: 'var(--muted)', padding: '6px 4px 2px' }}>{props.caption}</figcaption> : null}
    </figure>
  ),
});

/* ------------------------------------------------------------------ */
/* Interactive components                                              */
/* ------------------------------------------------------------------ */

const FieldInput: React.FC<{
  field: { name: string; label: string; type: string; options?: string[]; required?: boolean };
}> = ({ field }) => {
  const formName = useFormName();
  const setFieldValue = useSetFieldValue();
  const push = (value: unknown) => setFieldValue(formName, field.type, field.name, value, false);
  const base: React.CSSProperties = {
    width: '100%',
    boxSizing: 'border-box',
    background: 'var(--surface)',
    border: '1px solid var(--line-2)',
    borderRadius: 8,
    padding: '7px 10px',
    fontSize: 14,
    color: 'var(--text)',
    fontFamily: 'var(--font-body)',
  };
  const input =
    field.type === 'textarea' ? (
      <textarea rows={3} required={field.required} onChange={(e) => push(e.target.value)} style={base} />
    ) : field.type === 'select' ? (
      <select required={field.required} defaultValue="" onChange={(e) => push(e.target.value)} style={base}>
        <option value="" disabled>
          Choose…
        </option>
        {(field.options ?? []).map((o) => (
          <option key={o} value={o}>
            {o}
          </option>
        ))}
      </select>
    ) : (
      <input
        type={field.type === 'number' ? 'number' : 'text'}
        required={field.required}
        onChange={(e) => push(field.type === 'number' ? Number(e.target.value) : e.target.value)}
        style={base}
      />
    );
  return (
    <label style={{ display: 'block', marginBottom: 10 }}>
      <span style={{ display: 'block', fontSize: 12, fontWeight: 600, color: 'var(--muted)', marginBottom: 4 }}>
        {field.label}
        {field.required ? ' *' : ''}
      </span>
      {input}
    </label>
  );
};

const Form = defineComponent({
  name: 'Form',
  description:
    'An interactive form. On submit the field values are sent back to the assistant as a new message. type is one of text, number, select, textarea; options is required when type is select.',
  props: z.object({
    name: z.string().describe('Unique form id, e.g. "contact"'),
    fields: z
      .array(
        z.object({
          name: z.string().describe('Field id, e.g. "email"'),
          label: z.string().describe('Human label shown above the input'),
          type: z.enum(['text', 'number', 'select', 'textarea']).describe('Input kind'),
          options: z.array(z.string()).optional().describe('Choices (required for select)'),
          required: z.boolean().optional().describe('Block submit until filled'),
        }),
      )
      .describe('Fields to render, in order'),
    submitLabel: z.string().optional().describe('Submit button text (default "Submit")'),
  }),
  component: ({ props }) => {
    const streaming = useIsStreaming();
    const triggerAction = useTriggerAction();
    return (
      <FormNameContext.Provider value={props.name}>
        <form
          style={card}
          onSubmit={(e) => {
            e.preventDefault();
            void triggerAction(props.submitLabel ?? `Submit ${props.name}`, props.name);
          }}
        >
          <div style={{ fontWeight: 600, marginBottom: 8, color: 'var(--text)', fontSize: 14 }}>
            {props.name}
          </div>
          {props.fields.map((f) => (
            <FieldInput key={f.name} field={f} />
          ))}
          <button
            type="submit"
            disabled={streaming}
            style={{
              background: 'var(--accent)',
              color: 'var(--accent-on)',
              border: 'none',
              borderRadius: 8,
              padding: '8px 16px',
              fontSize: 14,
              fontWeight: 600,
              cursor: streaming ? 'default' : 'pointer',
              opacity: streaming ? 0.5 : 1,
            }}
          >
            {props.submitLabel ?? 'Submit'}
          </button>
        </form>
      </FormNameContext.Provider>
    );
  },
});

const ActionButton = defineComponent({
  name: 'ActionButton',
  description:
    'A standalone button that sends a follow-up message to the assistant when clicked. Use for approve/deny, "show more", or drill-down actions.',
  props: z.object({
    label: z.string().describe('Button text'),
    message: z.string().describe('The message sent to the assistant on click'),
  }),
  component: ({ props }) => {
    const streaming = useIsStreaming();
    const triggerAction = useTriggerAction();
    return (
      <button
        disabled={streaming}
        onClick={() => void triggerAction(props.message)}
        style={{
          background: 'var(--accent)',
          color: 'var(--accent-on)',
          border: 'none',
          borderRadius: 8,
          padding: '8px 16px',
          fontSize: 14,
          fontWeight: 600,
          cursor: streaming ? 'default' : 'pointer',
          opacity: streaming ? 0.5 : 1,
        }}
      >
        {props.label}
      </button>
    );
  },
});

const Markdown = defineComponent({
  name: 'Markdown',
  description:
    'Rich markdown body text (headings, lists, code blocks, math, links). Use when prose must sit beside other components in a layout; message prose outside the fences already renders as markdown automatically.',
  props: z.object({
    content: z.string().optional().describe('Markdown text. Omit to render the surrounding message prose.'),
  }),
  component: ({ props }) => {
    const ctx = React.useContext(MarkdownTextContext);
    // Inline `Markdown("...")` wins (model-authored inside a fence);
    // otherwise fall back to the segment prose side-channelled via context.
    const text = props.content?.trim() ? props.content : ctx.text;
    if (!text) return null;
    return (
      <MarkdownRenderer
        content={text}
        onOpenArtifact={ctx.onOpenArtifact}
        streaming={ctx.streaming}
        animateSentences={!!ctx.streaming}
      />
    );
  },
});

const LEAF_REFS = [
  Callout.ref,
  Stat.ref,
  Table.ref,
  BarChart.ref,
  DonutChart.ref,
  LineChart.ref,
  Progress.ref,
  Badges.ref,
  KeyValue.ref,
  Steps.ref,
  List.ref,
  Quote.ref,
  Checklist.ref,
  ImageBlock.ref,
  Card.ref,
  Form.ref,
  ActionButton.ref,
  Markdown.ref,
];

const Row = defineComponent({
  name: 'Row',
  description: 'Horizontal layout of components side by side (wraps on narrow screens).',
  props: z.object({ children: z.array(z.union(LEAF_REFS as unknown as [any, ...any[]])).describe('Components laid out left to right') }),
  component: ({ props, renderNode }) => (
    <div style={{ display: 'flex', flexDirection: 'row', flexWrap: 'wrap', gap: 10, alignItems: 'stretch' }}>
      {(props.children as unknown[]).map((child, i) => (
        <div key={i} style={{ flex: '1 1 160px', minWidth: 0 }}>
          {renderNode(child)}
        </div>
      ))}
    </div>
  ),
});

const Grid = defineComponent({
  name: 'Grid',
  description: 'Two-column card grid for dashboards / overviews.',
  props: z.object({ children: z.array(z.union(LEAF_REFS as unknown as [any, ...any[]])).describe('Components arranged in a grid') }),
  component: ({ props, renderNode }) => (
    <div style={{ display: 'grid', gridTemplateColumns: 'repeat(auto-fit, minmax(180px, 1fr))', gap: 10 }}>
      {(props.children as unknown[]).map((child, i) => (
        <React.Fragment key={i}>{renderNode(child)}</React.Fragment>
      ))}
    </div>
  ),
});

const Column = defineComponent({
  name: 'Column',
  description: 'Vertical stack layout. Wrap multiple components in root = Column([...]) so all of them render.',
  props: z.object({
    children: z
      .array(z.union([...LEAF_REFS, Row.ref, Grid.ref] as unknown as [any, ...any[]]))
      .describe('Components stacked top to bottom'),
  }),
  component: ({ props, renderNode }) => (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      {(props.children as unknown[]).map((child, i) => (
        <React.Fragment key={i}>{renderNode(child)}</React.Fragment>
      ))}
    </div>
  ),
});

export const maverickLibrary: Library = createLibrary({
  components: [
    Callout,
    Stat,
    Table,
    BarChart,
    DonutChart,
    LineChart,
    Progress,
    Badges,
    KeyValue,
    Steps,
    List,
    Quote,
    Checklist,
    ImageBlock,
    Card,
    Form,
    ActionButton,
    Markdown,
    Row,
    Grid,
    Column,
  ],
  root: 'Column',
});

/* ------------------------------------------------------------------ */
/* Prompt + segmentation helpers                                       */
/* ------------------------------------------------------------------ */

const GENUI_EXAMPLES = [
  'Infographic dashboard:\n```openui-lang\nroot = Column([\n  Markdown("## Q3 performance"),\n  Grid([Stat("Revenue", "$48k", "+12%"), Stat("Users", "12.4k", "+8%"), Stat("Churn", "2.1%", "-0.4%")]),\n  DonutChart("Revenue by region", [{label: "North", value: 45}, {label: "South", value: 30}, {label: "West", value: 25}]),\n  Progress("Goals", [{label: "Revenue", value: 82, display: "82%"}, {label: "New users", value: 64, display: "64%"}]),\n  Steps("Plan", ["Audit current funnel", "Ship pricing test", "Review results"])\n])\n```',
  'Comparison / decision cards:\n```openui-lang\nroot = Column([\n  Markdown("### Option A vs Option B"),\n  Row([Card("Option A", "Cheapest, fastest to ship. Less flexible."), Card("Option B", "More setup, but scales cleanly.")]),\n  Table(["Criteria", "A", "B"], [["Cost", "Low", "Medium"], ["Scale", "Limited", "High"]])\n])\n```',
  'Ask for an email address:\n```openui-lang\nroot = Column([Form("signup", [{name: "email", label: "Email", type: "text", required: true}], "Sign up")])\n```',
];

/** System-prompt block teaching the model when and how to emit generative UI. */
export function generateGenUiPrompt(): string {
  return maverickLibrary.prompt({
    preamble:
      'You are a helpful assistant inside a desktop chat app. Your answers render as rich interactive UI inline in the chat — like ChatGPT canvas cards and infographics.',
    additionalRules: [
      'DEFAULT TO RICH UI. Whenever an answer contains structure — numbers/metrics, comparisons, trends, parts of a whole, steps, plans, checklists, summaries, options, pros/cons, or key facts — emit an infographic/dashboard of components instead of a wall of plain text.',
      'When the user asks for an infographic, dashboard, report, overview, comparison, summary card, or "cards", ALWAYS answer with components. Put a short 1-2 sentence intro as normal markdown outside the fence, then the ```openui-lang block.',
      'Pick the best components: Metric tiles = Stat; side-by-side = Row/Card or Grid; parts of a whole = DonutChart; trends = LineChart; comparisons = BarChart or Table; progress/goals = Progress; ordered steps = Steps; checklists = Checklist; specs/facts = KeyValue; tags = Badges; highlights = Callout; lists = List; quotes = Quote; interactive input = Form or ActionButton.',
      'Use Grid([...]) for 2+ cards/metric tiles (dashboards) and Row([...]) for a quick side-by-side; Column([...]) stacks everything vertically as the root.',
      'Ordinary conversational answers and code debugging stay plain markdown outside fences — do NOT force components into pure prose, but strip data out into cards when present.',
      'Emit components inside ```openui-lang fenced blocks. Explanatory prose goes outside the fences as normal markdown. Markdown("...") renders markdown inside a component layout when prose must sit beside components.',
      'A single bare statement renders on its own; wrap two or more components in root = Column([...]). The statement named root is what renders.',
      'Form and ActionButton interactions arrive back as new user messages — continue the conversation from them naturally.',
      'Keep props short and factual. Never invent data: use values from the conversation or state clearly that figures are illustrative.',
    ],
    examples: GENUI_EXAMPLES,
    inlineMode: true,
    toolCalls: false,
    bindings: false,
  }) + '\n\n' + EMAIL_DRAFT_PROMPT_SECTION;
}

export interface OpenUiSegment {
  kind: 'text' | 'openui';
  /** For openui segments: the raw code inside the fences. */
  body: string;
  /** False while the closing fence is still missing (streaming). */
  complete: boolean;
}

const FENCE_RE = /```openui(?:-lang)?[^\n]*\n([\s\S]*?)(```|$)/gi;

/** Split a chat message into prose segments and ```openui-lang fenced UI segments. */
export function splitOpenUiSegments(text: string): OpenUiSegment[] {
  const segs: OpenUiSegment[] = [];
  FENCE_RE.lastIndex = 0;
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = FENCE_RE.exec(text)) !== null) {
    if (m.index > last) segs.push({ kind: 'text', body: text.slice(last, m.index), complete: true });
    segs.push({ kind: 'openui', body: m[1], complete: m[2] === '```' });
    last = m.index + m[0].length;
  }
  if (last < text.length) segs.push({ kind: 'text', body: text.slice(last), complete: true });
  return segs;
}

/** Parse errors: logged once per change, dev only (the free-tier model does
 *  emit malformed markup; the parser is deliberately permissive). */
const logOpenUiParseErrors = (result: { meta: { errors: unknown[] } } | null) => {
  if (import.meta.env.DEV && result && result.meta.errors.length > 0) {
    // eslint-disable-next-line no-console
    console.debug('[openui] parse errors', result.meta.errors);
  }
};

/** Thin wrapper so message code doesn't touch the Renderer directly. */
export const OpenUiBlock: React.FC<{
  code: string;
  isStreaming: boolean;
  onAction: (event: ActionEvent) => void;
  library?: Library;
}> = ({ code, isStreaming, onAction, library = maverickLibrary }) => (
  <Renderer
    response={'```openui-lang\n' + code + '\n```'}
    library={library}
    isStreaming={isStreaming}
    onAction={onAction}
    onParseResult={logOpenUiParseErrors}
  />
);

/** The whole prose rendering path: one constant program, never re-parsed
 *  (the response string is identical every tick) with the message text
 *  flowing through {@link MarkdownTextContext} instead of a string literal. */
const PROSE_RESPONSE = '```openui-lang\nroot = Markdown()\n```';

/** Render message prose through the OpenUI pipeline (Markdown component).
 *  This is the default path — plain `MarkdownRenderer` is only reachable
 *  with the generative-UI switch turned off. */
export const MarkdownProseBlock: React.FC<{
  text: string;
  isStreaming?: boolean;
  onOpenArtifact?: OpenArtifactFn;
}> = ({ text, isStreaming, onOpenArtifact }) => {
  const value = React.useMemo<MarkdownTextValue>(
    () => ({ text, streaming: isStreaming, onOpenArtifact }),
    [text, isStreaming, onOpenArtifact],
  );
  return (
    <MarkdownTextContext.Provider value={value}>
      <Renderer
        response={PROSE_RESPONSE}
        library={maverickLibrary}
        isStreaming={isStreaming}
        onParseResult={logOpenUiParseErrors}
      />
    </MarkdownTextContext.Provider>
  );
};
