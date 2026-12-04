import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  createScrollFollowState,
  engageStickyScroll,
  isNearBottom,
  isNearTopPrefetch,
  reduceUserScroll,
} from "../src/scroll.ts";

describe("scroll follow state machine (O12)", () => {
  it("stays sticky when near bottom within 40px and only disengages on upward scroll", () => {
    let state = engageStickyScroll(1400);
    assert.equal(state.sticky, true);
    assert.equal(state.showJumpToBottom, false);

    // Content grows below viewport without user scrolling up -> stays sticky
    state = reduceUserScroll(state, {
      scrollTop: 1400,
      scrollHeight: 2000,
      clientHeight: 500,
    });
    assert.equal(state.sticky, true);
    assert.equal(state.showJumpToBottom, false);

    // User scrolls upward -> freezes follow and shows FAB
    state = reduceUserScroll(state, {
      scrollTop: 1200,
      scrollHeight: 2000,
      clientHeight: 500,
    });
    assert.equal(state.sticky, false);
    assert.equal(state.showJumpToBottom, true);

    // Scrolling further up stays non-sticky
    state = reduceUserScroll(state, {
      scrollTop: 900,
      scrollHeight: 2000,
      clientHeight: 500,
    });
    assert.equal(state.sticky, false);

    // Scrolling back within 40px of bottom re-engages sticky
    state = reduceUserScroll(state, {
      scrollTop: 1470,
      scrollHeight: 2000,
      clientHeight: 500,
    });
    assert.equal(state.sticky, true);
    assert.equal(state.showJumpToBottom, false);
  });

  it("handles top prefetch within one screen of top", () => {
    assert.equal(isNearBottom({ scrollTop: 970, scrollHeight: 1500, clientHeight: 500 }), true);
    assert.equal(isNearBottom({ scrollTop: 950, scrollHeight: 1500, clientHeight: 500 }), false);

    assert.equal(isNearTopPrefetch({ scrollTop: 480, scrollHeight: 3000, clientHeight: 500 }), true);
    assert.equal(isNearTopPrefetch({ scrollTop: 650, scrollHeight: 3000, clientHeight: 500 }), false);

    const fresh = createScrollFollowState();
    assert.equal(fresh.sticky, true);
  });
});
