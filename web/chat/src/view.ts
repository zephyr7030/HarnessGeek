import type {
  ChatBridgeState,
  FileChange,
  JsonValue,
  RecordBody,
  TranscriptRecord,
} from "./bridge.ts";
import type { ChatStrings } from "./strings.ts";

export interface DiffRef {
  seq: number;
  path: string;
  change: FileChange;
}

export type ToolResultBody = Extract<RecordBody, { kind: "tool_result" }>;

export interface UserItem {
  type: "user";
  key: string;
  seq: number;
  text: string;
  attachments: string[];
  automated: boolean;
  /** Only a message the user sent themselves opens a turn the backend lets them edit. */
  editable: boolean;
  awaiting: boolean;
  pending: boolean;
}

export interface ThinkingItem {
  type: "thinking";
  key: string;
  seq: number;
  text: string;
  millis: number | null;
  live: boolean;
}

export interface ReplyItem {
  type: "reply";
  key: string;
  seq: number;
  text: string;
  complete: boolean;
  live: boolean;
}

export interface ToolItem {
  type: "tool";
  key: string;
  seq: number;
  callId: string;
  tool: string;
  arguments: JsonValue;
  result: ToolResultBody | null;
  resultSeq: number | null;
  diffs: DiffRef[];
  hasTextDiff: boolean;
  added: number;
  removed: number;
}

export interface AskItem {
  type: "ask";
  key: string;
  seq: number;
  callId: string;
  question: string;
  options: string[];
  answer: string | null;
  cancelled: boolean;
}

export interface SummaryItem {
  type: "summary";
  key: string;
  seq: number;
  text: string;
}

export interface FoldedItem {
  type: "folded";
  key: string;
  items: ChatViewItem[];
  tools: number;
}

export interface EndedItem {
  type: "ended";
  key: string;
  seq: number;
  status: string;
  error: string | null;
  cause: string | null;
  retry: boolean;
}

export type ChatViewItem =
  | UserItem
  | ThinkingItem
  | ReplyItem
  | ToolItem
  | AskItem
  | SummaryItem
  | FoldedItem
  | EndedItem;

export interface ActivityInfo {
  label: string;
  waitingDots: boolean;
}

export interface ChatView {
  items: ChatViewItem[];
  turnEndKeys: Set<string>;
  activeTool: string | null;
  running: boolean;
}

export interface RecordedView {
  items: ChatViewItem[];
  turnEndKeys: Set<string>;
  activeTool: string | null;
  hasAwaitingInterjection: boolean;
}

const ASK_USER = "ask_user";
const TURN_OPENINGS = new Set(["user", "automation", "session"]);
const SUMMARY_KEYS = ["operation", "command", "path", "url", "name", "query", "package", "text", "id"];
const SUMMARY_LIMIT = 80;
const UPLOAD_PREFIX = /^(att|img)-[0-9a-f]{8}-/;

export function isImageAttachment(name: string): boolean {
  const match = UPLOAD_PREFIX.exec(name);
  return match?.[1] === "img";
}

export function attachmentLabel(name: string): string {
  if (name.startsWith("/")) return name;
  const base = name.includes("/") ? name.slice(name.lastIndexOf("/") + 1) : name;
  return base.replace(UPLOAD_PREFIX, "");
}

function asObject(value: JsonValue | undefined): Record<string, JsonValue> | null {
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    return value as Record<string, JsonValue>;
  }
  return null;
}

export function toolSummary(args: JsonValue): string {
  const obj = asObject(args);
  const action = obj && typeof obj.action === "string" ? obj.action : "";
  // A tool with one action takes its input as the arguments themselves.
  const input = obj ? (asObject(obj.input) ?? obj) : null;
  let detail: string | undefined;
  if (input) {
    for (const key of SUMMARY_KEYS) {
      if (typeof input[key] === "string") {
        detail = input[key] as string;
        break;
      }
    }
    if (!detail) {
      const target = asObject(input.target);
      if (target && typeof target.value === "string") {
        detail = target.value;
      }
    }
    if (!detail) {
      for (const value of Object.values(input)) {
        if (typeof value === "string") {
          detail = value;
          break;
        }
      }
    }
  }
  const firstLine = detail ? detail.split(/\r?\n/, 1)[0] : undefined;
  const line = [action || null, firstLine ?? null].filter(Boolean).join(" ");
  return line.length > SUMMARY_LIMIT ? `${line.slice(0, SUMMARY_LIMIT)}\u2026` : line;
}

