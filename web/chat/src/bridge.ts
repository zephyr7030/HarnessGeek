export type JsonValue =
  | string
  | number
  | boolean
  | null
  | JsonValue[]
  | { [key: string]: JsonValue };

export interface ThinkingBlock {
  type: "thinking" | "redacted" | "signature";
  text?: string;
  data?: string;
}

export interface FileChange {
  type: "text" | "not_generated" | "operation";
  diff?: string;
  added?: number;
  removed?: number;
  reason?: string;
  operation?: string;
  destination?: string | null;
}

export type RecordBody =
  | {
      kind: "user";
      text: string;
      attachments?: string[];
      source: "user" | "interjection" | "answer" | "automation" | "session" | "continuation";
      answers_call?: string | null;
    }
  | {
      kind: "assistant";
      thinking?: ThinkingBlock[];
      text: string;
      complete: boolean;
      thinking_ms?: number | null;
    }
  | {
      kind: "tool_call";
      call_id: string;
      tool: string;
      arguments: JsonValue;
    }
  | {
      kind: "tool_result";
      call_id: string;
      outcome: "ok" | "error" | "cancelled";
      output: JsonValue;
      images?: string[];
      output_truncated?: boolean;
    }
  | {
      kind: "diff";
      call_id: string;
      path: string;
      change: FileChange;
    }
  | {
      kind: "summary";
      text: string;
      first_seq?: number;
      last_seq?: number;
    }
  | {
      kind: "rewind";
      to_seq: number;
    }
  | {
      kind: "turn_end";
      status: "completed" | "stopped" | "failed" | "interrupted";
      error?: string | null;
      cause?: string | null;
    };

export interface TranscriptRecord {
  seq: number;
  at_ms: number;
  model?: string | null;
  body: RecordBody;
}

export interface StylePayload {
  dark: boolean;
  colors: Record<string, string>;
  font_scale: number;
  locale: string;
}

export interface PendingMessage {
  id: number;
  text: string;
  attachments: string[];
  after_seq: number;
  interjection: boolean;
}

export type StreamEventPayload =
  | {
      kind: "thinking";
      seq: number;
      text: string;
    }
  | {
      kind: "text";
      seq: number;
      text: string;
    }
  | {
      kind: "tool_call";
      seq: number;
      call_id?: string;
      tool: string;
    }
  | {
      kind: "retry";
      attempt: number;
      delay_ms: number;
      cause?: string | null;
      message?: string | null;
    }
  | {
      kind: "pending";
      items: PendingMessage[];
      sending: boolean;
    }
  | {
      kind: "session_state";
      state: string;
    };

export type AppMessage =
  | ({ type: "style" } & StylePayload)
  | { type: "insets"; bottom_px: number }
  | {
      type: "session";
      generation: number;
      session_id: string | null;
      state: string;
      records: TranscriptRecord[];
      has_older: boolean;
    }
  | {
      type: "records";
      generation: number;
      records: TranscriptRecord[];
    }
  | {
      type: "older";
      generation: number;
      records: TranscriptRecord[];
      has_older: boolean;
    }
  | {
      type: "stream";
      generation: number;
      event: StreamEventPayload;
    }
  | {
      type: "tool_result";
      generation: number;
      seq: number;
      result: TranscriptRecord;
    }
  | {
      type: "task_output";
      generation: number;
      task_id: string;
      output: JsonValue;
    }
  | {
      type: "scroll_to_bottom";
      generation: number;
    }
  | {
      type: "images_changed";
      generation: number;
    };

export type PageMessage =
  | { type: "ready" }
  | { type: "load_older"; generation: number; before_seq: number }
  | { type: "expand_tool"; generation: number; seq: number }
  | { type: "task"; generation: number; task_id: string; op: "watch" | "unwatch" | "cancel" }
  | { type: "edit"; generation: number; seq: number; text: string }
  | { type: "regenerate"; generation: number; seq: number }
  | { type: "export"; generation: number; seq: number }
  | { type: "answer"; generation: number; call_id: string; option: string }
  | { type: "answer_other"; generation: number; call_id: string }
  | { type: "retry"; generation: number }
  | { type: "copy"; text: string }
  | { type: "open_link"; url: string }
  | { type: "open_diff"; generation: number; seq: number }
  | { type: "open_summary"; generation: number; seq: number };

