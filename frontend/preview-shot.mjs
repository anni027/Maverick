import { chromium } from 'playwright';
import fs from 'node:fs';
import path from 'node:path';

const outDir = 'D:\\grok\\preview';
fs.mkdirSync(outDir, { recursive: true });

const browser = await chromium.launch({
  headless: true,
  executablePath: 'C:\\Users\\User\\AppData\\Local\\ms-playwright\\chromium-1255\\chrome-win64\\chrome.exe',
});

async function shoot(name, theme, mode) {
  const context = await browser.newContext({ viewport: { width: 1440, height: 1000 }, deviceScaleFactor: 1 });
  await context.addInitScript((opts) => {
    window.__THEME__ = opts.theme;
    window.__INCLUDE_MESSAGES__ = opts.includeMessages;
  }, { theme, includeMessages: mode !== 'ready' });
  await context.addInitScript(() => {
    const callbacks = new Map();
    const eventHandlers = new Map();
    let seq = 0;

    const messages = [
      { id: 'm1', role: 'user', content: 'Redesign the chat UI so it feels calm and modern.', timestamp: Date.now() - 3600000 },
      {
        id: 'm2',
        role: 'assistant',
        content:
          "I went with a monochrome frosted-glass direction. White surfaces sit on a soft gray canvas, with black accents and hairline borders.\n\nKey choices:\n- 26px cards with a deep blur and a bright top edge\n- Sentence-by-sentence streaming, so text never reveals word by word\n- A thinking-level stepper in the composer\n\nThe result stays quiet and legible while the glass does the work.",
        timestamp: Date.now() - 3500000,
      },
      { id: 'm3', role: 'user', content: 'Looks good. Let’s test the new thinking stepper.', timestamp: Date.now() - 3400000 },
      {
        id: 'm4',
        role: 'assistant',
        content:
          'The composer now exposes a small minus/plus stepper next to the thinking menu. It adjusts the same reasoning tier as the slider, and the current level is always visible.\n\nTry opening the menu and pressing either button — the label updates immediately, and the next request uses that tier.',
        timestamp: Date.now() - 3300000,
      },
    ];

    const emit = (event, delay = 0) => setTimeout(() => {
      window.__emitAgentEvent('agent-event', { session_id: 'session-demo', event });
    }, delay);

    const emitSubagentDemo = () => {
      emit({ type: 'SubagentStarted', id: 'sub-1', agent: 'researcher', mode: 'read_only', goal: 'Trace how session titles are stored and renamed', budget_turns: 6 }, 60);
      emit({ type: 'SubagentStarted', id: 'sub-2', agent: 'coder', mode: 'edit', goal: 'Add orchestration controls to the right dock', budget_turns: 8 }, 100);
      emit({ type: 'SubagentProgress', id: 'sub-1', turn: 1, kind: 'thinking', label: 'think', detail: 'Reading the session title store and rename path.' }, 220);
      emit({ type: 'SubagentProgress', id: 'sub-1', turn: 2, kind: 'tool_start', label: 'read_file', detail: '{"path":"src-tauri/src/session_store.rs"}' }, 320);
      emit({ type: 'SubagentProgress', id: 'sub-1', turn: 2, kind: 'tool_done', label: 'read_file', detail: 'Successfully read 812 bytes.' }, 420);
      emit({ type: 'SubagentUsage', id: 'sub-1', turn: 2, prompt_tokens: 1210, completion_tokens: 630, total_tokens: 1840, cost_usd: 0.0012 }, 440);
      emit({ type: 'SubagentProgress', id: 'sub-2', turn: 1, kind: 'tool_start', label: 'write_file', detail: '{"path":"src/orchestration.ts"}' }, 470);
      emit({ type: 'SubagentProgress', id: 'sub-2', turn: 1, kind: 'tool_done', label: 'write_file', detail: 'Successfully wrote 618 bytes to src/orchestration.ts' }, 560);
      emit({ type: 'SubagentUsage', id: 'sub-2', turn: 1, prompt_tokens: 1900, completion_tokens: 420, total_tokens: 2320, cost_usd: 0.0019 }, 640);
      emit({ type: 'SubagentCompleted', id: 'sub-1', agent: 'researcher', summary: 'Found the title map and the title-only rename path.', turns_used: 3, cost_usd: 0.0012, total_tokens: 1840, duration_ms: 8400 }, 900);
      emit({ type: 'SubagentUsage', id: 'sub-2', turn: 2, prompt_tokens: 3240, completion_tokens: 940, total_tokens: 4180, cost_usd: 0.0034 }, 1100);
    };

    const provider = {
      id: 'kilo',
      name: 'Kilo AI Gateway',
      model: 'kilo-auto/free',
      kind: 'OpenAi',
      config: { type: 'http', baseUrl: 'https://api.kilo.ai/api/gateway' },
      supports_reasoning_effort: true,
    };

    const workspaceRoot = 'C:\\projects\\maverick-demo';
    const workspaceFiles = [
      { path: 'docs', name: 'docs', is_dir: true, size: null },
      { path: 'docs/architecture.md', name: 'architecture.md', is_dir: false, size: 2480 },
      { path: 'src', name: 'src', is_dir: true, size: null },
      { path: 'src/App.tsx', name: 'App.tsx', is_dir: false, size: 18240 },
      { path: 'src/orchestration.ts', name: 'orchestration.ts', is_dir: false, size: 618 },
      { path: 'README.md', name: 'README.md', is_dir: false, size: 1240 },
    ];

    const baseProfiles = [
      {
        name: 'researcher',
        description: 'Read-only codebase and web research specialist.',
        mode: 'read_only',
        tools: ['read_file', 'list_dir', 'grep', 'web_fetch'],
        disallowed_tools: [],
        model: null,
        reasoning_effort: null,
        max_turns: 8,
        max_tokens: null,
        max_concurrent: null,
        enabled: true,
        scope: 'builtin',
        path: null,
      },
      {
        name: 'reviewer',
        description: 'Read-only code reviewer focused on bugs and edge cases.',
        mode: 'read_only',
        tools: ['read_file', 'list_dir', 'grep'],
        disallowed_tools: [],
        model: null,
        reasoning_effort: null,
        max_turns: 8,
        max_tokens: null,
        max_concurrent: null,
        enabled: true,
        scope: 'builtin',
        path: null,
      },
      {
        name: 'coder',
        description: 'Focused implementation subagent that edits and verifies.',
        mode: 'edit',
        tools: ['read_file', 'write_file', 'grep', 'run_terminal_cmd'],
        disallowed_tools: [],
        model: null,
        reasoning_effort: null,
        max_turns: 10,
        max_tokens: null,
        max_concurrent: null,
        enabled: true,
        scope: 'builtin',
        path: null,
      },
      {
        name: 'general',
        description: 'General-purpose worker for self-contained subtasks.',
        mode: 'edit',
        tools: [],
        disallowed_tools: [],
        model: null,
        reasoning_effort: null,
        max_turns: 10,
        max_tokens: null,
        max_concurrent: null,
        enabled: true,
        scope: 'builtin',
        path: null,
      },
    ];

    let orchestration = {
      max_concurrent_subagents: 4,
      agents: {
        researcher: {
          model: 'kilo-auto/free',
          reasoning_effort: 'medium',
          max_turns: 6,
          max_tokens: 24000,
          max_concurrent: 2,
        },
        coder: { max_turns: 8, max_tokens: 12000 },
      },
    };

    const effectiveProfiles = () =>
      baseProfiles.map((p) => {
        const ov = (orchestration.agents && orchestration.agents[p.name]) || {};
        return {
          ...p,
          model: ov.model ?? p.model,
          reasoning_effort: ov.reasoning_effort ?? p.reasoning_effort,
          max_turns: ov.max_turns ?? p.max_turns,
          max_tokens: ov.max_tokens ?? p.max_tokens,
          max_concurrent: ov.max_concurrent ?? p.max_concurrent,
          enabled: ov.enabled ?? p.enabled,
        };
      });

    window.__TAURI_INTERNALS__ = {
      invoke: (cmd, args = {}) => {
        if (cmd === 'plugin:event|listen') {
          const id = args.handler ?? args.callback;
          eventHandlers.set(args.event, id);
          return id;
        }
        if (cmd === 'plugin:event|unlisten') {
          const id = args.handler ?? args.callback ?? args.id;
          eventHandlers.delete(args.event);
          callbacks.delete(id);
          return null;
        }
        if (cmd === 'plugin:event|emit') return null;
        switch (cmd) {
          case 'get_ui_config':
            return {
              theme: window.__THEME__ || 'light',
              show_tool_calls: false,
              auto_scroll: true,
              compact_mode: false,
              generative_ui: false,
              auto_preview: true,
            };
          case 'list_sessions':
            return ['session-demo', 'session-old'];
          case 'list_session_titles':
            return { 'session-demo': 'Redesigning the chat UI', 'session-old': 'Scratch notes' };
          case 'list_providers':
            return [provider];
          case 'get_default_provider':
            return 'kilo';
          case 'list_model_presets':
            return [];
          case 'list_tools':
            return ['read_file', 'write_file', 'run_terminal_cmd'];
          case 'get_reasoning_profile':
            return { model: 'kilo-auto/free', supported: true, efforts: ['low', 'medium', 'high', 'xhigh', 'max'], source: 'provider-kind' };
          case 'get_budget_config':
            return { spend_cap_usd: null, max_segments: 1 };
          case 'init_session':
            return null;
          case 'set_generative_ui_prompt':
            return null;
          case 'get_session_messages':
            return window.__INCLUDE_MESSAGES__ ? messages : [];
          case 'get_pending_questions':
            return [];
          case 'get_session_workspace':
            return { path: workspaceRoot, is_default: false };
          case 'set_session_workspace':
            return args.path || workspaceRoot;
          case 'set_default_workspace':
            return args.path || workspaceRoot;
          case 'list_recent_workspaces':
            return [workspaceRoot, 'C:\\projects\\atlas-app', 'C:\\projects\\signal-dashboard', '/home/dev/notes'];
          case 'list_workspace_files':
            if (args.path === 'docs') return workspaceFiles.filter((f) => f.path.startsWith('docs'));
            if (args.path === 'src') return workspaceFiles.filter((f) => f.path.startsWith('src'));
            return workspaceFiles;
          case 'get_orchestration_config':
            return JSON.parse(JSON.stringify(orchestration));
          case 'set_orchestration_config':
            orchestration = JSON.parse(JSON.stringify(args.orchestration || orchestration));
            return JSON.parse(JSON.stringify(orchestration));
          case 'list_agent_profiles':
            return effectiveProfiles();
          case 'get_config':
            return {};
          case 'send_message':
            // Keep the run in flight so the subagent cards and orchestration
            // panel stay live while the events arrive.
            return new Promise(() => setTimeout(emitSubagentDemo, 150));
          default:
            return null;
        }
      },
      listen: (event, handler) => {
        const id = ++seq;
        callbacks.set(id, handler);
        eventHandlers.set(event, id);
        return () => {
          eventHandlers.delete(event);
          callbacks.delete(id);
        };
      },
      unlisten: () => {},
      transformCallback: (fn) => {
        const id = ++seq;
        callbacks.set(id, fn);
        return id;
      },
      removeListener: () => {},
    };

    window.__emitAgentEvent = (event, payload) => {
      const id = eventHandlers.get(event);
      const fn = id ? callbacks.get(id) : null;
      if (fn) fn({ payload });
    };
  });

  const page = await context.newPage();
  await page.goto(process.env.APP_URL || 'http://127.0.0.1:4173/', { waitUntil: 'networkidle' });
  await page.waitForSelector('.mv-chat-card', { timeout: 15000 });
  await page.waitForSelector('.mv-rail', { timeout: 15000 });
  await page.waitForSelector('.prompt-bar', { timeout: 15000 });
  if (mode === 'ready') {
    await page.waitForSelector('.mv-ready-title', { timeout: 15000 });
  } else {
    await page.waitForSelector('.mv-assistant-bubble', { timeout: 15000 });
  }
  await page.waitForTimeout(600);

  // Seed files created by the main agent / a subagent before the screenshot.
  await page.evaluate(() => {
    const fire = (path, agent, at) =>
      window.dispatchEvent(
        new CustomEvent('maverick:agent-file', {
          detail: { path, agent, sessionId: 'session-demo', at },
        }),
      );
    fire('docs/architecture.md', 'researcher', Date.now() - 60000);
    fire('src/App.tsx', 'main', Date.now() - 30000);
  });

  if (mode === 'workspace') {
    if ((await page.locator('.mv-ws-recents').count()) === 0) {
      if ((await page.locator('.mv-right-dock').count()) === 0) {
        await page.locator('.mv-rail-btn[title="Workspace"]').click();
      } else {
        await page.locator('.mv-dock-tab', { hasText: 'Workspace' }).click();
      }
    }
    await page.waitForSelector('.mv-ws-recents', { timeout: 15000 });
    await page.waitForTimeout(500);
  }

  if (mode === 'sessions') {
    // The sidebar is inline (ChatGPT-style): the Maverick logo opens it in
    // place of the rail and pushes the chat narrower.
    await page.locator('.mv-rail-logo__btn').click();
    await page.waitForSelector('.mv-sessions-panel', { timeout: 15000 });
    await page.waitForSelector('.mv-flyout-recents', { timeout: 15000 });
    await page.waitForTimeout(400);
  }

  if (mode === 'orchestration') {
    if ((await page.locator('.mv-orch-card').count()) === 0) {
      if ((await page.locator('.mv-right-dock').count()) === 0) {
        await page.locator('.mv-rail-btn[title="Agents"]').click();
      } else {
        await page.locator('.mv-dock-tab', { hasText: 'Agents' }).click();
      }
    }
    await page.waitForSelector('.mv-orch-card', { timeout: 15000 });
    await page.waitForSelector('.mv-orch-agent-toggle', { timeout: 15000 });
    await page.locator('.mv-orch-agent-toggle').first().click();
    await page.waitForTimeout(200);
  }

  if (mode === 'subagents' || mode === 'orchestration') {
    await page.locator('textarea[aria-label="Prompt"]').fill('Trace how session titles are stored and renamed.');
    await page.locator('.prompt-bar__send').click();
    await page.waitForSelector('.mv-subagent-card', { timeout: 15000 });
    if (mode === 'subagents') {
      // Scroll every scrollable pane to the bottom so the cards land in frame.
      await page.evaluate(() => {
        document.querySelectorAll('*').forEach((el) => {
          const style = getComputedStyle(el);
          if (el.scrollHeight > el.clientHeight + 80 && /(auto|scroll)/.test(style.overflowY)) {
            el.scrollTop = el.scrollHeight;
          }
        });
      });
      await page.waitForTimeout(1200);
    } else {
      await page.waitForSelector('.mv-orch-run', { timeout: 15000 });
      await page.waitForTimeout(1500);
    }
  }

  console.log(
    name,
    'bubbles:',
    await page.locator('.mv-user-bubble').count(),
    await page.locator('.mv-assistant-bubble').count(),
    'subagents:',
    await page.locator('.mv-subagent-card').count(),
    'orch runs:',
    await page.locator('.mv-orch-run').count(),
    'agent files:',
    await page.locator('.mv-ws-agent-row').count(),
  );
  console.log(name, 'theme info:', await page.evaluate(() => ({
    theme: document.documentElement.getAttribute('data-theme') || document.documentElement.className || 'none',
    bodyBg: getComputedStyle(document.body).backgroundColor,
    bubble: document.querySelector('.mv-assistant-bubble')
      ? getComputedStyle(document.querySelector('.mv-assistant-bubble')).backgroundColor
      : null,
    dockTab: document.querySelector('.mv-dock-tab[data-on]')?.textContent?.trim() || null,
  })));
  await page.screenshot({ path: path.join(outDir, name) });
  await context.close();
}

try {
  await shoot('maverick-ui-light.png', 'light', 'ready');
  await shoot('maverick-ui-dark.png', 'dark', 'ready');
  await shoot('maverick-ui-chat.png', 'light', 'plain');
  await shoot('maverick-ui-chat-dark.png', 'dark', 'plain');
  await shoot('maverick-ui-workspace.png', 'light', 'workspace');
  await shoot('maverick-ui-sessions.png', 'light', 'sessions');
  await shoot('maverick-ui-sessions-dark.png', 'dark', 'sessions');
  await shoot('maverick-ui-subagents.png', 'light', 'subagents');
  await shoot('maverick-ui-subagents-dark.png', 'dark', 'subagents');
  await shoot('maverick-ui-orchestration.png', 'light', 'orchestration');
  await shoot('maverick-ui-orchestration-dark.png', 'dark', 'orchestration');
  console.log('shots complete');
} finally {
  await browser.close();
}
