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
  if (node.url.startsWith("#") || node.url.startsWith("mailto:")) {
    return <>{children}</>;
  }
  const href = sanitizeUrl(node.url);
  return (
    <a
      href={href}
      title={node.title || undefined}
      rel="noreferrer"
      onClick={(event) => {
        if (!href) return;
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
