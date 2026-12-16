// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import { CheckBoxBlankIcon, CheckBoxIcon } from "../components/Icons.tsx";
import clsx from "clsx";
import type {
  BlockContent,
  DefinitionContent,
  List as ListNode,
  PhrasingContent,
  Root,
  Table as TableNode,
} from "mdast";
import { createElement, memo, useLayoutEffect, useMemo, useRef, type ReactNode } from "react";
import type { ChatStrings } from "../strings.ts";
import { CodeBlock } from "./CodeBlock.tsx";
import { ImageAsLink, Link } from "./Link.tsx";
import { InlineMath, MathBlock } from "./MathFormula.tsx";

const Html = memo(function Html({ value }: { value: string }) {
  if (/^<br\s*\/?>$/i.test(value)) return <br />;
  return <span className="ds-markdown-html">{value}</span>;
});

const TextContent = memo(function TextContent({ children }: { children: string }) {
  const parts = children.split(/\r?\n/);
  if (parts.length === 1) return <>{children}</>;
  const result: ReactNode[] = [];
  parts.forEach((line, index) => {
    if (index > 0) result.push(<br key={`${index}-br`} />);
    result.push(<span key={`${index}-s`}>{line}</span>);
  });
  return <>{result}</>;
});

const MarkdownPhrasingContent = memo(function MarkdownPhrasingContent({
  nodes,
}: {
  nodes: PhrasingContent[];
}) {
  return (
    <>
      {nodes.map((node, index) => (
        <MarkdownPhrasingContentItem key={index} node={node} />
      ))}
    </>
  );
});

const MarkdownPhrasingContentItem = memo(function MarkdownPhrasingContentItem({
  node,
}: {
  node: PhrasingContent;
}) {
  switch (node.type) {
    case "inlineMath":
      return <InlineMath value={node.value} />;
    case "break":
      return <br />;
    case "emphasis":
      return (
        <em>
          <MarkdownPhrasingContent nodes={node.children} />
        </em>
      );
    case "delete":
      return (
        <del>
          <MarkdownPhrasingContent nodes={node.children} />
        </del>
      );
    case "image":
      return <ImageAsLink node={node} />;
    case "html":
      return <Html value={node.value} />;
    case "inlineCode":
      return <code>{node.value}</code>;
    case "link":
      return (
        <Link node={node}>
          <MarkdownPhrasingContent nodes={node.children} />
        </Link>
      );
    case "strong":
      return (
        <strong>
          <MarkdownPhrasingContent nodes={node.children} />
        </strong>
      );
    case "text":
      return <TextContent>{node.value}</TextContent>;
    default:
      return null;
  }
});

const List = memo(function List({
  node,
  strings,
}: {
  node: ListNode;
  strings: ChatStrings;
}) {
  const ListTag = node.ordered ? "ol" : "ul";
  return (
    <ListTag start={node.ordered ? (node.start ?? undefined) : undefined}>
      {node.children.map((child, index) => {
        const checked = child.checked;
        const isTaskItem = typeof checked === "boolean";
        return (
          <li key={index} className={isTaskItem ? "ds-markdown-task-list-item" : undefined}>
            {isTaskItem ? (
              <span className="ds-markdown-task-checkbox" role="checkbox" aria-checked={checked} aria-readonly="true">
                {checked ? <CheckBoxIcon size={16} /> : <CheckBoxBlankIcon size={16} />}
              </span>
            ) : null}
            <MarkdownBlockContentOrDefinitionContent nodes={child.children} strings={strings} />
          </li>
        );
      })}
    </ListTag>
  );
});

const Table = memo(function Table({ node }: { node: TableNode }) {
  const columnCount = node.children[0]?.children.length ?? 0;
  const align = node.align ?? [];
  return (
    <div className="markdown-table-wrapper">
      <table>
        {node.children[0] ? (
          <thead>
            <tr>
              {node.children[0].children.map((cell, cellIndex) => (
                <th key={cellIndex} style={align[cellIndex] ? { textAlign: align[cellIndex] } : undefined}>
                  <MarkdownPhrasingContent nodes={cell.children} />
                </th>
              ))}
            </tr>
          </thead>
        ) : null}
        {node.children[1] ? (
          <tbody>
            {node.children.slice(1).map((row, rowIndex) => {
              const curCount = row.children.length || 0;
              return (
                <tr key={rowIndex}>
                  {row.children.map((cell, cellIndex) => (
                    <td key={cellIndex} style={align[cellIndex] ? { textAlign: align[cellIndex] } : undefined}>
                      <MarkdownPhrasingContent nodes={cell.children} />
                    </td>
                  ))}
                  {Array.from({ length: Math.max(0, columnCount - curCount) }).map((_, idx) => (
                    <td key={`ptd_${idx}`} />
                  ))}
                </tr>
              );
            })}
          </tbody>
        ) : null}
      </table>
    </div>
  );
});

const MarkdownBlockContentOrDefinitionContent = memo(
  function MarkdownBlockContentOrDefinitionContent({
    nodes,
    strings,
  }: {
    nodes: Array<BlockContent | DefinitionContent>;
    strings: ChatStrings;
  }) {
    return (
      <>
        {nodes.map((node, index) => {
          switch (node.type) {
            case "math":
              return <MathBlock key={index} value={node.value} />;
            case "thematicBreak":
              return <hr key={index} />;
            case "blockquote":
              return (
                <blockquote key={index}>
                  <MarkdownBlockContentOrDefinitionContent nodes={node.children} strings={strings} />
                </blockquote>
              );
            case "html":
              return <Html key={index} value={node.value} />;
            case "heading":
              return node.children.length === 0
                ? null
                : createElement(
                    `h${node.depth}`,
                    { key: index },
                    <MarkdownPhrasingContent nodes={node.children} />,
                  );
            case "paragraph":
              return (
                <p key={index} className="ds-markdown-paragraph">
                  <MarkdownPhrasingContent nodes={node.children} />
                </p>
              );
            case "code":
              return (
                <CodeBlock
                  key={index}
                  code={node.value}
                  infostring={node.lang || "text"}
                  strings={strings}
                />
              );
            case "table":
              return <Table key={index} node={node} />;
            case "list":
              return <List key={index} node={node} strings={strings} />;
            default:
              return null;
          }
        })}
      </>
    );
  },
);

export const MarkdownAstRenderer = memo(function MarkdownAstRenderer({
  ast,
  onUpdate,
  className,
  strings,
}: {
  ast: Root;
  className?: string;
  strings: ChatStrings;
  onUpdate?: () => void;
}) {
  const onUpdateRef = useRef<(() => void) | undefined>(onUpdate);
  onUpdateRef.current = onUpdate;

  useLayoutEffect(() => {
    onUpdateRef.current?.();
  }, [ast.children]);

  return useMemo(
    () => (
      <div className={clsx("ds-markdown", className)}>
        <MarkdownBlockContentOrDefinitionContent
          nodes={ast.children as Array<BlockContent | DefinitionContent>}
          strings={strings}
        />
      </div>
    ),
    [className, ast.children, strings],
  );
});
