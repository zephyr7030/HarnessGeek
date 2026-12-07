// Waiting dots keyframes & layout adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import { dotOpacity, shimmerPosition, spinnerAngle, usePulse } from "../pulse.ts";
import clsx from "clsx";
import { memo, useEffect, useRef, useState } from "react";
import { postToApp, type JsonValue } from "../bridge.ts";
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
import {
  BlockIcon,
  CheckIcon,
  ChevronRightIcon,
  CloseIcon,
  CopyIcon,
  ExpandMoreIcon,
  RefreshIcon,
  ShareIcon,
} from "./Icons.tsx";
import { SessionThumbnail, UserBubble } from "./UserBubble.tsx";

function prettyJson(value: JsonValue): string {
  if (typeof value === "string") return value;
  if (value === null) return "";
  return JSON.stringify(value, null, 2);
}

function asObj(value: JsonValue | undefined): Record<string, JsonValue> | null {
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    return value as Record<string, JsonValue>;
  }
  return null;
}

const CopyCodeBox = memo(function CopyCodeBox({
  label,
  text,
  strings,
}: {
  label: string;
  text: string;
  strings: ChatStrings;
}) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="code-box">
      <div className="code-box-bar">
        <span className="code-box-head">{label}</span>
        <button
          type="button"
          className="md-code-copy-btn"
          aria-label={copied ? strings.copied : strings.copy}
          title={copied ? strings.copied : strings.copy}
          onClick={() => {
            postToApp({ type: "copy", text });
            setCopied(true);
            window.setTimeout(() => setCopied(false), 1500);
          }}
        >
          {copied ? <CheckIcon size={15} /> : <CopyIcon size={15} />}
        </button>
      </div>
      <pre className="code-box-pre">{text}</pre>
    </div>
  );
});

const ThinkingView = memo(function ThinkingView({
  item,
  strings,
  onUpdate,
}: {
  item: ThinkingItem;
  strings: ChatStrings;
  onUpdate?: () => void;
}) {
  const [open, setOpen] = useState(item.live);
  const touched = useRef(false);
  // ui.md §2.1: expanded while thinking, folded once it ends, unless the user toggled it by hand.
  useEffect(() => {
    if (!item.live && !touched.current) setOpen(false);
  }, [item.live]);
  const label = item.live
    ? strings.thinking
    : item.millis != null
      ? strings.thoughtFor(Math.max(1, Math.round(item.millis / 1000)))
      : strings.thought;

  return (
    <div className="thinking-block">
      <button
        type="button"
        className="collapse-header"
        onClick={() => {
          touched.current = true;
          setOpen((v) => !v);
        }}
      >
        <ThinkingTitle label={label} live={item.live} />
        <span className={clsx("chevron", !open && "closed")}>
          <ExpandMoreIcon size={16} />
        </span>
      </button>
      {open ? (
        <div className="thinking-body-wrap">
          <span className="thinking-dot">
            <span className={clsx("thinking-dot-inner", !item.live && "inactive")} />
          </span>
          <div className="thinking-content">
            <Markdown
              content={item.text}
              loading={item.live}
              cacheKey={item.key}
              disableLink
              strings={strings}
              onUpdate={onUpdate}
            />
          </div>
        </div>
      ) : null}
    </div>
  );
});

