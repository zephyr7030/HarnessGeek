import { postToApp, type NavigationSwipe } from "./bridge.ts";

function ownsHorizontalScroll(target: Element, viewport: HTMLElement): boolean {
  for (let element: Element | null = target; element && element !== viewport; element = element.parentElement) {
    if (element.scrollWidth > element.clientWidth && /^(auto|scroll)$/.test(getComputedStyle(element).overflowX)) return true;
  }
  return false;
}

export function listenForChatSwipes(viewport: HTMLElement, generation: number, slop: number): () => void {
  let touch: { id: number; x: number; y: number; direction?: NavigationSwipe["direction"]; distance: number } | null = null;
  let frame = 0;

  let suppressClickUntil = 0;

  function send(phase: NavigationSwipe["phase"]) {
    if (!touch?.direction) return;
    postToApp({ type: "navigation_swipe", generation, direction: touch.direction, phase, distance_px: touch.distance });
  }

  function finish(phase: "release" | "cancel") {
    if (frame) window.cancelAnimationFrame(frame);
    frame = 0;
    if (touch?.direction) {
      suppressClickUntil = Date.now() + 300;
    }
    send(phase);
    touch = null;
  }

  function onClickCapture(event: MouseEvent) {
    if (Date.now() < suppressClickUntil) {
      event.preventDefault();
      event.stopPropagation();
    }
  }

  function onDown(event: PointerEvent) {
    if (event.pointerType !== "touch") return;
    if (!event.isPrimary) {
      finish("cancel");
      return;
    }
    const target = event.target;
    if (!(target instanceof Element) || target.closest("a,input,select,textarea,[contenteditable]") ||
        window.getSelection()?.isCollapsed === false || ownsHorizontalScroll(target, viewport)) return;
    touch = { id: event.pointerId, x: event.screenX, y: event.screenY, distance: 0 };
  }

  function onMove(event: PointerEvent) {
    if (touch?.id !== event.pointerId) return;
    if (window.getSelection()?.isCollapsed === false) {
      finish("cancel");
      return;
    }
    // Screen coordinates stay fixed as the host translates the page for the navigation preview.
    const dx = event.screenX - touch.x;
    const dy = event.screenY - touch.y;
    if (!touch.direction) {
      if (Math.max(Math.abs(dx), Math.abs(dy)) <= slop) return;
      if (Math.abs(dx) <= Math.abs(dy)) {
        touch = null;
        return;
      }
      touch.direction = dx < 0 ? "left" : "right";
    }
    touch.distance = Math.max(0, (touch.direction === "left" ? -dx : dx) - slop);
    if (!frame) {
      frame = window.requestAnimationFrame(() => {
        frame = 0;
        send("drag");
      });
    }
  }

  function onTouchMove(event: TouchEvent) {
    // Once horizontal navigation owns the gesture, keep Chromium pan-y from firing pointercancel.
    if (touch?.direction && event.cancelable) {
      event.preventDefault();
    }
  }

  function onUp(event: PointerEvent) {
    if (touch?.id !== event.pointerId) return;
    if (touch.direction) onMove(event);
    finish("release");
  }

  function onCancel() {
    finish("cancel");
  }

  viewport.addEventListener("pointerdown", onDown);
  viewport.addEventListener("pointermove", onMove);
  viewport.addEventListener("touchmove", onTouchMove, { passive: false });
  viewport.addEventListener("pointerup", onUp);
  viewport.addEventListener("pointercancel", onCancel);
  viewport.addEventListener("contextmenu", onCancel);
  viewport.addEventListener("click", onClickCapture, true);
  return () => {
    viewport.removeEventListener("pointerdown", onDown);
    viewport.removeEventListener("pointermove", onMove);
    viewport.removeEventListener("touchmove", onTouchMove);
    viewport.removeEventListener("pointerup", onUp);
    viewport.removeEventListener("pointercancel", onCancel);
    viewport.removeEventListener("contextmenu", onCancel);
    viewport.removeEventListener("click", onClickCapture, true);
    finish("cancel");
  };
}
