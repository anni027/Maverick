import { useEffect, useState } from 'react';

// `@types/katex` declares `export = katex`, so the dynamic import's type is the
// katex API itself even though the runtime value is a module namespace.
type Katex = typeof import('katex');

let katexPromise: Promise<Katex> | null = null;

/** KaTeX (~270 kB) and its stylesheet are loaded only once a reply actually
 *  contains math, so ordinary text replies never download the math renderer. */
export function loadKatex(): Promise<Katex> {
  if (!katexPromise) {
    katexPromise = Promise.all([import('katex'), import('katex/dist/katex.min.css')]).then(
      ([module]) => {
        const namespace = module as unknown as { default?: Katex };
        return namespace.default ?? (module as unknown as Katex);
      },
    );
  }
  return katexPromise;
}

/** The KaTeX module once it has loaded, or null while it is still on the way.
 *  Callers render the plain-text math fallback until it resolves. */
export function useKatex(enabled: boolean): Katex | null {
  const [katex, setKatex] = useState<Katex | null>(null);
  useEffect(() => {
    if (!enabled || katex) return;
    let alive = true;
    loadKatex()
      .then((loaded) => {
        if (alive) setKatex(() => loaded);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, [enabled, katex]);
  return katex;
}

/** Cheap pre-check so message text without math never triggers the import. */
export function hasMath(text: string): boolean {
  if (!text) return false;
  return (
    text.includes('$') ||
    text.includes('\\(') ||
    text.includes('\\[') ||
    text.includes('\\begin{')
  );
}
