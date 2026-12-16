import type { StringsPayload } from "./strings.ts";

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
  /** The phone's animations are off: endless motion stands still. */
  reduced_motion?: boolean;
  colors: Record<string, string>;
  locale: string;
  touch_slop_px?: number;
  strings?: StringsPayload;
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
  | { type: "insets"; top_px: number; bottom_px: number }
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

export type NavigationSwipe = {
  type: "navigation_swipe";
  generation: number;
  direction: "left" | "right";
  phase: "drag" | "release" | "cancel";
  distance_px: number;
  /** On release: how fast the finger moved over its last moments, per second, in the swipe's direction. */
  velocity_px_s?: number;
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
  | { type: "open_summary"; generation: number; seq: number }
  | NavigationSwipe;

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
  sessionEpoch: number;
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
  topPx: number;
  bottomPx: number;
  toolResults: Record<number, TranscriptRecord>;
  taskOutputs: Record<string, JsonValue>;
  imageRevision: number;
  scrollToBottomSignal: number;
}

export function createInitialBridgeState(): ChatBridgeState {
  return {
    generation: 0,
    sessionEpoch: 0,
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
    topPx: 0,
    bottomPx: 0,
    toolResults: {},
    taskOutputs: {},
    imageRevision: 0,
    scrollToBottomSignal: 0,
  };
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
  return {
    ...state,
    records: kept,
    lastSeq: record.seq,
    streaming,
    retry: null,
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
          reduced_motion: message.reduced_motion,
          colors: message.colors,
          locale: message.locale,
          touch_slop_px: message.touch_slop_px,
          strings: message.strings,
        },
      };
    case "insets":
      return { ...state, topPx: Math.max(0, message.top_px), bottomPx: Math.max(0, message.bottom_px) };
    case "session": {
      if (message.generation < state.generation) return state;
      let next: ChatBridgeState = {
        ...state,
        generation: message.generation,
        sessionEpoch: state.sessionEpoch + 1,
        sessionId: message.session_id,
        sessionState: message.state,
        records: [],
        lastSeq: 0,
        hasOlder: message.has_older,
        rewinds: [],
        streaming: null,
        retry: null,
        pending: [],
        sending: false,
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
        const stillRunning = event.state === "running" || event.state === "queued";
        return { ...state, sessionState: event.state, retry: stillRunning ? state.retry : null };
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
      const updated: StreamingReply | null =
        event.kind === "thinking"
          ? { ...current, thinking: current.thinking + (event.text ?? "") }
          : event.kind === "text"
            ? { ...current, text: current.text + (event.text ?? "") }
            : event.kind === "tool_call" && typeof event.tool === "string"
              ? { ...current, tools: [...current.tools, event.tool] }
              : null;
      if (!updated) return state;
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
