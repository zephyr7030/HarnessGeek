// Waiting dots keyframes & layout adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import { memo, useState } from "react";
import type { JsonValue } from "../bridge.ts";
import { Markdown } from "../markdown/Markdown.tsx";
import type { ChatStrings } from "../strings.ts";
import {
  toolSummary,
  type AskItem,
  type ChatViewItem,
  type EndedItem,
  type FoldedItem,
  type ReplyItem,
  type SummaryItem,
  type ThinkingItem,
  type ToolItem,
} from "../view.ts";
import { UserBubble } from "./UserBubble.tsx";

function prettyJson(value: JsonValue): string {
  if (typeof value === "string") return value;
  if (value === null) return "";
  return JSON.stringify(value, null, 2);
}

const ThinkingView = memo(function ThinkingView({
  item,
  strings,
}: {
  item: ThinkingItem;
  strings: ChatStrings;
}) {
  const [open, setOpen] = useState(item.live);
  const label = item.live
    ? strings.thinking
    : item.millis != null
      ? strings.thoughtFor(Math.max(1, Math.round(item.millis / 1000)))
      : strings.thought;

  return (
    <div className="thinking-block">
      <button type="button" className="collapse-header" onClick={() => setOpen((v) => !v)}>
        <span>{label}</span>
        <span className="chevron">{open ? "\u25be" : "\u25b8"}</span>
      </button>
      {open ? <div className="thinking-body">{item.text}</div> : null}
    </div>
  );
});

const ToolView = memo(function ToolView({
  item,
  sessionId,
  imageRevision,
  strings,
}: {
  item: ToolItem;
  sessionId: string | null;
  imageRevision: number;
  strings: ChatStrings;
}) {
  const [open, setOpen] = useState(false);
  const outcome = item.result?.outcome ?? null;
  const statusSymbol =
    outcome === null ? null : outcome === "ok" ? "\u2713" : outcome === "cancelled" ? "\u2298" : "\u2715";
  const statusClass =
    outcome === null ? "pending" : outcome === "ok" ? "ok" : outcome === "cancelled" ? "cancelled" : "error";
  const summary = toolSummary(item.arguments);

  return (
    <div className="tool-block">
      <button type="button" className="tool-row" onClick={() => setOpen((v) => !v)}>
        {outcome === null ? (
          <span className="spinner" aria-hidden="true" />
        ) : (
          <span className={`tool-icon ${statusClass}`}>{statusSymbol}</span>
        )}
        <span className="tool-title">
          {summary ? `${item.tool} \u00b7 ${summary}` : item.tool}
        </span>
        {item.diffs.length > 0 ? (
          <span className="diff-badge">
            {item.hasTextDiff ? (
              <>
                <span className="added">+{item.added}</span>
                <span className="removed">-{item.removed}</span>
              </>
            ) : (
              <span className="changes-link">{strings.fileChanges}</span>
            )}
          </span>
        ) : null}
      </button>
      {open ? (
        <div className="tool-details">
          <div className="code-box">
            <div className="code-box-head">{strings.arguments}</div>
            <pre className="code-box-pre">{prettyJson(item.arguments)}</pre>
          </div>
          {item.result ? (
            <>
              <div className="code-box">
                <div className="code-box-head">{strings.result}</div>
                <pre className="code-box-pre">{prettyJson(item.result.output)}</pre>
              </div>
              {sessionId && item.resultSeq != null && item.result.images && item.result.images.length > 0 ? (
                <div className="tool-images">
                  {item.result.images.map((_, index) => (
                    <img
                      key={`${item.key}-img-${index}`}
                      className="thumb-img"
                      src={`/session-image/${encodeURIComponent(sessionId)}/${item.resultSeq}/${index}?rev=${imageRevision}`}
                      alt={strings.screenshot}
                      loading="lazy"
                    />
                  ))}
                </div>
              ) : null}
            </>
          ) : null}
        </div>
      ) : null}
    </div>
  );
});

const AskView = memo(function AskView({
  item,
  strings,
}: {
  item: AskItem;
  strings: ChatStrings;
}) {
  const open = item.answer === null && !item.cancelled;
  return (
    <div className="ask-card">
      <div className="ask-question">{item.question}</div>
      <div className="ask-options">
        {item.options.map((option, index) => {
          const chosen = item.answer === option;
          return (
            <div key={`${item.key}-opt-${index}`} className={`ask-option ${chosen ? "chosen" : ""}`}>
              <span className="ask-num">{index + 1}.</span>
              <span className="ask-opt-text">{option}</span>
              {chosen ? <span className="added">\u2713</span> : open ? <span className="muted">\u203a</span> : null}
            </div>
          );
        })}
        {item.cancelled ? (
          <div className="ask-note">{strings.askCancelled}</div>
        ) : item.answer !== null && !item.options.includes(item.answer) ? (
          <div className="ask-option chosen">
            <span className="ask-opt-text">{item.answer}</span>
            <span className="added">\u2713</span>
          </div>
        ) : open ? (
          <div className="ask-option">
            <span className="ask-opt-text">{strings.askOther}</span>
            <span className="muted">\u203a</span>
          </div>
        ) : null}
      </div>
    </div>
  );
});

