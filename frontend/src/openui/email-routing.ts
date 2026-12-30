/**
 * Dependency-free routing for email-draft blocks.
 *
 * `email-drafts.tsx` renders with `@openuidev/react-email`, which drags in
 * react-email + prismjs (~700 kB). The routing decision and the prompt text
 * only need the name convention, so they live here and the heavy renderer is
 * lazy-loaded on the first email block.
 */

const EMAIL_CTOR_RE = /\b(Email[A-Z][A-Za-z]*)\s*\(/;

/** True when the fenced code constructs an `Email*` component.
 *  Every email-library block is `Email<Suffix>` and the main library never
 *  defines one, so the name alone picks the renderer (documented invariant in
 *  `email-drafts.tsx`). */
export function isEmailDraftCode(code: string): boolean {
  return EMAIL_CTOR_RE.test(code);
}

/** Compact drafting mini-spec appended to the main generative-UI prompt. */
export const EMAIL_DRAFT_PROMPT_SECTION = [
  'EMAIL DRAFTS: when the user asks to draft, write, or design an email, emit the draft as an EmailTemplate fenced block (NOT markdown):',
  'root = EmailTemplate("Subject line", "Preview snippet", [EmailHeading("Title", 1), EmailText("Body paragraph."), EmailButton("Read more", "https://example.com")])',
  'Useful blocks (positional args): EmailHeading(text, level?), EmailText(text), EmailMarkdown(content) for rich formatting, EmailButton(label, href), EmailImage(src, alt, width?), EmailDivider(), EmailLink(text, href), EmailSection([...]) to group.',
  'Always give EmailTemplate a subject and preview text. Keep drafts clean — no lorem ipsum.',
  'To offer sending, emit a SECOND fenced block with the main library: root = Column([ActionButton("Send this email", "Send this email to <address>: <one-line summary>")]). The button posts that message back as a user turn and the send_email tool delivers it.',
].join('\n');
