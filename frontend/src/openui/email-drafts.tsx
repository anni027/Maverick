/**
 * Email drafting via `@openuidev/react-email` (44 prebuilt email blocks).
 *
 * Design notes:
 * - The full email prompt is ~32KB — far too big for the main system prompt.
 *   The model gets a compact mini-spec (`EMAIL_DRAFT_PROMPT_SECTION`, ~1KB)
 *   covering the handful of blocks used for drafts; the full catalog stays
 *   out of the context window.
 * - Email blocks live in their own library instance, so a fenced block is
 *   rendered with exactly one library. The taught pattern is TWO fenced
 *   blocks for "draft + send": an `EmailTemplate` block (this library) and a
 *   `Column([ActionButton("Send …", …)])` block (main library). The button's
 *   message becomes a user turn and the agent sends via its `send_email`
 *   tool — one send path, no duplicate MIME logic.
 * - Routing is name-based: any `Email[A-Z]…(` constructor belongs here. The
 *   `Email*` prefix is collision-free with the main library.
 */
import { emailLibrary } from '@openuidev/react-email';
import {
  ActionEvent,
  Library,
  Renderer,
  type ActionEvent as ActionEventT,
} from '@openuidev/react-lang';
import React from 'react';

export { emailLibrary };
export type { ActionEvent };

// Routing and the prompt text live in the dependency-free `email-routing` module
// so importing them does not pull react-email + prismjs into the startup bundle.
export { isEmailDraftCode, EMAIL_DRAFT_PROMPT_SECTION } from './email-routing';

/** Renderer for email-draft blocks (EmailTemplate root). */
export const EmailDraftBlock: React.FC<{
  code: string;
  isStreaming: boolean;
  onAction: (event: ActionEventT) => void;
}> = ({ code, isStreaming, onAction }) => (
  <Renderer
    response={'```openui-lang\n' + code + '\n```'}
    library={emailLibrary as unknown as Library}
    isStreaming={isStreaming}
    onAction={onAction}
    onParseResult={(result) => {
      if (import.meta.env.DEV && result && result.meta.errors.length > 0) {
        // eslint-disable-next-line no-console
        console.debug('[openui-email] parse errors', result.meta.errors);
      }
    }}
  />
);
