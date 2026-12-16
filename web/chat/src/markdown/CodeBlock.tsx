// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import { memo, useEffect, useMemo, useReducer, useRef, useState } from "react";
import { postToApp } from "../bridge.ts";
import { CheckIcon, CopyIcon } from "../components/Icons.tsx";
import type { ChatStrings } from "../strings.ts";
import { getHighlightLang, isHighlightLoaded, loadHighlight } from "./highlight.ts";
import Prism from "./prism-init.ts";

export const CodeBlock = memo(function CodeBlock({
  code,
  infostring,
  strings,
}: {
  code: string;
  infostring: string;
  strings: ChatStrings;
}) {
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<number | null>(null);
  const rerender = useReducer((n: number) => n + 1, 0)[1];
  const lang = getHighlightLang(infostring);
  const loaded = lang !== null && isHighlightLoaded(lang);

  useEffect(() => () => {
    if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
  }, []);

  useEffect(() => {
    if (lang === null || loaded) return;
    let unmounted = false;
    loadHighlight(lang).then(
      () => {
        if (!unmounted) rerender();
      },
      () => {},
    );
    return () => {
      unmounted = true;
    };
  }, [lang, loaded, rerender]);

  const renderedHtml = useMemo(() => {
    if (lang !== null && code.length <= 50_000 && isHighlightLoaded(lang) && Prism.languages[lang]) {
      try {
        return Prism.highlight(code, Prism.languages[lang], lang);
      } catch {
        // Fall through to plain encoded text if a grammar fails on unusual input.
      }
    }
    return Prism.util.encode(code) as string;
  }, [code, lang, loaded]);

  return (
    <div className="md-code-block">
      <div className="md-code-block-banner">
        <div className="md-code-banner-row">
          <span className="md-code-lang">{infostring || "text"}</span>
          <button
            type="button"
            className="md-code-copy-btn"
            aria-label={copied ? strings.copied : strings.copy}
            title={copied ? strings.copied : strings.copy}
            onClick={() => {
              postToApp({ type: "copy", text: code });
              setCopied(true);
              if (copyTimerRef.current !== null) window.clearTimeout(copyTimerRef.current);
              copyTimerRef.current = window.setTimeout(() => {
                copyTimerRef.current = null;
                setCopied(false);
              }, 1500);
            }}
          >
            {copied ? <CheckIcon size={15} /> : <CopyIcon size={15} />}
          </button>
        </div>
      </div>
      <pre>
        <code dangerouslySetInnerHTML={{ __html: renderedHtml }} />
      </pre>
    </div>
  );
});
