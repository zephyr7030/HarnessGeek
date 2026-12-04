import { useEffect, useState } from "react";
import {
  applyAppMessage,
  createInitialBridgeState,
  postToApp,
  subscribeFromApp,
  type ChatBridgeState,
  type StylePayload,
  type TranscriptRecord,
} from "./bridge.ts";

function applyStyleVars(style: StylePayload | null): void {
  if (!style || typeof document === "undefined") return;
  const root = document.documentElement;
  root.style.colorScheme = style.dark ? "dark" : "light";
  root.style.setProperty("--hg-font-scale", String(style.font_scale || 1));
  for (const [key, value] of Object.entries(style.colors)) {
    root.style.setProperty(`--hg-${key.replaceAll("_", "-")}`, value);
  }
}

function summarizeRecord(record: TranscriptRecord): string {
  const body = record.body;
  switch (body.kind) {
    case "user":
      return body.text;
    case "assistant":
      return body.text || (body.thinking?.map((part) => part.text ?? "").join("") ?? "");
    case "tool_call":
      return `${body.tool}(${JSON.stringify(body.arguments)})`;
    case "tool_result":
      return `${body.outcome}: ${typeof body.output === "string" ? body.output : JSON.stringify(body.output)}`;
    case "diff":
      return `${body.path}: ${body.change.type}`;
    case "summary":
      return body.text;
    case "rewind":
      return `rewind -> #${body.to_seq}`;
    case "turn_end":
      return `turn ${body.status}${body.error ? `: ${body.error}` : ""}`;
  }
}

export function App() {
  const [state, setState] = useState<ChatBridgeState>(() => createInitialBridgeState());

  useEffect(() => {
    const unsubscribe = subscribeFromApp((message) => {
      setState((prev) => applyAppMessage(prev, message));
    });
    postToApp({ type: "ready" });
    return unsubscribe;
  }, []);

  useEffect(() => {
    applyStyleVars(state.style);
  }, [state.style]);

  useEffect(() => {
    if (typeof document === "undefined") return;
    document.documentElement.style.setProperty("--hg-bottom-inset", `${state.bottomPx}px`);
  }, [state.bottomPx]);

  const firstSeq = state.records[0]?.seq;
  const isZh = state.style?.locale?.toLowerCase().startsWith("zh") ?? false;

  return (
    <div className="chat-scroll" data-session-id={state.sessionId ?? ""}>
      <div className="skeleton-list">
        {state.hasOlder && firstSeq !== undefined ? (
          <button
            type="button"
            className="skeleton-load-older"
            onClick={() =>
              postToApp({
                type: "load_older",
                generation: state.generation,
                before_seq: firstSeq,
              })
            }
          >
            {isZh ? "加载更早记录" : "Load older"}
          </button>
        ) : null}

        {state.records.map((record) => {
          const isUser = record.body.kind === "user";
          return (
            <div key={record.seq} className={`skeleton-row ${isUser ? "user" : ""}`}>
              <div className="skeleton-meta">
                #{record.seq} · {record.body.kind}
              </div>
              <div>{summarizeRecord(record)}</div>
            </div>
          );
        })}

        {state.streaming ? (
          <div className="skeleton-row streaming">
            <div className="skeleton-meta">#{state.streaming.seq} · streaming</div>
            <div>{state.streaming.text || state.streaming.thinking || state.streaming.tools.join(", ")}</div>
          </div>
        ) : null}

        {state.pending.map((item) => (
          <div key={`pending-${item.id}`} className="skeleton-row user">
            <div className="skeleton-meta">pending</div>
            <div>{item.text}</div>
          </div>
        ))}
      </div>
    </div>
  );
}
