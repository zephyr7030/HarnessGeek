// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import type { Nodes, Parent, Root, RootContent, Text } from "mdast";
import { fromMarkdown } from "mdast-util-from-markdown";
import { gfmFromMarkdown } from "mdast-util-gfm";
import { mathFromMarkdown } from "mdast-util-math";
import { gfm } from "micromark-extension-gfm";
import { math } from "micromark-extension-llm-math";

const text = (value: string): Text => ({ type: "text", value });

/**
 * Parses markdown (GFM + LLM LaTeX math) into mdast, simplifying unsupported reference
 * syntax back to raw text and stripping link hrefs when `disableLink` is set.
 */
export function toMdAst(
  input: string,
  { disableLink = false }: { disableLink?: boolean } = {},
): Root {
  const ast = fromMarkdown(input, {
    extensions: [
      { ...gfm({ singleTilde: false }), disable: { null: ["codeIndented"] } },
      math({ singleDollarTextMath: true }),
    ],
    mdastExtensions: [gfmFromMarkdown(), mathFromMarkdown()],
  });
  const raw = (node: Nodes) => input.slice(node.position?.start.offset, node.position?.end.offset);
  const simplify = (node: Nodes): Nodes[] => {
    if ("children" in node) {
      (node as Parent).children = node.children.flatMap(simplify) as RootContent[];
    }
    switch (node.type) {
      case "link":
        return disableLink ? node.children : [node];
      case "footnoteReference":
      case "imageReference":
      case "linkReference":
        return [text(raw(node))];
      case "footnoteDefinition":
      case "definition":
        return [{ type: "paragraph", children: [text(raw(node))] }];
      default:
        return [node];
    }
  };
  simplify(ast);
  return ast;
}

/**
 * Parses text that only grows (a streaming reply) without parsing it all again each time, as
 * OpenCode and Streamdown do: a top-level block followed by another is closed for good, so it is
 * kept as parsed, and each update parses only from the line where the last open block starts.
 * The kept nodes stay the same objects, so their memoized views (math, code, tables) are not
 * rendered again. A block parses alone as it does in the whole text: link and footnote
 * definitions, the only syntax that reaches across blocks, are shown as text (toMdAst).
 */
export class GrowingMdAst {
  private closed: RootContent[] = [];
  private closedText = "";
  private previous = "";
  private readonly options: { disableLink?: boolean };

  constructor(options: { disableLink?: boolean } = {}) {
    this.options = options;
  }

  parse(input: string): Root {
    // Closed blocks hold only for text that grew from the last one; any other text (a reply
    // streamed again) may join differently onto the same opening blocks.
    if (!input.startsWith(this.previous)) {
      this.closed = [];
      this.closedText = "";
    }
    this.previous = input;
    const tail = input.slice(this.closedText.length);
    const open = toMdAst(tail, this.options).children;
    // While the last block's first line is unfinished it may still join the block before
    // ("2" after a list becomes its next item once "." arrives), so that block stays open too.
    const lastStart = open[open.length - 1]?.position?.start.offset;
    const kept = lastStart !== undefined && tail.includes("\n", lastStart) ? 1 : 2;
    const start = open[open.length - kept]?.position?.start;
    if (open.length > kept && start?.offset !== undefined) {
      // From the start of that block's line, so its indentation is parsed with it.
      const lineStart = start.offset - (start.column - 1);
      this.closed = [...this.closed, ...open.slice(0, -kept)];
      this.closedText = input.slice(0, this.closedText.length + lineStart);
      return { type: "root", children: [...this.closed, ...open.slice(-kept)] };
    }
    return { type: "root", children: [...this.closed, ...open] };
  }
}