const CommandTaskPanel = memo(function CommandTaskPanel({
  taskId,
  generation,
  taskSnapshot,
  strings,
}: {
  taskId: string;
  generation: number;
  taskSnapshot: JsonValue | undefined;
  strings: ChatStrings;
}) {
  useEffect(() => {
    postToApp({ type: "task", generation, task_id: taskId, op: "watch" });
    return () => {
      postToApp({ type: "task", generation, task_id: taskId, op: "unwatch" });
    };
  }, [generation, taskId]);

  const snapshotObj = asObj(taskSnapshot);
  const rawError = snapshotObj?.error;
  const errorObj = asObj(rawError);
  const errorMsg =
    typeof rawError === "string"
      ? rawError
      : errorObj
        ? (typeof errorObj.message === "string" && errorObj.message.length > 0
            ? errorObj.message
            : typeof errorObj.code === "string"
              ? errorObj.code
              : null)
        : null;
  const outputObj =
    (snapshotObj ? asObj(snapshotObj.command_output) ?? asObj(snapshotObj.result) : null) ?? null;
  const stdout = outputObj && typeof outputObj.stdout === "string" ? outputObj.stdout : "";
  const stderr = outputObj && typeof outputObj.stderr === "string" ? outputObj.stderr : "";
  const combined = [stdout, stderr].filter((part) => part.length > 0).join("\n");
  const stdoutPath =
    outputObj && typeof outputObj.stdout_path === "string" ? outputObj.stdout_path : null;
  const stderrPath =
    outputObj && typeof outputObj.stderr_path === "string" ? outputObj.stderr_path : null;
  const state = snapshotObj && typeof snapshotObj.state === "string" ? snapshotObj.state : "";
  const isRunning = state === "created" || state === "queued" || state === "running";
  const cancelRequested = snapshotObj?.cancel_requested === true;

  return (
    <div className="task-panel">
      {combined.trim().length > 0 ? (
        <CopyCodeBox label={strings.commandOutput} text={combined} strings={strings} />
      ) : null}
      {stdoutPath ? <CopyCodeBox label="stdout" text={stdoutPath} strings={strings} /> : null}
      {stderrPath ? <CopyCodeBox label="stderr" text={stderrPath} strings={strings} /> : null}
      {errorMsg ? (
        <div className="task-error">
          <span>{errorMsg}</span>
          <button
            type="button"
            className="text-btn"
            onClick={() => postToApp({ type: "task", generation, task_id: taskId, op: "watch" })}
          >
            {strings.retry}
          </button>
        </div>
      ) : null}
      {isRunning ? (
        <button
          type="button"
          className="text-btn"
          disabled={cancelRequested}
          onClick={() => postToApp({ type: "task", generation, task_id: taskId, op: "cancel" })}
        >
          {strings.cancelCommand}
        </button>
      ) : null}
    </div>
  );
});

