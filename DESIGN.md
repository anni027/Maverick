# Design

<!-- impeccable:design-schema 1 -->

## Visual World

Monochrome Frosted Workspace. A neutral gray-to-white canvas with soft white light, and floating **frosted-glass white** cards (translucent white + backdrop blur + hairline white borders + soft shadows). Strict black-and-white palette: black accents, white surfaces, no warm or colored tones. Assistant replies use an inverted black card with white text so code and prose stand apart from the frosted light surface.

## Palette

### Light Mode (Primary)
- Canvas: `#e9e9ec` with white/gray radial gradients
- Frosted surface / cards: `rgba(255,255,255,0.55)` (chat), `rgba(255,255,255,0.62)` (sidebar/panel), `rgba(255,255,255,0.80)` (raised)
- Hover: `rgba(255,255,255,0.95)`
- Hairline borders: `rgba(0,0,0,0.08)` (inner) / `rgba(255,255,255,0.55)` (card edge)
- Text: `#111113` / muted `#5f6065` / faint `#8e9096`
- Accent: `#111113` (black), gradient `#1c1c1f → #000000`, on-accent `#ffffff`
- Assistant bubble: `#101012` with `#f7f7f8` text
- User bubble: `rgba(255,255,255,0.78)` frosted

### Dark Mode (Black Glass)
- Canvas: `#0b0b0d` with faint white radial light
- Frosted surfaces: `rgba(255,255,255,0.05)` – `rgba(255,255,255,0.09)`
- Borders: `rgba(255,255,255,0.10)` / `rgba(255,255,255,0.20)`
- Text: `#f5f5f6` / muted `#a8aab2` / faint `#7d8089`
- Accent: `#f5f5f6` (white), gradient `#ffffff → #d9d9de`, on-accent `#0b0b0d`
- Assistant bubble: `#f2f2f4` with `#141416` text

Status colors are desaturated (muted red/green) for legibility only.

## Typography

- Body & headings: `Inter`, system-ui, `-apple-system`, `BlinkMacSystemFont`, `sans-serif`.
- Code & terminal: `JetBrains Mono`, `ui-monospace`, `SFMono-Regular`, `monospace`.
- Display: 32px semibold, -0.03em tracking for the empty-state greeting.

## Materials & Elevation

- Frosted cards: 26px radius, `backdrop-filter: blur(22–26px) saturate(1.15)`, 1px white-tinted border, inner top highlight, soft neutral shadow.
- Composer: 26px radius, frosted white, black circular send button.
- Message bubbles: 22–26px radius; user frosted white, assistant solid black (light theme) / frosted white (dark theme).
- Shadows: `0 24px 48px -32px rgba(0,0,0,0.35)` on cards; `0 12px 24px -16px rgba(0,0,0,0.40)` on accent actions.

## Elements & Interaction

1. **Shell**: `.mv-shell` flex row with 14px gutters. Sidebar card, 56px frosted header, chat card, optional 300px workspace card.
2. **Sidebar**: brand lockup, black "New chat" pill, quick nav (Workspace toggle, Settings), grouped history, footer identity card.
3. **Header**: model/preset badge left, centered session title, workspace toggle + new chat + settings right.
4. **Messages**: user bubble right with black avatar; assistant left with logo avatar and inverted black bubble.
5. **Workspace panel**: session workspace path, breadcrumb navigation, folders-first file list with sizes.
6. **Composer**: frosted pill with attachment chips, model/effort chips, plus menu, black circular send.
7. **Settings**: floating frosted panel with black active tab pills.

## Motion

- Cards and menus ease in at 160-220ms.
- Hover lift on accent actions; press scale 0.96-0.99.
- All motion respects `prefers-reduced-motion`.

## Streaming, Titles & Liquid Glass

- **Sentence streaming**: assistant prose reveals complete sentences only. `StreamSentences.tsx` splits the stream at terminal punctuation (outside inline code) and renders each sentence as `.mv-sentence` with a 460ms blur/fade-in; the forming tail is held back so the transcript never writes word by word. The settled render switches to full Markdown.
- **Session titles**: titles are independent of immutable session ids. `set_session_title` updates the title map; the sidebar pencil (or double-click) renames the title and keeps the id/history directory intact.
- **Thinking level stepper**: the composer's thinking menu adds −/plus stepper controls alongside the slider, with live level label and disabled bounds.
- **Liquid glass engine**: `LiquidGlass.tsx` plus `.liquid-glass` in `index.css` — 30px blur/saturate, drifting 240% gradient, bright hairline edge, inner highlights, optional specular sweep. Applied to the sidebar, header, chat card, workspace panel, composer, and artifact drawer. Strictly monochrome.
