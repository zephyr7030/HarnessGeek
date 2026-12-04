// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import { memo, useMemo } from "react";
import type { ChatStrings } from "../strings.ts";
import "./highlight.css";
import "./markdown.css";
import { MarkdownAstRenderer } from "./MarkdownAstRenderer.tsx";
import { toMdAst } from "./parse.ts";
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
  const ast = useMemo(
    () => (throttled ? toMdAst(throttled, { disableLink }) : null),
    [throttled, disableLink],
  );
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
