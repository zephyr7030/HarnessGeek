import clsx from "clsx";
import { type ReactNode, useEffect, useRef, useState } from "react";

/**
 * Content that opens and closes with a height transition (ui.md §1). Opening inserts it and CSS
 * `@starting-style` grows it from closed; closing keeps it mounted until the transition ends.
 * Content already open when the block first renders, such as a page that loads, shows at once.
 */
export function Collapse({ open, children }: { open: boolean; children: ReactNode }) {
  const [mounted, setMounted] = useState(open);
  const instant = useRef(open);

  useEffect(() => {
    if (open) {
      setMounted(true);
      return;
    }
    instant.current = false;
    // Without animations no transition ends, so nothing would unmount it.
    if (document.body.classList.contains("reduce-motion")) {
      setMounted(false);
      return;
    }
    // Safety net when a hidden WebView skips transitionend while closing.
    const timer = window.setTimeout(() => setMounted(false), 320);
    return () => window.clearTimeout(timer);
  }, [open]);

  if (!open && !mounted) return null;
  return (
    <div
      className={clsx("collapse", !open && "closing", instant.current && "instant")}
      onTransitionEnd={(event) => {
        if (event.target === event.currentTarget && event.propertyName === "grid-template-rows" && !open) {
          setMounted(false);
        }
      }}
    >
      <div className="collapse-inner">{children}</div>
    </div>
  );
}
