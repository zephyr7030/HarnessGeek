// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import { memo, useEffect, useMemo, useRef, useState } from "react";
import { ensureKatex, type Katex } from "./katex.ts";

const KATEX_WRAPPER = {
  inline: ['<span class="katex">', "</span>"],
  display: ['<span class="katex-display"><span class="katex">', "</span></span>"],
} as const;

type MathHtmlResult = {
  html: string;
  renderMode: "katex" | "fallback";
};

const noop = () => {};

const useMathHtml = (input: string, isInline: boolean): MathHtmlResult => {
  const previousResultRef = useRef<MathHtmlResult | null>(null);
  const katexRef = useRef(ensureKatex());
  const [katex, setKatex] = useState<Katex | null>(
    katexRef.current instanceof Promise ? null : katexRef.current,
  );

  useEffect(() => {
    if (katexRef.current instanceof Promise) {
      katexRef.current.then(setKatex, noop);
    }
  }, []);

  return useMemo((): MathHtmlResult => {
    if (!katex) {
      return { html: input, renderMode: "fallback" };
    }
    try {
      const [prefix, suffix] = KATEX_WRAPPER[isInline ? "inline" : "display"];
      const html = katex
        .renderToString(input, {
          throwOnError: true,
          strict: false,
          trust: false,
          maxSize: 10,
          maxExpand: 1000,
          displayMode: !isInline,
        })
        .slice(prefix.length, -suffix.length);
      const result: MathHtmlResult = { html, renderMode: "katex" };
      previousResultRef.current = result;
      return result;
    } catch {
      return previousResultRef.current ?? { html: input, renderMode: "fallback" };
    }
  }, [input, isInline, katex]);
};

export const MathBlock = memo(function MathBlock({ value }: { value: string }) {
  const { html, renderMode } = useMathHtml(value, false);
  if (renderMode === "fallback") {
    return <p className="ds-markdown-paragraph">{html}</p>;
  }
  return (
    <span className="katex-display ds-markdown-math">
      <span className="katex" dangerouslySetInnerHTML={{ __html: html }} />
    </span>
  );
});

export const InlineMath = memo(function InlineMath({ value }: { value: string }) {
  const { html, renderMode } = useMathHtml(value, true);
  if (renderMode === "fallback") {
    return <>{html}</>;
  }
  return <span className="katex" dangerouslySetInnerHTML={{ __html: html }} />;
});