export interface StreamingReply {
  seq: number;
  thinking: string;
  text: string;
  tools: string[];
}

export interface RetryState {
  attempt: number;
  atMs: number;
  cause: string | null;
  message: string | null;
}

export interface ChatBridgeState {
  generation: number;
  sessionId: string | null;
  sessionState: string;
  records: TranscriptRecord[];
  lastSeq: number;
  hasOlder: boolean;
  rewinds: Array<[number, number]>;
  streaming: StreamingReply | null;
  retry: RetryState | null;
  pending: PendingMessage[];
  sending: boolean;
  style: StylePayload | null;
  bottomPx: number;
  toolResults: Record<number, TranscriptRecord>;
  taskOutputs: Record<string, JsonValue>;
  imageRevision: number;
  scrollToBottomSignal: number;
}

export function createInitialBridgeState(): ChatBridgeState {
  return {
    generation: 0,
    sessionId: null,
    sessionState: "idle",
    records: [],
    lastSeq: 0,
    hasOlder: false,
    rewinds: [],
    streaming: null,
    retry: null,
    pending: [],
    sending: false,
    style: null,
    bottomPx: 0,
    toolResults: {},
    taskOutputs: {},
    imageRevision: 0,
    scrollToBottomSignal: 0,
  };
}

function matchArrivedPending(
  pending: PendingMessage[],
  record: TranscriptRecord,
): Set<number> {
  if (record.body.kind !== "user") return new Set();
  const body = record.body;
  const candidates = pending.filter((item) => item.after_seq < record.seq);
  if (body.answers_call == null) {
    const match = candidates.find((item) => item.text === body.text);
    return match ? new Set([match.id]) : new Set();
  }
  let end = 0;
  let first = true;
  const matched: number[] = [];
  for (const message of candidates.filter((item) => item.interjection)) {
    const start = first ? 0 : end + 2;
    const separatorMatches = first || body.text.startsWith("\n\n", end);
    if (!separatorMatches || !body.text.startsWith(message.text, start)) break;
    end = start + message.text.length;
    first = false;
    matched.push(message.id);
  }
  return end === body.text.length ? new Set(matched) : new Set();
}

function appendOneRecord(state: ChatBridgeState, record: TranscriptRecord): ChatBridgeState {
  if (record.seq <= state.lastSeq) return state;
  const kept =
    record.body.kind === "rewind"
      ? state.records.filter((item) => item.seq <= (record.body as { kind: "rewind"; to_seq: number }).to_seq)
      : [...state.records, record];
  const rewinds =
    record.body.kind === "rewind"
      ? [...state.rewinds, [record.body.to_seq, record.seq] as [number, number]]
      : state.rewinds;
  const streaming = state.streaming && state.streaming.seq > record.seq ? state.streaming : null;
  const arrived = matchArrivedPending(state.pending, record);
  const pending = arrived.size > 0 ? state.pending.filter((item) => !arrived.has(item.id)) : state.pending;
  return {
    ...state,
    records: kept,
    lastSeq: record.seq,
    streaming,
    retry: null,
    pending,
    rewinds,
  };
}