const ToolView = memo(function ToolView({
  item,
  generation,
  sessionId,
  imageRevision,
  taskOutputs,
  strings,
}: {
  item: ToolItem;
  generation: number;
  sessionId: string | null;
  imageRevision: number;
  taskOutputs: Record<string, JsonValue>;
  strings: ChatStrings;
}) {
  const [open, setOpen] = useState(false);
  const outcome = item.result?.outcome ?? null;
  const statusIcon =
    outcome === null ? null : outcome === "ok" ? (
      <CheckIcon size={16} />
    ) : outcome === "cancelled" ? (
      <BlockIcon size={16} />
    ) : (
      <CloseIcon size={16} />
    );
  const statusClass =
    outcome === null ? "pending" : outcome === "ok" ? "ok" : outcome === "cancelled" ? "cancelled" : "error";
  const summary = toolSummary(item.arguments);
  const resultObj = item.result ? asObj(item.result.output) : null;
  const taskId =
    item.tool === "command" && resultObj && typeof resultObj.task_id === "string"
      ? resultObj.task_id
      : null;

  return (
    <div className="tool-block">
      <div className="tool-header-row">
        <button type="button" className="tool-row" onClick={() => setOpen((v) => !v)}>
          {outcome === null ? (
            <Spinner />
          ) : (
            <span className={`tool-icon ${statusClass}`} aria-hidden="true">{statusIcon}</span>
          )}
          <span className="sr-only">
            {outcome === null
              ? strings.toolRunning
              : outcome === "ok"
                ? strings.toolOk
                : outcome === "cancelled"
                  ? strings.toolCancelled
                  : strings.toolFailed}
          </span>
          <span className="tool-title">
            {summary ? `${item.tool} \u00b7 ${summary}` : item.tool}
          </span>
        </button>
        {item.diffs.length > 0 ? (
          <button
            type="button"
            className="diff-badge-btn"
            onClick={() =>
              postToApp({
                type: "open_diff",
                generation,
                seq: item.diffs[0]?.seq ?? item.seq,
              })
            }
          >
            {item.hasTextDiff ? (
              <>
                <span className="added">+{item.added}</span>
                <span className="removed">-{item.removed}</span>
              </>
            ) : (
              <span className="changes-link">{strings.fileChanges}</span>
            )}
          </button>
        ) : null}
      </div>
      {open ? (
        <div className="tool-details">
          <CopyCodeBox
            label={strings.arguments}
            text={prettyJson(item.arguments)}
            strings={strings}
          />
          {item.result ? (
            <>
              <CopyCodeBox
                label={strings.result}
                text={prettyJson(item.result.output)}
                strings={strings}
              />
              {taskId ? (
                <CommandTaskPanel
                  taskId={taskId}
                  generation={generation}
                  taskSnapshot={taskOutputs[taskId]}
                  strings={strings}
                />
              ) : null}
              {sessionId && item.resultSeq != null && item.result.images && item.result.images.length > 0 ? (
                <div className="tool-images">
                  {item.result.images.map((_, index) => (
                    <SessionThumbnail
                      key={`${item.key}-img-${index}`}
                      src={`/session-image/${encodeURIComponent(sessionId)}/${item.resultSeq}/${index}?rev=${imageRevision}`}
                      alt={strings.screenshot}
                      fallbackLabel={strings.imageExpired}
                    />
                  ))}
                </div>
              ) : null}
              {item.result.output_truncated && item.resultSeq != null ? (
                <button
                  type="button"
                  className="text-btn"
                  onClick={() =>
                    postToApp({
                      type: "expand_tool",
                      generation,
                      seq: item.resultSeq!,
                    })
                  }
                >
                  {strings.showAll}
                </button>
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
  generation,
  strings,
}: {
  item: AskItem;
  generation: number;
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
            <button
              key={`${item.key}-opt-${index}`}
              type="button"
              className={`ask-option ${chosen ? "chosen" : ""}`}
              disabled={!open}
              onClick={() => {
                if (!open) return;
                postToApp({
                  type: "answer",
                  generation,
                  call_id: item.callId,
                  option,
                });
              }}
            >
              <span className="ask-num">{index + 1}.</span>
              <span className="ask-opt-text">{option}</span>
              {chosen ? (
                <span className="added ask-mark">
                  <CheckIcon size={18} />
                </span>
              ) : open ? (
                <span className="muted ask-mark">
                  <ChevronRightIcon size={18} />
                </span>
              ) : null}
            </button>
          );
        })}
        {item.cancelled ? (
          <div className="ask-note">{strings.askCancelled}</div>
        ) : item.answer !== null && !item.options.includes(item.answer) ? (
          <div className="ask-option chosen">
            <span className="ask-opt-text">{item.answer}</span>
            <span className="added ask-mark">
              <CheckIcon size={18} />
            </span>
          </div>
        ) : open ? (
          <button
            type="button"
            className="ask-option"
            onClick={() =>
              postToApp({
                type: "answer_other",
                generation,
                call_id: item.callId,
              })
            }
          >
            <span className="ask-opt-text">{strings.askOther}</span>
            <span className="muted ask-mark">
              <ChevronRightIcon size={18} />
            </span>
          </button>
        ) : null}
      </div>
    </div>
  );
});

const SummaryView = memo(function SummaryView({
  item,
  generation,
  strings,
}: {
  item: SummaryItem;
  generation: number;
  strings: ChatStrings;
}) {
  return (
    <div className="summary-block">
      <button
        type="button"
        className="summary-divider"
        onClick={() => postToApp({ type: "open_summary", generation, seq: item.seq })}
      >
        <span className="divider-line" />
        <span className="summary-label">{strings.compacted}</span>
        <span className="divider-line" />
      </button>
    </div>
  );
});

const EndedView = memo(function EndedView({
  item,
  generation,
  running,
  strings,
}: {
  item: EndedItem;
  generation: number;
  running: boolean;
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
        {item.retry && !running ? (
          <button
            type="button"
            className="text-btn"
            onClick={() => postToApp({ type: "retry", generation })}
          >
            {strings.retry}
          </button>
        ) : null}
      </div>
      {details && item.error ? <div className="ended-details">{item.error}</div> : null}
    </div>
  );
});

const ReplyView = memo(function ReplyView({
  item,
  generation,
  running,
  endsTurn,
  strings,
  onUpdate,
}: {
  item: ReplyItem;
  generation: number;
  running: boolean;
  endsTurn: boolean;
  strings: ChatStrings;
  onUpdate?: () => void;
}) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="reply-block">
      <Markdown
        content={item.text}
        loading={item.live}
        cacheKey={item.key}
        strings={strings}
        onUpdate={onUpdate}
      />
      {!item.complete && !item.live ? <div className="reply-incomplete">{strings.incomplete}</div> : null}
      {endsTurn && !item.live ? (
        <div className="reply-actions">
          <button
            type="button"
            className={clsx("reply-icon-btn", copied && "added")}
            aria-label={copied ? strings.copied : strings.copy}
            title={copied ? strings.copied : strings.copy}
            onClick={() => {
              postToApp({ type: "copy", text: item.text });
              setCopied(true);
              window.setTimeout(() => setCopied(false), 1500);
            }}
          >
            {copied ? <CheckIcon /> : <CopyIcon />}
          </button>
          {!running ? (
            <button
              type="button"
              className="reply-icon-btn"
              aria-label={strings.regenerate}
              title={strings.regenerate}
              onClick={() => postToApp({ type: "regenerate", generation, seq: item.seq })}
            >
              <RefreshIcon />
            </button>
          ) : null}
          <button
            type="button"
            className="reply-icon-btn"
            aria-label={strings.exportMarkdown}
            title={strings.exportMarkdown}
            onClick={() => postToApp({ type: "export", generation, seq: item.seq })}
          >
            <ShareIcon />
          </button>
        </div>
      ) : null}
    </div>
  );
});

