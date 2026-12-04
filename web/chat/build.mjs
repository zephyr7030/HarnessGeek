import { mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import * as esbuild from "esbuild";

const here = path.dirname(fileURLToPath(import.meta.url));
const outArg = process.argv.find((arg) => arg.startsWith("--outdir="))?.slice("--outdir=".length);
const outDir = path.resolve(here, outArg || process.env.CHAT_WEB_OUT_DIR || "dist");

rmSync(outDir, { recursive: true, force: true });
mkdirSync(outDir, { recursive: true });

// Keep only woff2 KaTeX fonts (Android minSdk 33 WebView always supports woff2; avoids 1.5MB woff/ttf duplication).
const katexWoff2OnlyPlugin = {
  name: "katex-woff2-only",
  setup(build) {
    build.onLoad({ filter: /katex[/\\]dist[/\\]katex\.min\.css$/ }, (args) => {
      const css = readFileSync(args.path, "utf8").replace(
        /,url\([^)]+\.(?:woff|ttf)\)\s*format\("(?:woff|truetype)"\)/g,
        "",
      );
      return { contents: css, loader: "css" };
    });
  },
};

await esbuild.build({
  entryPoints: [path.join(here, "src/main.tsx")],
  outdir: outDir,
  entryNames: "[name]",
  assetNames: "assets/[name]-[hash]",
  bundle: true,
  minify: true,
  format: "esm",
  target: ["chrome110"],
  plugins: [katexWoff2OnlyPlugin],
  loader: {
    ".woff2": "file",
    ".woff": "file",
    ".ttf": "file",
  },
  define: {
    "process.env.NODE_ENV": '"production"',
  },
});

const html = `<!doctype html>
<html lang="en">
  <head>
    <meta charset="UTF-8" />
    <meta
      name="viewport"
      content="width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no, viewport-fit=cover"
    />
    <meta
      http-equiv="Content-Security-Policy"
      content="default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; font-src 'self';"
    />
    <title>HarnessGeek Chat</title>
    <link rel="stylesheet" href="./main.css" />
  </head>
  <body>
    <div id="root"></div>
    <script type="module" src="./main.js"></script>
  </body>
</html>
`;

writeFileSync(path.join(outDir, "index.html"), html, "utf8");
