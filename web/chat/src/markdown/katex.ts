// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
export type Katex = typeof import("katex").default;

let katex: Katex | null = null;
let katexPromise: Promise<Katex> | null = null;

/** Lazily loads KaTeX, mhchem extension, and bundled stylesheet. */
export const ensureKatex = (): Katex | Promise<Katex> => {
  if (katex !== null) {
    return katex;
  }
  katexPromise ??= Promise.all([
    import("katex"),
    import("katex/contrib/mhchem"),
    import("katex/dist/katex.min.css"),
  ]).then(([module]) => (katex = module.default));
  return katexPromise;
};
