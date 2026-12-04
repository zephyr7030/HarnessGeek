import { useEffect, useMemo, useState } from "react";
import {
  applyAppMessage,
  createInitialBridgeState,
  postToApp,
  subscribeFromApp,
  type ChatBridgeState,
  type StylePayload,
} from "./bridge.ts";
import { ActivityRow, ChatItemRow } from "./components/AssistantView.tsx";
import { getChatStrings } from "./strings.ts";
import { deriveActivity, deriveChatView } from "./view.ts";

function applyStyleVars(style: StylePayload | null): void {
  if (!style || typeof document === "undefined") return;
  const root = document.documentElement;
  root.style.colorScheme = style.dark ? "dark" : "light";
  document.body.classList.toggle("dark", style.dark);
  document.body.classList.toggle("light", !style.dark);
  root.style.setProperty("--hg-font-scale", String(style.font_scale || 1));
  root.style.setProperty("--hg-added", style.dark ? "#81c995" : "#2e7d32");
  root.style.setProperty("--hg-removed", style.dark ? "#f28b82" : "#c62828");
  for (const [key, value] of Object.entries(style.colors)) {
    root.style.setProperty(`--hg-${key.replaceAll("_", "-")}`, value);
  }
}

export function App() {
  const [state, setState] = useState<ChatBridgeState>(() => createInitialBridgeState());
  const [nowMs, setNowMs] = useState<number>(() => Date.now());

  useEffect(() => {
    const unsubscribe = subscribeFromApp((message) => {
      setState((prev) => applyAppMessage(prev, message));
    });
    postToApp({ type: "ready" });
    return unsubscribe;
  }, []);

  useEffect(() => {
    if (!state.retry) return;
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 250);
    return () => window.clearInterval(id);
  }, [state.retry]);

  useEffect(() => {
    applyStyleVars(state.style);
  }, [state.style]);

  useEffect(() => {
    if (typeof document === "undefined") return;
    document.documentElement.style.setProperty("--hg-bottom-inset", `${state.bottomPx}px`);
  }, [state.bottomPx]);

  const strings = useMemo(() => getChatStrings(state.style?.locale), [state.style?.locale]);
  const view = useMemo(() => deriveChatView(state), [state]);
  const activity = deriveActivity(state, view.activeTool, strings, nowMs);
  const firstSeq = state.records[0]?.seq;

  return (
    <div className="chat-scroll" data-session-id={state.sessionId ?? ""}>
      <div className="chat-column">
        {state.hasOlder && firstSeq !== undefined ? (
          <button
            type="button"
            className="load-older-btn"
            onClick={() =>
              postToApp({
                type: "load_older",
                generation: state.generation,
                before_seq: firstSeq,
              })
            }
          >
            {strings.loadOlder}
          </button>
        ) : null}

        {view.items.map((item) => (
          <ChatItemRow
            key={item.key}
            item={item}
            sessionId={state.sessionId}
            imageRevision={state.imageRevision}
            strings={strings}
          />
        ))}

        {activity ? <ActivityRow label={activity.label} waitingDots={activity.waitingDots} /> : null}
      </div>
    </div>
  );
}
