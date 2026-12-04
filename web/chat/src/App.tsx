import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  applyAppMessage,
  createInitialBridgeState,
  postToApp,
  subscribeFromApp,
  type ChatBridgeState,
  type StylePayload,
} from "./bridge.ts";
import { ActivityRow, ChatItemRow } from "./components/AssistantView.tsx";
import {
  createScrollFollowState,
  engageStickyScroll,
  isNearTopPrefetch,
  reduceUserScroll,
} from "./scroll.ts";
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
  const [showJumpToBottom, setShowJumpToBottom] = useState(false);
  const [runtimeError, setRuntimeError] = useState<string | null>(null);

  const scrollRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const scrollStateRef = useRef(createScrollFollowState());
  const requestedOlderKeyRef = useRef<string | null>(null);
  const prependAnchorRef = useRef<{
    generation: number;
    firstSeq: number;
    scrollHeight: number;
  } | null>(null);

  useEffect(() => {
    const onError = (event: ErrorEvent) => {
      setRuntimeError(event.message || "Unhandled script error");
    };
    const onRejection = (event: PromiseRejectionEvent) => {
      const reason = event.reason instanceof Error ? event.reason.message : String(event.reason);
      setRuntimeError(reason || "Unhandled promise rejection");
    };
    window.addEventListener("error", onError);
    window.addEventListener("unhandledrejection", onRejection);
    return () => {
      window.removeEventListener("error", onError);
      window.removeEventListener("unhandledrejection", onRejection);
    };
  }, []);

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

  const snapToBottom = useCallback((forceSticky = false) => {
    const el = scrollRef.current;
    if (!el) return;
    if (forceSticky || scrollStateRef.current.sticky) {
      el.scrollTop = el.scrollHeight;
      scrollStateRef.current = engageStickyScroll(el.scrollTop);
      setShowJumpToBottom(false);
    }
  }, []);

  const maybePrefetchOlder = useCallback(
    (el: HTMLDivElement) => {
      if (!state.hasOlder || firstSeq === undefined) return;
      if (
        !isNearTopPrefetch({
          scrollTop: el.scrollTop,
          scrollHeight: el.scrollHeight,
          clientHeight: el.clientHeight,
        })
      ) {
        return;
      }
      const key = `${state.generation}:${firstSeq}`;
      if (requestedOlderKeyRef.current === key) return;
      requestedOlderKeyRef.current = key;
      prependAnchorRef.current = {
        generation: state.generation,
        firstSeq,
        scrollHeight: el.scrollHeight,
      };
      postToApp({
        type: "load_older",
        generation: state.generation,
        before_seq: firstSeq,
      });
    },
    [state.hasOlder, state.generation, firstSeq],
  );

  // Follow content & bottom inset changes when sticky.
  useLayoutEffect(() => {
    const content = contentRef.current;
    const scroll = scrollRef.current;
    if (!content || !scroll) return;
    const observer = new ResizeObserver(() => {
      if (scrollStateRef.current.sticky) {
        scroll.scrollTop = scroll.scrollHeight;
        scrollStateRef.current = engageStickyScroll(scroll.scrollTop);
        setShowJumpToBottom(false);
      } else {
        setShowJumpToBottom(
          reduceUserScroll(scrollStateRef.current, {
            scrollTop: scroll.scrollTop,
            scrollHeight: scroll.scrollHeight,
            clientHeight: scroll.clientHeight,
          }).showJumpToBottom,
        );
      }
    });
    observer.observe(content);
    observer.observe(scroll);
    return () => observer.disconnect();
  }, []);

  // Keep reading position stable when older records prepend above.
  useLayoutEffect(() => {
    const scroll = scrollRef.current;
    const anchor = prependAnchorRef.current;
    if (
      scroll &&
      anchor &&
      anchor.generation === state.generation &&
      firstSeq !== undefined &&
      firstSeq < anchor.firstSeq
    ) {
      const delta = scroll.scrollHeight - anchor.scrollHeight;
      if (delta > 0) {
        scroll.scrollTop += delta;
        scrollStateRef.current = {
          ...scrollStateRef.current,
          lastScrollTop: scroll.scrollTop,
        };
      }
      prependAnchorRef.current = null;
    }
  }, [state.generation, firstSeq, state.records.length]);

  // Reset follow state on session/generation switch or explicit scroll_to_bottom command.
  useLayoutEffect(() => {
    requestedOlderKeyRef.current = null;
    prependAnchorRef.current = null;
    snapToBottom(true);
  }, [state.generation, state.sessionId, state.scrollToBottomSignal, snapToBottom]);

  // Keep bottom sticky when keyboard inset changes frame-by-frame.
  useLayoutEffect(() => {
    snapToBottom(false);
  }, [state.bottomPx, snapToBottom]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const onScroll = () => {
      const next = reduceUserScroll(scrollStateRef.current, {
        scrollTop: el.scrollTop,
        scrollHeight: el.scrollHeight,
        clientHeight: el.clientHeight,
      });
      scrollStateRef.current = next;
      setShowJumpToBottom(next.showJumpToBottom);
      maybePrefetchOlder(el);
    };
    el.addEventListener("scroll", onScroll, { passive: true });
    maybePrefetchOlder(el);
    return () => el.removeEventListener("scroll", onScroll);
  }, [maybePrefetchOlder]);

  return (
    <div className="chat-viewport">
      {runtimeError ? (
        <div className="error-banner" role="alert">
          <span className="error-banner-text">
            {strings.renderError}: {runtimeError}
          </span>
          <button
            type="button"
            className="text-btn"
            onClick={() => window.location.reload()}
          >
            {strings.reload}
          </button>
        </div>
      ) : null}
      <div ref={scrollRef} className="chat-scroll" data-session-id={state.sessionId ?? ""}>
        <div ref={contentRef} className="chat-column">
          {state.hasOlder && firstSeq !== undefined ? (
            <button
              type="button"
              className="load-older-btn"
              onClick={() => {
                const el = scrollRef.current;
                if (el) {
                  prependAnchorRef.current = {
                    generation: state.generation,
                    firstSeq,
                    scrollHeight: el.scrollHeight,
                  };
                }
                postToApp({
                  type: "load_older",
                  generation: state.generation,
                  before_seq: firstSeq,
                });
              }}
            >
              {strings.loadOlder}
            </button>
          ) : null}

          {view.items.map((item) => (
            <ChatItemRow
              key={item.key}
              item={item}
              generation={state.generation}
              sessionId={state.sessionId}
              imageRevision={state.imageRevision}
              running={view.running}
              endsTurn={view.turnEndKeys.has(item.key)}
              turnEndKeys={view.turnEndKeys}
              taskOutputs={state.taskOutputs}
              strings={strings}
              onUpdate={snapToBottom}
            />
          ))}

          {activity ? <ActivityRow label={activity.label} waitingDots={activity.waitingDots} /> : null}
        </div>
      </div>

      {showJumpToBottom ? (
        <button
          type="button"
          className="jump-bottom-fab"
          aria-label={strings.latestMessage}
          onClick={() => {
            const el = scrollRef.current;
            if (!el) return;
            scrollStateRef.current = engageStickyScroll(el.scrollHeight);
            setShowJumpToBottom(false);
            el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
          }}
        >
          <span aria-hidden="true">{"\u2193"}</span>
        </button>
      ) : null}
    </div>
  );
}