export function applyAppMessage(
  state: ChatBridgeState,
  message: AppMessage,
  nowMs: () => number = Date.now,
): ChatBridgeState {
  switch (message.type) {
    case "style":
      return {
        ...state,
        style: {
          dark: message.dark,
          colors: message.colors,
          font_scale: message.font_scale,
          locale: message.locale,
        },
      };
    case "insets":
      return { ...state, bottomPx: Math.max(0, message.bottom_px) };
    case "session": {
      if (message.generation < state.generation) return state;
      let next: ChatBridgeState = {
        ...state,
        generation: message.generation,
        sessionId: message.session_id,
        sessionState: message.state,
        records: [],
        lastSeq: 0,
        hasOlder: message.has_older,
        rewinds: [],
        streaming: null,
        retry: null,
        toolResults: {},
        taskOutputs: {},
      };
      for (const record of message.records) {
        next = appendOneRecord(next, record);
      }
      return next;
    }
    case "records": {
      if (message.generation !== state.generation) return state;
      let next = state;
      for (const record of message.records) {
        next = appendOneRecord(next, record);
      }
      return next;
    }
    case "older": {
      if (message.generation !== state.generation) return state;
      const firstSeq = state.records[0]?.seq ?? Number.MAX_SAFE_INTEGER;
      const kept = message.records.filter(
        (record) =>
          record.seq < firstSeq &&
          state.rewinds.every(([to, at]) => !(record.seq > to && record.seq < at)),
      );
      return {
        ...state,
        records: [...kept, ...state.records],
        hasOlder: message.has_older,
      };
    }
    case "stream": {
      if (message.generation !== state.generation) return state;
      const event = message.event;
      if (event.kind === "session_state") {
        return { ...state, sessionState: event.state };
      }
      if (event.kind === "pending") {
        return { ...state, pending: event.items, sending: event.sending };
      }
      if (event.kind === "retry") {
        return {
          ...state,
          streaming: null,
          retry: {
            attempt: event.attempt,
            atMs: nowMs() + Math.max(0, event.delay_ms),
            cause: event.cause ?? null,
            message: event.message ?? null,
          },
        };
      }
      if (event.seq <= state.lastSeq) return state;
      const current =
        state.streaming && state.streaming.seq === event.seq
          ? state.streaming
          : { seq: event.seq, thinking: "", text: "", tools: [] };
      const updated: StreamingReply =
        event.kind === "thinking"
          ? { ...current, thinking: current.thinking + event.text }
          : event.kind === "text"
            ? { ...current, text: current.text + event.text }
            : { ...current, tools: [...current.tools, event.tool] };
      return { ...state, streaming: updated, retry: null };
    }
    case "tool_result":
      if (message.generation !== state.generation) return state;
      return {
        ...state,
        toolResults: { ...state.toolResults, [message.seq]: message.result },
      };
    case "task_output":
      if (message.generation !== state.generation) return state;
      return {
        ...state,
        taskOutputs: { ...state.taskOutputs, [message.task_id]: message.output },
      };
    case "scroll_to_bottom":
      if (message.generation !== state.generation) return state;
      return { ...state, scrollToBottomSignal: state.scrollToBottomSignal + 1 };
    case "images_changed":
      if (message.generation !== state.generation) return state;
      return { ...state, imageRevision: state.imageRevision + 1 };
  }
}

export interface HostBridgeHandle {
  postMessage(data: string): void;
  addEventListener?(type: "message", listener: (event: MessageEvent<string>) => void): void;
  removeEventListener?(type: "message", listener: (event: MessageEvent<string>) => void): void;
  onmessage?: ((event: MessageEvent<string>) => void) | null;
}

declare global {
  interface Window {
    harnessgeekBridge?: HostBridgeHandle;
  }
}

export function postToApp(message: PageMessage): void {
  const bridge = typeof window !== "undefined" ? window.harnessgeekBridge : undefined;
  if (!bridge) return;
  bridge.postMessage(JSON.stringify(message));
}

export function subscribeFromApp(onMessage: (message: AppMessage) => void): () => void {
  const bridge = typeof window !== "undefined" ? window.harnessgeekBridge : undefined;
  if (!bridge) return () => {};
  const handle = (event: MessageEvent<string>) => {
    try {
      const parsed = JSON.parse(event.data) as AppMessage;
      onMessage(parsed);
    } catch {
      // Ignore malformed host frames; host owns serialization.
    }
  };
  if (typeof bridge.addEventListener === "function" && typeof bridge.removeEventListener === "function") {
    bridge.addEventListener("message", handle);
    return () => bridge.removeEventListener?.("message", handle);
  }
  bridge.onmessage = handle;
  return () => {
    if (bridge.onmessage === handle) bridge.onmessage = null;
  };
}
