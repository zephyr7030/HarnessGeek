import { memo, useEffect, useRef, useState } from "react";
import { postToApp } from "../bridge.ts";
import type { ChatStrings } from "../strings.ts";
import { attachmentLabel, isImageAttachment, type UserItem } from "../view.ts";

const LONG_PRESS_MS = 400;
const MOVE_SLOP_PX = 10;

export const SessionThumbnail = memo(function SessionThumbnail({
  src,
  alt,
  fallbackLabel,
}: {
  src: string;
  alt: string;
  fallbackLabel: string;
}) {
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  if (failedSrc === src) {
    return <div className="thumb-fallback">{fallbackLabel}</div>;
  }
  return (
    <img
      className="thumb-img"
      src={src}
      alt={alt}
      loading="lazy"
      onError={() => setFailedSrc(src)}
    />
  );
});

export const UserBubble = memo(function UserBubble({
  item,
  generation,
  sessionId,
  imageRevision,
  editEnabled,
  strings,
}: {
  item: UserItem;
  generation: number;
  sessionId: string | null;
  imageRevision: number;
  editEnabled: boolean;
  strings: ChatStrings;
}) {
  const canEdit = editEnabled && !item.automated && !item.pending;
  const pressRef = useRef<{ timer: number; x: number; y: number } | null>(null);

  const clearPress = () => {
    if (pressRef.current) {
      window.clearTimeout(pressRef.current.timer);
      pressRef.current = null;
    }
  };

  useEffect(() => clearPress, []);

  return (
    <div className="user-row">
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
      <div
        className={`user-bubble ${canEdit ? "editable" : ""}`}
        onContextMenu={(event) => {
          if (canEdit) event.preventDefault();
        }}
        onPointerDown={(event) => {
          if (!canEdit) return;
          clearPress();
          const startX = event.clientX;
          const startY = event.clientY;
          const timer = window.setTimeout(() => {
            pressRef.current = null;
            postToApp({
              type: "edit",
              generation,
              seq: item.seq,
              text: item.text,
            });
          }, LONG_PRESS_MS);
          pressRef.current = { timer, x: startX, y: startY };
        }}
        onPointerMove={(event) => {
          const current = pressRef.current;
          if (!current) return;
          const dx = event.clientX - current.x;
          const dy = event.clientY - current.y;
          if (dx * dx + dy * dy > MOVE_SLOP_PX * MOVE_SLOP_PX) {
            clearPress();
          }
        }}
        onPointerUp={clearPress}
        onPointerCancel={clearPress}
      >
        {item.text}
        {canEdit ? (
          // Long press has no screen-reader gesture; this button is the same action, heard but not seen.
          <button
            type="button"
            className="sr-only"
            onClick={() => postToApp({ type: "edit", generation, seq: item.seq, text: item.text })}
          >
            {strings.editAndResend}
          </button>
        ) : null}
      </div>
      {item.awaiting ? <div className="user-meta">{strings.awaiting}</div> : null}
    </div>
  );
});
