import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  getHighlightLang,
  isHighlightLoaded,
  loadHighlight,
} from "../src/markdown/highlight.ts";
import Prism from "../src/markdown/prism-init.ts";
import { sanitizeUrl } from "../src/markdown/url.ts";
import { toMdAst } from "../src/markdown/parse.ts";

describe("markdown parsing & highlight", () => {
  it("parses headings, lists, task items, tables, fenced code, and math", () => {
    const md = [
      "# Title",
      "",
      "- [x] done",
      "- [ ] todo",
      "",
      "| A | B |",
      "|---|---|",
      "| 1 | `x` |",
      "",
      "Inline math $E=mc^2$ and block:",
      "",
      "$$",
      "\\int_0^1 x^2 dx",
      "$$",
      "",
      "```rust",
      "fn main() {}",
      "```",
    ].join("\n");
    const ast = toMdAst(md);
    const types = ast.children.map((node) => node.type);
    assert.deepEqual(types, ["heading", "list", "table", "paragraph", "math", "code"]);
    const table = ast.children[2];
    assert.equal(table.type, "table");
    const para = ast.children[3];
    assert.equal(para.type, "paragraph");
    assert.equal(
      para.children.some((n) => n.type === "inlineMath" && n.value === "E=mc^2"),
      true,
    );
  });

  it("keeps single tildes literal and supports LLM parens math delimiters", () => {
    const ast = toMdAst("Price ~100~200~ and \\(x + y\\)");
    const para = ast.children[0];
    assert.equal(para.type, "paragraph");
    assert.equal(
      para.children.some((n) => n.type === "delete"),
      false,
    );
    assert.equal(
      para.children.some((n) => n.type === "inlineMath" && n.value === "x + y"),
      true,
    );
  });

  it("resolves highlight aliases and loads Prism languages", async () => {
    assert.equal(getHighlightLang("sh"), "bash");
    assert.equal(getHighlightLang("rs"), "rust");
    assert.equal(getHighlightLang("unknown-lang"), null);

    await loadHighlight("rust");
    assert.equal(isHighlightLoaded("rust"), true);
    const highlighted = Prism.highlight("fn main() {}", Prism.languages.rust, "rust");
    assert.match(highlighted, /token keyword/);
  });

  it("sanitizes external URLs safely", () => {
    assert.equal(sanitizeUrl("https://example.com/a"), "https://example.com/a");
    assert.equal(sanitizeUrl("example.com"), "https://example.com/");
    assert.equal(sanitizeUrl("javascript:alert(1)"), undefined);
    assert.equal(sanitizeUrl("file:///etc/passwd"), undefined);
  });
});
