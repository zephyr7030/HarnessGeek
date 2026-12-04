// Adapted from deepseek-ai/chat-demo@cdf9617 (MIT License).
export const STICKY_THRESHOLD_PX = 40;

export interface ScrollMetrics {
  scrollTop: number;
  scrollHeight: number;
  clientHeight: number;
}

export interface ScrollFollowState {
  sticky: boolean;
  lastScrollTop: number;
  showJumpToBottom: boolean;
}

export function createScrollFollowState(): ScrollFollowState {
  return {
    sticky: true,
    lastScrollTop: 0,
    showJumpToBottom: false,
  };
}

export function isNearBottom(metrics: ScrollMetrics): boolean {
  return metrics.scrollHeight - metrics.scrollTop - metrics.clientHeight < STICKY_THRESHOLD_PX;
}

export function isNearTopPrefetch(metrics: ScrollMetrics): boolean {
  return metrics.scrollTop <= Math.max(metrics.clientHeight, 1);
}

export function hasScrollableOverflow(metrics: ScrollMetrics): boolean {
  return metrics.scrollHeight > metrics.clientHeight + STICKY_THRESHOLD_PX;
}

export function reduceUserScroll(
  state: ScrollFollowState,
  metrics: ScrollMetrics,
): ScrollFollowState {
  const nearBottom = isNearBottom(metrics);
  let sticky = state.sticky;
  // Disengage follow only when the user actually scrolls upward away from the bottom edge;
  // content/layout growth that happens before ResizeObserver runs must not break follow.
  if (nearBottom) {
    sticky = true;
  } else if (metrics.scrollTop < state.lastScrollTop) {
    sticky = false;
  }
  const showJumpToBottom = !sticky && hasScrollableOverflow(metrics);
  return {
    sticky,
    lastScrollTop: metrics.scrollTop,
    showJumpToBottom,
  };
}

export function engageStickyScroll(scrollHeight: number): ScrollFollowState {
  return {
    sticky: true,
    lastScrollTop: scrollHeight,
    showJumpToBottom: false,
  };
}
