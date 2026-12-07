import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { dotOpacity, shimmerPosition, spinnerAngle } from "../src/pulse.ts";

describe("indicators on the shared pulse", () => {
  it("sweep, spin and fade through their cycles", () => {
    assert.equal(shimmerPosition(0), 100);
    assert.equal(shimmerPosition(1000), 25);
    assert.equal(shimmerPosition(2000), 100);
    assert.equal(spinnerAngle(200), 90);
    assert.equal(dotOpacity(0, 0), 0.3);
    assert.equal(dotOpacity(450, 0), 1);
    assert.equal(dotOpacity(150, 1), 0.3);
    assert.ok(Math.abs(dotOpacity(899.999, 0) - 0.3) < 1e-3);
  });
});
