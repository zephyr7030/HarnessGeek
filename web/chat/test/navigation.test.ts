import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { releaseVelocity } from "../src/navigation.ts";

describe("swipe release speed", () => {
  it("measures the last 100 ms of the swipe, per second", () => {
    assert.equal(releaseVelocity([]), 0);
    assert.equal(releaseVelocity([{ t: 0, d: 10 }]), 0);
    // A slow start no longer counts once the last 100 ms are fast.
    const samples = [{ t: 0, d: 0 }, { t: 200, d: 10 }, { t: 250, d: 40 }, { t: 300, d: 90 }];
    assert.equal(releaseVelocity(samples), 800);
  });
});
