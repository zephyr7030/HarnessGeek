// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import type { Image, Link as LinkNode } from "mdast";
import { memo, type ReactNode } from "react";
import { postToApp } from "../bridge.ts";
import { sanitizeUrl } from "./url.ts";

export const Link = memo(function Link({
  node,
  children,
}: {
  node: LinkNode;
  children: ReactNode;
}) {
  const lower = node.url.trim().toLowerCase();
  if (lower.startsWith("#") || lower.startsWith("mailto:")) {
    return <>{children}</>;
  }
  const href = sanitizeUrl(node.url);
  if (!href) {
    return <span>{children}</span>;
  }
  return (
    <a
      href={href}
      title={node.title || undefined}
      rel="noreferrer"
      onClick={(event) => {
        event.preventDefault();
        postToApp({ type: "open_link", url: href });
      }}
    >
      {children}
    </a>
  );
});

export const ImageAsLink = memo(function ImageAsLink({ node }: { node: Image }) {
  const url = sanitizeUrl(node.url);
  const label = node.alt || url || node.url;
  if (!url) return <span>{label}</span>;
  return (
    <a
      href={url}
      title={node.title ?? undefined}
      rel="noreferrer"
      onClick={(event) => {
        event.preventDefault();
        postToApp({ type: "open_link", url });
      }}
    >
      {label}
    </a>
  );
});