function joinThinking(record: TranscriptRecord): string {
  if (record.body.kind !== "assistant" || !record.body.thinking) return "";
  return record.body.thinking
    .filter((block) => block.type === "thinking" && block.text)
    .map((block) => block.text ?? "")
    .join("\n\n");
}

function foldItems(
  items: ChatViewItem[],
  ends: Array<{ seq: number; completed: boolean }>,
  activeFrom: number | null,
): ChatViewItem[] {
  const folded: ChatViewItem[] = [];
  let piece: ChatViewItem[] = [];
  let endIndex = 0;

  const pushFoldedGroup = (group: ChatViewItem[]) => {
    if (group.length === 0) return;
    folded.push({
      type: "folded",
      key: `f${group[0].key}`,
      items: group,
      tools: group.filter((step) => step.type === "tool").length,
    });
  };

  const flush = () => {
    if (piece.length === 0) return;
    const turn = ends[endIndex];
    if (turn && !turn.completed) {
      // Stopped, failed, or interrupted turn (docs/ui.md §2.1): keep earlier completed
      // thinking/tool runs folded (matching running-turn grouping, without exploding the
      // whole history on stop), while leaving any non-ok tool and the trailing step where
      // the turn stopped visible.
      let tailStart = piece.length;
      if (tailStart > 0 && piece[tailStart - 1].type === "tool") {
        tailStart -= 1;
        while (tailStart > 0 && piece[tailStart - 1].type === "thinking") {
          tailStart -= 1;
        }
      } else if (tailStart > 0 && piece[tailStart - 1].type === "thinking") {
        while (tailStart > 0 && piece[tailStart - 1].type === "thinking") {
          tailStart -= 1;
        }
      }
      let group: ChatViewItem[] = [];
      const flushGroup = () => {
        if (group.some((step) => step.type === "tool")) pushFoldedGroup(group);
        else folded.push(...group);
        group = [];
      };
      for (let i = 0; i < tailStart; i += 1) {
        const step = piece[i];
        if (step.type === "thinking" || (step.type === "tool" && step.result?.outcome === "ok")) {
          group.push(step);
        } else {
          flushGroup();
          folded.push(step);
        }
      }
      flushGroup();
      for (let i = tailStart; i < piece.length; i += 1) {
        folded.push(piece[i]);
      }
    } else if (turn && turn.completed) {
      let answer: ReplyItem | null = null;
      for (let i = piece.length - 1; i >= 0; i -= 1) {
        const candidate = piece[i];
        if (candidate.type === "reply") {
          answer = candidate;
          break;
        }
      }
      const process = piece.filter((step) => step !== answer && step.type !== "ask");
      if (!process.some((step) => step.type === "tool" || step.type === "reply")) {
        folded.push(...piece);
      } else {
        // Fold process runs between ask_user items without reordering post-answer tools before the question.
        let segment: ChatViewItem[] = [];
        const flushSegment = () => {
          if (segment.length === 0) return;
          if (segment.some((step) => step.type === "tool" || step.type === "reply")) {
            pushFoldedGroup(segment);
          } else {
            folded.push(...segment);
          }
          segment = [];
        };
        for (const step of piece) {
          if (step === answer || step.type === "ask") {
            flushSegment();
            folded.push(step);
          } else {
            segment.push(step);
          }
        }
        flushSegment();
      }
    } else {
      // A running piece (docs/ui.md §2.1): adjacent finished thinking and finished tool calls
      // fold together; reply text, a question or a running tool ends the group, and the
      // streaming thinking, which is not recorded yet, stays outside it.
      let group: ChatViewItem[] = [];
      const flushGroup = () => {
        if (group.some((step) => step.type === "tool")) pushFoldedGroup(group);
        else folded.push(...group);
        group = [];
      };
      for (const step of piece) {
        if (step.type === "thinking" || (step.type === "tool" && step.result !== null)) {
          group.push(step);
        } else {
          flushGroup();
          folded.push(step);
        }
      }
      flushGroup();
    }
    piece = [];
  };

  for (const item of items) {
    const seq =
      item.type === "thinking" || item.type === "tool" || item.type === "reply" || item.type === "ask"
        ? item.seq
        : null;
    if (seq === null) {
      flush();
      folded.push(item);
      continue;
    }
    while (endIndex < ends.length && ends[endIndex].seq <= seq) {
      flush();
      endIndex += 1;
    }
    if (endIndex === ends.length && activeFrom !== null && seq < activeFrom) {
      folded.push(item);
    } else {
      piece.push(item);
    }
  }
  flush();
  return folded;
}

