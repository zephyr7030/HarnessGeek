import { memo } from "react";
import { attachmentLabel, isImageAttachment, type UserItem } from "../view.ts";
import type { ChatStrings } from "../strings.ts";

export const UserBubble = memo(function UserBubble({
  item,
  sessionId,
  imageRevision,
  strings,
}: {
  item: UserItem;
  sessionId: string | null;
  imageRevision: number;
  strings: ChatStrings;
}) {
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
                  <img className="thumb-img" src={src} alt={label} loading="lazy" />
                  <div className="user-meta">{label}</div>
                </div>
              );
            }
            return (
              <div key={`${item.key}-att-${index}`} className="att-chip">
                {label}
              </div>
            );
          })}
        </div>
      ) : null}
      <div className="user-bubble">{item.text}</div>
      {item.awaiting ? <div className="user-meta">{strings.awaiting}</div> : null}
    </div>
  );
});
