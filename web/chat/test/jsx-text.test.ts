import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

// JSX text does not process backslash escapes: `<span>✓</span>` renders the six characters.
// Escapes are only valid inside a JS string or expression, e.g. `<span>{"✓"}</span>`.
function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sources(path);
    return path.endsWith(".tsx") ? [path] : [];
  });
}

test("JSX text never carries a literal unicode escape", () => {
  const offenders: string[] = [];
  for (const file of sources(join(import.meta.dirname, "..", "src"))) {
    readFileSync(file, "utf8")
      .split("\n")
      .forEach((line, index) => {
        if (/>\s*\\u[0-9a-fA-F]{4}[^<]*</.test(line)) offenders.push(`${file}:${index + 1}`);
      });
  }
  assert.deepEqual(offenders, []);
});
