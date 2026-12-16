import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  getHighlightLang,
  isHighlightLoaded,
  loadHighlight,
} from "../src/markdown/highlight.ts";
import Prism from "../src/markdown/prism-init.ts";
import { sanitizeUrl } from "../src/markdown/url.ts";
import { GrowingMdAst, toMdAst } from "../src/markdown/parse.ts";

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
    assert.equal(sanitizeUrl("/sdcard/backup.sh"), undefined);
    assert.equal(sanitizeUrl("./README.md"), undefined);
    assert.equal(sanitizeUrl("README.md"), undefined);
  });
});

/** The tree without source positions, which differ between a block parsed alone and in place. */
function shape(node: unknown): unknown {
  if (Array.isArray(node)) return node.map(shape);
  if (node && typeof node === "object") {
    return Object.fromEntries(
      Object.entries(node).filter(([key]) => key !== "position").map(([key, value]) => [key, shape(value)]),
    );
  }
  return node;
}

describe("growing markdown", () => {
  const documents = [
    [
      "Intro paragraph with **bold** and $x^2$.",
      "",
      "Title",
      "=====",
      "",
      "1. first",
      "",
      "2. second",
      "   continued in the item",
      "   - nested",
      "     - deeper",
      "",
      "| a | b |",
      "|---|---|",
      "| 1 | 2 |",
      "",
      "$$",
      "\\int_0^1 x\\,dx",
      "$$",
      "",
      "```python",
      "def f():",
      "",
      "    return 1",
      "```",
      "",
      "> quoted",
      "lazy line",
      "",
      "  - indented list",
      "    still the item",
      "",
      "Footnote[^1] and [ref][r].",
      "",
      "[^1]: the note",
      "[r]: https://example.com",
      "",
      "---",
      "End.",
    ].join("\n"),
    "a\n\n```\nunclosed fence\n\nstill code",
  ];

  it("matches a full parse at every length as the text grows", () => {
    for (const document of documents) {
      const growing = new GrowingMdAst();
      for (let end = 1; end <= document.length; end += 1) {
        const prefix = document.slice(0, end);
        assert.deepEqual(shape(growing.parse(prefix)), shape(toMdAst(prefix)), `at ${end}: ${JSON.stringify(prefix.slice(-20))}`);
      }
    }
  });

  it("keeps closed blocks as the same objects and starts over when the text is replaced", () => {
    const growing = new GrowingMdAst();
    const first = growing.parse("one\n\ntwo\n");
    const second = growing.parse("one\n\ntwo\n\nthree");
    assert.equal(second.children[0], first.children[0]);
    const replaced = growing.parse("other\n\ntext");
    assert.deepEqual(shape(replaced), shape(toMdAst("other\n\ntext")));
  });

  it("parses anew a text that keeps the closed blocks but did not grow from the last one", () => {
    const growing = new GrowingMdAst();
    growing.parse("para\n# heading\nmore");
    // "para" was closed by the heading; streamed again, the next line joins it instead.
    const again = "para\nnext line";
    assert.deepEqual(shape(growing.parse(again)), shape(toMdAst(again)));
  });
});
