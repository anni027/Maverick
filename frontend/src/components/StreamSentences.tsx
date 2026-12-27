import { useMemo } from 'react';

const TERMINATOR = /[.!?](?=\s|$)/g;
const ABBREVIATION = /^(?:e\.g|i\.e|etc|vs|mr|mrs|ms|dr|prof|st|mt|fig|eq|a\.m|p\.m)\.?$/i;

/**
 * Split a streaming message into whole sentences plus the still-forming tail.
 *
 * Only text after a terminal punctuation that is followed by whitespace (or
 * end of buffer) is committed. Inline code spans are opaque so decimals and
 * dotted filenames don't split. The partial is not rendered — the composer
 * caret shows the run is alive — so the transcript never reveals word by word.
 */
export function splitStream(text: string): {
  sentences: string[];
  committed: string;
  partial: string;
} {
  const sentences: string[] = [];
  let start = 0;
  let cut = 0;
  TERMINATOR.lastIndex = 0;
  let m: RegExpExecArray | null;
  while ((m = TERMINATOR.exec(text)) !== null) {
    const before = text.slice(0, m.index);
    const ticks = (before.match(/`/g) || []).length;
    if (ticks % 2 === 1) continue;
    const wordBefore = before.match(/(?:^|\s)([A-Za-z.]+)$/)?.[1] ?? '';
    if (ABBREVIATION.test(wordBefore)) continue;
    const end = m.index + 1;
    let contentStart = start;
    while (contentStart < end && /\s/.test(text[contentStart])) contentStart += 1;
    if (end > contentStart) sentences.push(text.slice(contentStart, end));
    start = end;
    cut = end;
  }
  let end = cut;
  while (end < text.length && /\s/.test(text[end])) end += 1;
  return { sentences, committed: text.slice(0, end), partial: text.slice(end) };
}

export default function SentenceStream({ text }: { text: string }) {
  const { sentences } = useMemo(() => splitStream(text), [text]);
  if (sentences.length === 0) return null;
  return (
    <>
      {sentences.map((sentence, i) => (
        <span key={i} className="mv-sentence">
          {sentence}
        </span>
      ))}
    </>
  );
}