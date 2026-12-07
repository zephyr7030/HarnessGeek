import { useEffect, useState } from "react";

/**
 * The one clock behind every indicator that runs until something ends (thinking, waiting for the
 * model, a running tool). It ticks PULSE_HZ times a second instead of every display frame, so
 * these indicators redraw the page 15 times a second rather than at the screen's 120 Hz
 * (HANDOFF §3.8 FP3). With the phone's animations off it stops and the indicators stand still.
 */
const PULSE_HZ = 15;

let running = true;
let timer: number | undefined;
const listeners = new Set<(now: number | null) => void>();

function sync(): void {
  const wanted = running && listeners.size > 0;
  if (wanted && timer === undefined) {
    timer = window.setInterval(() => {
      const now = performance.now();
      listeners.forEach((listener) => listener(now));
    }, 1000 / PULSE_HZ);
  } else if (!wanted && timer !== undefined) {
    window.clearInterval(timer);
    timer = undefined;
  }
}

/** Starts or stops the clock; the App's style message decides (reduced_motion). */
export function setPulseRunning(on: boolean): void {
  if (running === on) return;
  running = on;
  sync();
  const now = on ? performance.now() : null;
  listeners.forEach((listener) => listener(now));
}

/** Milliseconds on the shared clock, or null while it stands still. */
export function usePulse(): number | null {
  const [now, setNow] = useState<number | null>(() => (running ? performance.now() : null));
  useEffect(() => {
    listeners.add(setNow);
    sync();
    return () => {
      listeners.delete(setNow);
      sync();
    };
  }, []);
  return now;
}

const SHIMMER_MS = 2000;
const SPIN_MS = 800;
const DOTS_MS = 900;
const DOT_DELAY_MS = 150;

/** Where the thinking title's highlight is (background-position, percent): it sweeps right to left. */
export function shimmerPosition(now: number): number {
  const t = (now % SHIMMER_MS) / SHIMMER_MS;
  return 100 * (1 - t) * (1 - t);
}

/** The running-tool spinner's angle in degrees. */
export function spinnerAngle(now: number): number {
  return ((now % SPIN_MS) / SPIN_MS) * 360;
}

/** Opacity of waiting dot [index]: dim, up to full for the middle third of its cycle, down again. */
export function dotOpacity(now: number, index: number): number {
  const t = (((now - index * DOT_DELAY_MS) % DOTS_MS) + DOTS_MS) % DOTS_MS / DOTS_MS;
  if (t < 1 / 3) return 0.3 + 0.7 * (t * 3);
  if (t < 2 / 3) return 1;
  return 1 - 0.7 * ((t - 2 / 3) * 3);
}