export function deriveActiveTool(
  state: ChatBridgeState,
  recordedTool = activeRecordedTool(state.records),
): string | null {
  if (state.streaming && state.streaming.tools.length > 0) {
    return state.streaming.tools[state.streaming.tools.length - 1];
  }
  return recordedTool;
}

function activeRecordedTool(records: TranscriptRecord[]): string | null {
  const closed = new Set<string>();
  const answered = new Set<string>();
  let lastEnd = 0;
  for (const record of records) {
    if (record.body.kind === "tool_result") closed.add(record.body.call_id);
    if (record.body.kind === "user" && record.body.answers_call) answered.add(record.body.answers_call);
    if (record.body.kind === "turn_end") lastEnd = record.seq;
  }
  for (const record of records) {
    if (
      record.seq > lastEnd &&
      record.body.kind === "tool_call" &&
      !closed.has(record.body.call_id) &&
      !answered.has(record.body.call_id)
    ) {
      return record.body.tool;
    }
  }
  return null;
}

export function deriveRecordedView(
  records: TranscriptRecord[],
  toolResults: ChatBridgeState["toolResults"],
): RecordedView {
  const results = new Map<string, { seq: number; body: ToolResultBody }>();
  const answers = new Map<string, string>();
  const diffs = new Map<string, DiffRef[]>();
  let lastEnd: number | null = null;
  let lastReply: number | null = null;

  for (const record of records) {
    const body = record.body;
    if (body.kind === "tool_result") {
      results.set(body.call_id, { seq: record.seq, body });
    } else if (body.kind === "user" && body.answers_call) {
      answers.set(body.answers_call, body.text);
    } else if (body.kind === "diff") {
      const list = diffs.get(body.call_id) ?? [];
      list.push({ seq: record.seq, path: body.path, change: body.change });
      diffs.set(body.call_id, list);
    } else if (body.kind === "turn_end") {
      lastEnd = record.seq;
      lastReply = record.seq;
    } else if (body.kind === "assistant") {
      lastReply = record.seq;
    }
  }

  const turnAfterEnd =
    lastEnd !== null && records.some((r) => r.seq > lastEnd && r.body.kind === "user");

  const recorded: ChatViewItem[] = [];
  const ends: Array<{ seq: number; completed: boolean }> = [];
  let activeFrom: number | null = null;

  for (const record of records) {
    const body = record.body;
    switch (body.kind) {
      case "user":
        if (TURN_OPENINGS.has(body.source)) activeFrom = record.seq;
        if (body.answers_call == null && body.source !== "continuation") {
          const awaiting =
            body.source === "interjection" && (lastReply === null || lastReply <= record.seq);
          recorded.push({
            type: "user",
            key: `u${record.seq}`,
            seq: record.seq,
            text: body.text,
            attachments: body.attachments ?? [],
            automated: body.source === "automation",
            editable: body.source === "user",
            awaiting,
            pending: false,
          });
        }
        break;
      case "assistant": {
        const thinkingText = joinThinking(record);
        if (thinkingText.trim().length > 0) {
          recorded.push({
            type: "thinking",
            key: `t${record.seq}`,
            seq: record.seq,
            text: thinkingText,
            millis: body.thinking_ms ?? null,
            live: false,
          });
        }
        if (body.text.trim().length > 0 || !body.complete) {
          recorded.push({
            type: "reply",
            key: `r${record.seq}`,
            seq: record.seq,
            text: body.text,
            complete: body.complete,
            live: false,
          });
        }
        break;
      }
      case "tool_call": {
        const res = results.get(body.call_id);
        const fullOverride = res ? toolResults[res.seq] : undefined;
        const resultBody =
          fullOverride && fullOverride.body.kind === "tool_result" ? fullOverride.body : res?.body ?? null;
        if (body.tool === ASK_USER) {
          const input = asObject(asObject(body.arguments)?.input);
          const question = typeof input?.question === "string" ? input.question : "";
          const rawOptions = Array.isArray(input?.options) ? input.options : [];
          // A malformed, duplicate, or automation-rejected ask_user fails with outcome="error";
          // render it as a normal failed tool row instead of a fake cancelled question card.
          if (resultBody?.outcome === "error" || question.trim().length === 0) {
            const toolDiffs = diffs.get(body.call_id) ?? [];
            recorded.push({
              type: "tool",
              key: `c${record.seq}`,
              seq: record.seq,
              callId: body.call_id,
              tool: body.tool,
              arguments: body.arguments,
              result: resultBody,
              resultSeq: res?.seq ?? null,
              diffs: toolDiffs,
              hasTextDiff: toolDiffs.some((d) => d.change.type === "text"),
              added: toolDiffs.reduce((sum, d) => sum + (d.change.added ?? 0), 0),
              removed: toolDiffs.reduce((sum, d) => sum + (d.change.removed ?? 0), 0),
            });
          } else {
            recorded.push({
              type: "ask",
              key: `a${record.seq}`,
              seq: record.seq,
              callId: body.call_id,
              question,
              options: rawOptions.filter((opt): opt is string => typeof opt === "string"),
              answer: answers.get(body.call_id) ?? null,
              cancelled: resultBody?.outcome === "cancelled",
            });
          }
        } else {
          const toolDiffs = diffs.get(body.call_id) ?? [];
          recorded.push({
            type: "tool",
            key: `c${record.seq}`,
            seq: record.seq,
            callId: body.call_id,
            tool: body.tool,
            arguments: body.arguments,
            result: resultBody,
            resultSeq: res?.seq ?? null,
            diffs: toolDiffs,
            hasTextDiff: toolDiffs.some((d) => d.change.type === "text"),
            added: toolDiffs.reduce((sum, d) => sum + (d.change.added ?? 0), 0),
            removed: toolDiffs.reduce((sum, d) => sum + (d.change.removed ?? 0), 0),
          });
        }
        break;
      }
      case "summary":
        recorded.push({
          type: "summary",
          key: `s${record.seq}`,
          seq: record.seq,
          text: body.text,
        });
        break;
      case "turn_end":
        ends.push({ seq: record.seq, completed: body.status === "completed" });
        if (
          body.status === "failed" ||
          body.status === "interrupted" ||
          (body.status === "completed" && body.error != null)
        ) {
          recorded.push({
            type: "ended",
            key: `e${record.seq}`,
            seq: record.seq,
            status: body.status,
            error: body.error ?? null,
            cause: body.cause ?? null,
            retry: body.status !== "completed" && record.seq === lastEnd && !turnAfterEnd,
          });
        }
        break;
      case "tool_result":
      case "diff":
      case "rewind":
        break;
    }
  }

  const items = foldItems(recorded, ends, activeFrom);
  const turnEndKeys = new Set<string>();
  for (let i = 0; i < items.length; i += 1) {
    const item = items[i];
    const next = items[i + 1];
    if (
      item.type === "reply" &&
      (!next || next.type === "user" || next.type === "ended" || next.type === "summary")
    ) {
      turnEndKeys.add(item.key);
    }
  }
  return {
    items,
    turnEndKeys,
    activeTool: activeRecordedTool(records),
    hasAwaitingInterjection: items.some((item) => item.type === "user" && item.awaiting),
  };
}

