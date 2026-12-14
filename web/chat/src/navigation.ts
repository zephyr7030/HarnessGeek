import { postToApp, type NavigationSwipe } from "./bridge.ts";

function ownsHorizontalScroll(target: Element, viewport: HTMLElement): boolean {
  for (let element: Element | null = target; element && element !== viewport; element = element.parentElement) {
    if (element.scrollWidth > element.clientWidth && /^(auto|scroll)$/.test(getComputedStyle(element).overflowX)) return true;
  }
  return false;
}

/** How far back the release speed looks. */
const VELOCITY_WINDOW_MS = 100;

/** The speed over the samples of the last window, per second; 0 without two of them. */
export function releaseVelocity(samples: readonly { t: number; d: number }[]): number {
  const last = samples[samples.length - 1];
  if (!last) return 0;
  const first = samples.find((sample) => last.t - sample.t <= VELOCITY_WINDOW_MS) ?? last;
  return last.t > first.t ? ((last.d - first.d) / (last.t - first.t)) * 1000 : 0;
}

export function listenForChatSwipes(viewport: HTMLElement, generation: number, slop: number): () => void {
  let touch: {
    id: number;
    x: number;
    y: number;
    direction?: NavigationSwipe["direction"];
    distance: number;
    samples: { t: number; d: number }[];
  } | null = null;
  let frame = 0;

  let suppressClickUntil = 0;

  function send(phase: NavigationSwipe["phase"]) {
    if (!touch?.direction) return;
    const velocity = phase === "release" ? { velocity_px_s: releaseVelocity(touch.samples) } : {};
    postToApp({ type: "navigation_swipe", generation, direction: touch.direction, phase, distance_px: touch.distance, ...velocity });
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
    // A quick flick may move only once more: the speed counts from the touch.
    touch = { id: event.pointerId, x: event.screenX, y: event.screenY, distance: 0, samples: [{ t: event.timeStamp, d: 0 }] };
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
    touch.samples.push({ t: event.timeStamp, d: touch.distance });
    while (touch.samples.length > 2 && event.timeStamp - touch.samples[0].t > VELOCITY_WINDOW_MS) touch.samples.shift();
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
