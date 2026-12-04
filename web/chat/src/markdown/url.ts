// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
export function sanitizeUrl(url: string): string | undefined {
  let candidate = url;
  if (candidate && !candidate.match(/^[a-zA-Z]+:\/\//) && !candidate.startsWith("mailto:")) {
    candidate = `https://${candidate}`;
  }
  try {
    const parsedUrl = new URL(candidate);
    if (["http:", "https:", "mailto:"].includes(parsedUrl.protocol)) {
      return parsedUrl.toString();
    }
    return undefined;
  } catch {
    return undefined;
  }
}