export function recordedItems(view: RecordedView, streamingSeq: number | undefined): ChatViewItem[] {
  if (!view.hasAwaitingInterjection || streamingSeq === undefined) return view.items;
  return view.items.map((item) =>
    item.type === "user" && item.awaiting && streamingSeq > item.seq ? { ...item, awaiting: false } : item,
  );
}

export function deriveTransientItems(
  state: Pick<ChatBridgeState, "streaming" | "pending">,
): ChatViewItem[] {
  const transient: ChatViewItem[] = [];
  if (state.streaming) {
    if (state.streaming.thinking.length > 0) {
      transient.push({
        type: "thinking",
        key: `t${state.streaming.seq}`,
        seq: state.streaming.seq,
        text: state.streaming.thinking,
        millis: null,
        live: state.streaming.text.length === 0 && state.streaming.tools.length === 0,
      });
    }
    if (state.streaming.text.length > 0) {
      transient.push({
        type: "reply",
        key: `r${state.streaming.seq}`,
        seq: state.streaming.seq,
        text: state.streaming.text,
        complete: false,
        live: true,
      });
    }
  }
  for (const msg of state.pending) {
    transient.push({
      type: "user",
      key: `u-${msg.id}`,
      seq: -msg.id,
      text: msg.text,
      attachments: msg.attachments,
      automated: false,
      editable: false,
      awaiting: msg.interjection,
      pending: true,
    });
  }

  return transient;
}

