import clsx from "clsx";
import { ArrowDownwardIcon } from "./components/Icons.tsx";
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
import { chatStrings } from "./strings.ts";
import { listenForChatSwipes } from "./navigation.ts";
import {
  deriveActiveTool,
  deriveActivity,
  deriveRecordedView,
  deriveTransientItems,
  enteringKeys,
  recordedItems,
  sessionRunning,
  type ChatViewItem,
} from "./view.ts";

/** Longer than the row entrance (--hg-motion-medium), so the transition always plays out. */
const ROW_ENTER_WINDOW_MS = 400;

/** The rows a conversation has shown, and until when each row that entered keeps animating. */
interface RowMotion {
  scope: string;
  history: readonly ChatViewItem[];
  seen: Set<string>;
  until: Map<string, number>;
}

function applyStyleVars(style: StylePayload | null): void {
  if (!style || typeof document === "undefined") return;
  const root = document.documentElement;
  root.style.colorScheme = style.dark ? "dark" : "light";
  document.body.classList.toggle("dark", style.dark);
  document.body.classList.toggle("light", !style.dark);
  document.body.classList.toggle("reduce-motion", style.reduced_motion === true);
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
    heightBefore: number;
    scrollTopBefore: number;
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
      if (message.type === "older") {
        const el = scrollRef.current;
        // CSS scroll anchoring suppresses anchoring at scrollTop == 0; preserve top item manually.
        if (el && el.scrollTop <= 1) {
          prependAnchorRef.current = {
            generation: message.generation,
            heightBefore: el.scrollHeight,
            scrollTopBefore: el.scrollTop,
          };
        } else {
          prependAnchorRef.current = null;
        }
      }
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

  const strings = useMemo(
    () => chatStrings(state.style?.strings, state.style?.locale),
    [state.style?.strings, state.style?.locale],
  );
  const { generation, sessionId, imageRevision, taskOutputs } = state;
  const touchSlop = state.style?.touch_slop_px;
  useEffect(() => {
    const viewport = scrollRef.current;
    if (!viewport || touchSlop === undefined) return;
    return listenForChatSwipes(viewport, generation, touchSlop);
  }, [generation, touchSlop]);
  const recorded = useMemo(() => deriveRecordedView(state.records, state.toolResults), [state.records, state.toolResults]);
  const interjectionStreamSeq = recorded.hasAwaitingInterjection ? state.streaming?.seq : undefined;
  const history = useMemo(() => recordedItems(recorded, interjectionStreamSeq), [recorded, interjectionStreamSeq]);
  const activity = deriveActivity(state, deriveActiveTool(state, recorded.activeTool), strings, nowMs);
  const running = sessionRunning(state.sessionState);
  const editEnabled = !running && state.sessionState !== "waiting";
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

  const renderRow = useCallback((item: ChatViewItem) => (
    <ChatItemRow
      key={`${generation}:${item.key}`}
      item={item}
      generation={generation}
      sessionId={sessionId}
      imageRevision={imageRevision}
      running={running}
      editEnabled={editEnabled}
      endsTurn={recorded.turnEndKeys.has(item.key)}
      turnEndKeys={recorded.turnEndKeys}
      taskOutputs={taskOutputs}
      strings={strings}
      onUpdate={snapToBottom}
    />
  ), [generation, sessionId, imageRevision, running, editEnabled, recorded.turnEndKeys, taskOutputs, strings, snapToBottom]);
  const transient = deriveTransientItems(state);
  // Rows added at the end keep their entering class for the length of the transition, so a row
  // re-rendered by streaming meanwhile does not cut it short.
  // History is looked through only when it changes; a streaming render brings live rows only,
  // after the last history row, which has been seen.
  const scope = `${generation}:${sessionId ?? ""}`;
  const transientKeys = transient.map((item) => item.key);
  const motionRef = useRef<RowMotion | null>(null);
  const now = performance.now();
  let motion = motionRef.current;
  if (motion === null || motion.scope !== scope) {
    motion = { scope, history, seen: new Set([...history.map((item) => item.key), ...transientKeys]), until: new Map() };
    motionRef.current = motion;
  } else {
    const keys = motion.history === history ? transientKeys : [...history.map((item) => item.key), ...transientKeys];
    for (const key of enteringKeys(keys, motion.seen)) motion.until.set(key, now + ROW_ENTER_WINDOW_MS);
    for (const key of keys) motion.seen.add(key);
    motion.history = history;
  }
  for (const [key, until] of motion.until) {
    if (until <= now) motion.until.delete(key);
  }
  const enteringSignature = [...motion.until.keys()].join("\n");
  const enteringSet = useMemo(() => new Set(enteringSignature ? enteringSignature.split("\n") : []), [enteringSignature]);
  const wrapRow = useCallback(
    (item: ChatViewItem) => (
      <div key={`${generation}:${item.key}`} className={clsx("row", enteringSet.has(item.key) && "row-enter")}>
        {renderRow(item)}
      </div>
    ),
    [generation, renderRow, enteringSet],
  );
  const historyRows = useMemo(() => history.map(wrapRow), [history, wrapRow]);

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
        requestedOlderKeyRef.current = null;
        return;
      }
      const key = `${state.generation}:${firstSeq}`;
      if (requestedOlderKeyRef.current === key) return;
      requestedOlderKeyRef.current = key;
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
        const next = reduceUserScroll(scrollStateRef.current, {
          scrollTop: scroll.scrollTop,
          scrollHeight: scroll.scrollHeight,
          clientHeight: scroll.clientHeight,
        });
        scrollStateRef.current = next;
        setShowJumpToBottom(next.showJumpToBottom);
      }
    });
    observer.observe(content);
    observer.observe(scroll);
    return () => observer.disconnect();
  }, []);

  // Preserve viewport position when older messages prepend while scrolled to scrollTop == 0.
  useLayoutEffect(() => {
    const anchor = prependAnchorRef.current;
    if (!anchor) return;
    prependAnchorRef.current = null;
    if (anchor.generation !== state.generation) return;
    const el = scrollRef.current;
    if (!el || el.scrollTop > 1) return;
    const delta = el.scrollHeight - anchor.heightBefore;
    if (delta > 0) {
      el.scrollTop = anchor.scrollTopBefore + delta;
      scrollStateRef.current = { ...scrollStateRef.current, lastScrollTop: el.scrollTop };
    }
  }, [state.generation, state.sessionId, state.records, state.hasOlder]);

  // Reset follow state on session/generation switch or explicit scroll_to_bottom command.
  useLayoutEffect(() => {
    prependAnchorRef.current = null;
    requestedOlderKeyRef.current = null;
    snapToBottom(true);
  }, [state.generation, state.sessionId, state.scrollToBottomSignal, snapToBottom]);

  // The insets change the list's padding: the input's rest band below, and above the top that
  // the App's lift of the page hides. A list at the bottom stays there; elsewhere scroll anchoring
  // keeps what is read in place.
  useLayoutEffect(() => {
    if (typeof document !== "undefined") {
      const root = document.documentElement.style;
      root.setProperty("--hg-top-inset", `${state.topPx}px`);
      root.setProperty("--hg-bottom-inset", `${state.bottomPx}px`);
    }
    snapToBottom(false);
  }, [state.topPx, state.bottomPx, snapToBottom]);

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
              onClick={() => postToApp({ type: "load_older", generation: state.generation, before_seq: firstSeq })}
            >
              {strings.loadOlder}
            </button>
          ) : null}

          {historyRows}
          {transient.map(wrapRow)}

          {activity ? <ActivityRow label={activity.label} waitingDots={activity.waitingDots} /> : null}
        </div>
        <div className={clsx("jump-bottom-anchor", showJumpToBottom && "shown")}>
          <button
              type="button"
              className="jump-bottom-fab"
              aria-label={strings.latestMessage}
              aria-hidden={!showJumpToBottom}
              tabIndex={showJumpToBottom ? 0 : -1}
              onClick={() => {
                const el = scrollRef.current;
                if (!el) return;
                scrollStateRef.current = engageStickyScroll(el.scrollTop);
                setShowJumpToBottom(false);
                el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
              }}
            >
              <ArrowDownwardIcon size={20} />
            </button>
        </div>
      </div>
    </div>
  );
}