const FoldedView = memo(function FoldedView({
  item,
  generation,
  sessionId,
  imageRevision,
  running,
  editEnabled,
  turnEndKeys,
  taskOutputs,
  strings,
  onUpdate,
}: {
  item: FoldedItem;
  generation: number;
  sessionId: string | null;
  imageRevision: number;
  running: boolean;
  editEnabled: boolean;
  turnEndKeys: Set<string>;
  taskOutputs: Record<string, JsonValue>;
  strings: ChatStrings;
  onUpdate?: () => void;
}) {
  const [open, setOpen] = useState(false);
  return (
    <div className="folded-block">
      <button type="button" className="collapse-header" onClick={() => setOpen((v) => !v)}>
        <span>{strings.foldedSteps(item.items.length)}</span>
        <span className={clsx("chevron", !open && "closed")}>
          <ExpandMoreIcon size={16} />
        </span>
      </button>
      {open ? (
        <div className="folded-children">
          {item.items.map((child) => (
            <ChatItemRow
              key={child.key}
              item={child}
              generation={generation}
              sessionId={sessionId}
              imageRevision={imageRevision}
              running={running}
              editEnabled={editEnabled}
              endsTurn={turnEndKeys.has(child.key)}
              turnEndKeys={turnEndKeys}
              taskOutputs={taskOutputs}
              strings={strings}
              onUpdate={onUpdate}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
});

export const ChatItemRow = memo(function ChatItemRow({
  item,
  generation,
  sessionId,
  imageRevision,
  running,
  editEnabled,
  endsTurn,
  turnEndKeys,
  taskOutputs,
  strings,
  onUpdate,
}: {
  item: ChatViewItem;
  generation: number;
  sessionId: string | null;
  imageRevision: number;
  running: boolean;
  editEnabled: boolean;
  endsTurn: boolean;
  turnEndKeys: Set<string>;
  taskOutputs: Record<string, JsonValue>;
  strings: ChatStrings;
  onUpdate?: () => void;
}) {
  switch (item.type) {
    case "user":
      return (
        <UserBubble
          item={item}
          generation={generation}
          sessionId={sessionId}
          imageRevision={imageRevision}
          editEnabled={editEnabled}
          strings={strings}
        />
      );
    case "thinking":
      return <ThinkingView item={item} strings={strings} onUpdate={onUpdate} />;
    case "reply":
      return (
        <ReplyView
          item={item}
          generation={generation}
          running={running}
          endsTurn={endsTurn}
          strings={strings}
          onUpdate={onUpdate}
        />
      );
    case "tool":
      return (
        <ToolView
          item={item}
          generation={generation}
          sessionId={sessionId}
          imageRevision={imageRevision}
          taskOutputs={taskOutputs}
          strings={strings}
        />
      );
    case "ask":
      return <AskView item={item} generation={generation} strings={strings} />;
    case "summary":
      return <SummaryView item={item} generation={generation} strings={strings} />;
    case "ended":
      return (
        <EndedView
          item={item}
          generation={generation}
          running={running}
          strings={strings}
        />
      );
    case "folded":
      return (
        <FoldedView
          item={item}
          generation={generation}
          sessionId={sessionId}
          imageRevision={imageRevision}
          running={running}
          editEnabled={editEnabled}
          turnEndKeys={turnEndKeys}
          taskOutputs={taskOutputs}
          strings={strings}
          onUpdate={onUpdate}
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
        <WaitingDots />
      ) : (
        <span className="activity-pulse" aria-hidden="true" />
      )}
      <span className="activity-label">{label}</span>
    </div>
  );
}

/** The thinking title; while thinking goes on, a highlight sweeps it on the shared pulse. */
function ThinkingTitle({ label, live }: { label: string; live: boolean }) {
  const now = usePulse();
  if (!live || now === null) return <span className="thinking-title">{label}</span>;
  return (
    <span className="thinking-title thinking-shimmer" style={{ backgroundPosition: `${shimmerPosition(now)}% 0` }}>
      {label}
    </span>
  );
}

function Spinner() {
  const now = usePulse();
  return (
    <span
      className="spinner"
      aria-hidden="true"
      style={now === null ? undefined : { transform: `rotate(${spinnerAngle(now)}deg)` }}
    />
  );
}

function WaitingDots() {
  const now = usePulse();
  return (
    <span className="waiting-dots" aria-hidden="true">
      {[0, 1, 2].map((index) => (
        <span key={index} className="waiting-dot" style={now === null ? undefined : { opacity: dotOpacity(now, index) }} />
      ))}
    </span>
  );
}
