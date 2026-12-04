// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
import { useEffect, useRef, useState } from "react";

const MAX_WAIT = 2000;
const TIME_CONSUMING_RATE = 2;

/**
 * Throttles streaming markdown re-parses dynamically using 2x the previous render duration
 * (capped at 2s) and flushes immediately once streaming finishes.
 */
export const useThrottleMarkdownRender = (content: string, enable: boolean): string => {
  const startRef = useRef(performance.now());
  const updatableAtRef = useRef(0);
  const [output, setOutput] = useState(content);

  useEffect(() => {
    const now = performance.now();
    updatableAtRef.current =
      now + Math.min(MAX_WAIT, (now - startRef.current) * TIME_CONSUMING_RATE);
  }, [output]);

  useEffect(() => {
    if (!enable) return;
    const update = () => {
      startRef.current = performance.now();
      setOutput(content);
    };
    const delay = updatableAtRef.current - performance.now();
    if (delay <= 0) {
      update();
      return;
    }
    const timer = window.setTimeout(update, delay);
    return () => window.clearTimeout(timer);
  }, [content, enable]);

  return enable ? output : content;
};
