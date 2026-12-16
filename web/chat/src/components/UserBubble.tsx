import { memo, useEffect, useRef, useState } from "react";
import { postToApp } from "../bridge.ts";
import type { ChatStrings } from "../strings.ts";
import { attachmentLabel, isImageAttachment, type UserItem } from "../view.ts";

const LONG_PRESS_MS = 400;
const DEFAULT_SLOP_PX = 8;

export const SessionThumbnail = memo(function SessionThumbnail({
  src,
  alt,
  fallbackLabel,
}: {
  src: string;
  alt: string;
  fallbackLabel: string;
}) {
  const [retryCount, setRetryCount] = useState(0);
  const [failedKey, setFailedKey] = useState<string | null>(null);
  const currentKey = `${src}#${retryCount}`;
  const effectiveSrc = retryCount > 0 ? `${src}${src.includes("?") ? "&" : "?"}retry=${retryCount}` : src;
  if (failedKey === currentKey) {
    return (
      <button
        type="button"
        className="thumb-fallback"
        onClick={() => setRetryCount((n) => n + 1)}
      >
        {fallbackLabel}
      </button>
    );
  }
  return (
    <img
      className="thumb-img"
      src={effectiveSrc}
      alt={alt}
      loading="lazy"
      onError={() => setFailedKey(currentKey)}
    />
  );
});

export const UserBubble = memo(function UserBubble({
  item,
  generation,
  sessionId,
  imageRevision,
  editEnabled,
  touchSlop,
  strings,
}: {
  item: UserItem;
  generation: number;
  sessionId: string | null;
  imageRevision: number;
  editEnabled: boolean;
  touchSlop?: number;
  strings: ChatStrings;
}) {
  const canEdit = editEnabled && item.editable;
  const hasText = item.text.length > 0;
  const slop = touchSlop ?? DEFAULT_SLOP_PX;
  const pressRef = useRef<{ timer: number; x: number; y: number } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [menuPlacement, setMenuPlacement] = useState<"above" | "below" | null>(null);
  const menuOpen = menuPlacement !== null;

  const clearPress = () => {
    if (pressRef.current) {
      window.clearTimeout(pressRef.current.timer);
      pressRef.current = null;
    }
  };

  useEffect(() => {
    const cancelOnSwipe = () => clearPress();
    const scrollEl = menuRef.current?.closest(".chat-scroll") ?? document;
    scrollEl.addEventListener("hg-nav-swipe-start", cancelOnSwipe);
    return () => {
      clearPress();
      scrollEl.removeEventListener("hg-nav-swipe-start", cancelOnSwipe);
    };
  }, []);

  useEffect(() => {
    if (!menuOpen) return;
    const onPointerDown = (event: PointerEvent) => {
      if (menuRef.current && event.target instanceof Node && menuRef.current.contains(event.target)) return;
      setMenuPlacement(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setMenuPlacement(null);
    };
    const onScroll = () => setMenuPlacement(null);
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [menuOpen]);

  return (
    <div className="user-row" ref={menuRef}>
      {item.automated ? <div className="user-meta">{strings.automation}</div> : null}
      {item.attachments.length > 0 ? (
        <div className="user-attachments">
          {item.attachments.map((name, index) => {
            const label = attachmentLabel(name);
            if (!item.pending && sessionId && isImageAttachment(name)) {
              const src = `/session-image/${encodeURIComponent(sessionId)}/${item.seq}/${index}?rev=${imageRevision}`;
              return (
                <div key={`${item.key}-att-${index}`} className="user-image-wrap">
                  <SessionThumbnail
                    src={src}
                    alt={label}
                    fallbackLabel={strings.imageUnavailable}
                  />
                  <div className="user-meta">{label}</div>
                </div>
              );
            }
            return (
              <div key={`${item.key}-att-${index}`} className="att-chip" title={label}>
                {/* A long path gives up its folders first: the file name always shows whole. */}
                <span className="att-dir">{label.slice(0, label.lastIndexOf("/") + 1)}</span>
                <span className="att-name">{label.slice(label.lastIndexOf("/") + 1)}</span>
              </div>
            );
          })}
        </div>
      ) : null}
      {hasText ? (
        <div className="user-bubble-wrap">
          {menuPlacement ? (
            <div className={`bubble-menu ${menuPlacement === "below" ? "below" : ""}`} role="menu">
              {canEdit ? (
                <button
                  type="button"
                  role="menuitem"
                  className="bubble-menu-btn"
                  onClick={() => {
                    setMenuPlacement(null);
                    postToApp({
                      type: "edit",
                      generation,
                      seq: item.seq,
                      text: item.text,
                    });
                  }}
                >
                  {strings.editAndResend}
                </button>
              ) : null}
              <button
                type="button"
                role="menuitem"
                className="bubble-menu-btn"
                onClick={() => {
                  setMenuPlacement(null);
                  postToApp({ type: "copy", text: item.text });
                }}
              >
                {strings.copy}
              </button>
            </div>
          ) : null}
          <div
            className="user-bubble editable"
            onContextMenu={(event) => {
              event.preventDefault();
            }}
            onPointerDown={(event) => {
              clearPress();
              // Use screen coordinates so host-side left-swipe translation cannot mask finger travel.
              const startX = event.screenX;
              const startY = event.screenY;
              const targetEl = event.currentTarget;
              const timer = window.setTimeout(() => {
                pressRef.current = null;
                const scrollEl = targetEl.closest(".chat-scroll");
                const topLimit = scrollEl ? scrollEl.getBoundingClientRect().top : 0;
                const spaceAbove = targetEl.getBoundingClientRect().top - topLimit;
                setMenuPlacement(spaceAbove < 64 ? "below" : "above");
              }, LONG_PRESS_MS);
              pressRef.current = { timer, x: startX, y: startY };
            }}
            onPointerMove={(event) => {
              const current = pressRef.current;
              if (!current) return;
              const dx = event.screenX - current.x;
              const dy = event.screenY - current.y;
              if (dx * dx + dy * dy > slop * slop) {
                clearPress();
              }
            }}
            onPointerUp={clearPress}
            onPointerCancel={clearPress}
          >
            {item.text}
            {canEdit ? (
              <button
                type="button"
                className="sr-only"
                onClick={() => postToApp({ type: "edit", generation, seq: item.seq, text: item.text })}
              >
                {strings.editAndResend}
              </button>
            ) : null}
            <button
              type="button"
              className="sr-only"
              onClick={() => postToApp({ type: "copy", text: item.text })}
            >
              {strings.copy}
            </button>
          </div>
        </div>
      ) : null}
      {item.awaiting ? <div className="user-meta">{strings.awaiting}</div> : null}
    </div>
  );
});
