// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import { memo, useMemo } from "react";
import type { ChatStrings } from "../strings.ts";
import "./highlight.css";
import "./markdown.css";
import { MarkdownAstRenderer } from "./MarkdownAstRenderer.tsx";
import { GrowingMdAst } from "./parse.ts";
import { useThrottleMarkdownRender } from "./useThrottleMarkdownRender.ts";

export const Markdown = memo(function Markdown({
  content,
  loading,
  cacheKey,
  className,
  disableLink = false,
  strings,
  onUpdate,
}: {
  content: string;
  loading: boolean;
  cacheKey: string;
  className?: string;
  disableLink?: boolean;
  strings: ChatStrings;
  onUpdate?: () => void;
}) {
  const throttled = useThrottleMarkdownRender(content, loading);
  // One parser per message: a streaming reply parses only its open last block on each update.
  const parser = useMemo(() => new GrowingMdAst({ disableLink }), [cacheKey, disableLink]);
  const ast = useMemo(() => (throttled ? parser.parse(throttled) : null), [parser, throttled]);
  if (!ast) return null;
  return (
    <MarkdownAstRenderer
      key={cacheKey}
      className={className}
      ast={ast}
      strings={strings}
      onUpdate={onUpdate}
    />
  );
});
