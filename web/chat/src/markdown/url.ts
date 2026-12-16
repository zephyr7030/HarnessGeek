// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
const LOCAL_FILE_EXT = /\.(?:md|txt|sh|kt|kts|java|rs|ts|tsx|js|jsx|py|json|xml|yaml|yml|toml|ini|cfg|conf|log|apk|zip|tar|gz|png|jpg|jpeg|webp|pdf)$/i;

export function sanitizeUrl(url: string): string | undefined {
  const trimmed = url.trim();
  if (!trimmed) return undefined;
  // Never turn absolute or relative local file paths into external https:// links.
  if (trimmed.startsWith("/") || trimmed.startsWith("./") || trimmed.startsWith("../") || trimmed.startsWith("#")) {
    return undefined;
  }
  let candidate = trimmed;
  const hasScheme = /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(candidate);
  if (!hasScheme) {
    // Reject bare local filenames like README.md or script.sh that have no host path.
    if (!candidate.includes("/") && LOCAL_FILE_EXT.test(candidate)) return undefined;
    if (!candidate.includes(".")) return undefined;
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
