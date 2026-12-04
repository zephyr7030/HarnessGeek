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