export function deriveChatView(state: ChatBridgeState): ChatView {
  const recorded = deriveRecordedView(state.records, state.toolResults);
  return {
    items: [...recordedItems(recorded, state.streaming?.seq), ...deriveTransientItems(state)],
    turnEndKeys: recorded.turnEndKeys,
    activeTool: deriveActiveTool(state, recorded.activeTool),
    running: sessionRunning(state.sessionState),
  };
}

export function sessionRunning(sessionState: string): boolean {
  return sessionState === "running" || sessionState === "queued";
}

export function deriveActivity(
  state: ChatBridgeState,
  activeTool: string | null,
  strings: ChatStrings,
  nowMs: number = Date.now(),
): ActivityInfo | null {
  const running = sessionRunning(state.sessionState);
  const streaming = state.streaming;
  const writingTool = streaming && streaming.tools.length > 0 ? streaming.tools[streaming.tools.length - 1] : null;
  if (state.retry) {
    const sec = Math.max(0, Math.floor((state.retry.atMs - nowMs + 999) / 1000));
    return {
      label: strings.retrying(strings.causeText(state.retry.cause), sec, state.retry.attempt),
      waitingDots: true,
    };
  }
  if (state.sending && !running) return { label: strings.sending, waitingDots: true };
  if (state.sessionState === "queued") return { label: strings.queued, waitingDots: true };
  if (!running) return null;
  if (writingTool) return { label: strings.runningTool(writingTool), waitingDots: true };
  if (streaming && (streaming.text.length > 0 || streaming.thinking.length > 0)) return null;
  if (activeTool) return null;
  return { label: strings.waitingModel, waitingDots: true };
}

/**
 * The keys of rows added at the end of the conversation since `seen`: they enter with a transition
 * (ui.md §1). Rows loaded above the ones already seen, such as an older page, do not; a fold that
 * wraps an already-seen first row (`f<key>`) does not re-enter either.
 */
export function enteringKeys(keys: readonly string[], seen: ReadonlySet<string>): string[] {
  const alreadyPresent = (key: string): boolean => seen.has(key) || (key.startsWith("f") && seen.has(key.slice(1)));
  const lastSeen = keys.reduce((last, key, index) => (alreadyPresent(key) ? index : last), -1);
  return keys.filter((key, index) => index > lastSeen && !alreadyPresent(key));
}