const SummaryView = memo(function SummaryView({
  item,
  strings,
}: {
  item: SummaryItem;
  strings: ChatStrings;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className="summary-block">
      <button type="button" className="summary-divider" onClick={() => setOpen((v) => !v)}>
        <span className="divider-line" />
        <span className="summary-label">{strings.compacted}</span>
        <span className="divider-line" />
      </button>
      {open ? (
        <div className="summary-body">
          <Markdown content={item.text} loading={false} cacheKey={item.key} strings={strings} />
        </div>
      ) : null}
    </div>
  );
});

const EndedView = memo(function EndedView({
  item,
  strings,
}: {
  item: EndedItem;
  strings: ChatStrings;
}) {
  const [details, setDetails] = useState(false);
  const cut = item.status === "completed";
  const text = cut
    ? strings.replyCut
    : item.status === "interrupted"
      ? strings.interrupted
      : strings.failed(item.cause ? strings.causeText(item.cause) : item.error ?? "");
  return (
    <div className={`ended-block ${cut ? "muted" : "error"}`}>
      <div className="ended-row">
        <span>{text}</span>
        {item.cause && item.error ? (
          <button type="button" className="text-btn" onClick={() => setDetails((v) => !v)}>
            {strings.errorDetails}
          </button>
        ) : null}
      </div>
      {details && item.error ? <div className="ended-details">{item.error}</div> : null}
    </div>
  );
});

const ReplyView = memo(function ReplyView({
  item,
  strings,
}: {
  item: ReplyItem;
  strings: ChatStrings;
}) {
  return (
    <div className="reply-block">
      <Markdown content={item.text} loading={item.live} cacheKey={item.key} strings={strings} />
      {!item.complete && !item.live ? <div className="reply-incomplete">{strings.incomplete}</div> : null}
    </div>
  );
});

const FoldedView = memo(function FoldedView({
  item,
  sessionId,
  imageRevision,
  strings,
}: {
  item: FoldedItem;
  sessionId: string | null;
  imageRevision: number;
  strings: ChatStrings;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className="folded-block">
      <button type="button" className="collapse-header" onClick={() => setOpen((v) => !v)}>
        <span>{strings.foldedSteps(item.items.length)}</span>
        <span className="chevron">{open ? "\u25be" : "\u25b8"}</span>
      </button>
      {open ? (
        <div className="folded-children">
          {item.items.map((child) => (
            <ChatItemRow
              key={child.key}
              item={child}
              sessionId={sessionId}
              imageRevision={imageRevision}
              strings={strings}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
});

export const ChatItemRow = memo(function ChatItemRow({
  item,
  sessionId,
  imageRevision,
  strings,
}: {
  item: ChatViewItem;
  sessionId: string | null;
  imageRevision: number;
  strings: ChatStrings;
}) {
  switch (item.type) {
    case "user":
      return (
        <UserBubble
          item={item}
          sessionId={sessionId}
          imageRevision={imageRevision}
          strings={strings}
        />
      );
    case "thinking":
      return <ThinkingView item={item} strings={strings} />;
    case "reply":
      return <ReplyView item={item} strings={strings} />;
    case "tool":
      return (
        <ToolView
          item={item}
          sessionId={sessionId}
          imageRevision={imageRevision}
          strings={strings}
        />
      );
    case "ask":
      return <AskView item={item} strings={strings} />;
    case "summary":
      return <SummaryView item={item} strings={strings} />;
    case "ended":
      return <EndedView item={item} strings={strings} />;
    case "folded":
      return (
        <FoldedView
          item={item}
          sessionId={sessionId}
          imageRevision={imageRevision}
          strings={strings}
        />
      );
  }
});

export function ActivityRow({
  label,
  waitingDots,
}: {
  label: string;
  waitingDots: boolean;
}) {
  return (
    <div className="activity-row" role="status" aria-live="polite">
      {waitingDots ? (
        <span className="waiting-dots" aria-hidden="true">
          <span className="waiting-dot" />
          <span className="waiting-dot" />
          <span className="waiting-dot" />
        </span>
      ) : (
        <span className="activity-pulse" aria-hidden="true" />
      )}
      <span className="activity-label">{label}</span>
    </div>
  );
}
