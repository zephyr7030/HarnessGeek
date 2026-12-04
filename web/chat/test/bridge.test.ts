import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  applyAppMessage,
  createInitialBridgeState,
  type AppMessage,
  type TranscriptRecord,
} from "../src/bridge.ts";

function userRecord(seq: number, text: string): TranscriptRecord {
  return {
    seq,
    at_ms: seq * 1000,
    model: null,
    body: {
      kind: "user",
      text,
      source: "user",
    },
  };
}

function assistantRecord(seq: number, text: string): TranscriptRecord {
  return {
    seq,
    at_ms: seq * 1000,
    model: "openai/gpt-5",
    body: {
      kind: "assistant",
      text,
      complete: true,
    },
  };
}

describe("bridge state", () => {
  it("applies style and bottom insets regardless of generation", () => {
    let state = createInitialBridgeState();
    state = applyAppMessage(state, {
      type: "style",
      dark: true,
      colors: { background: "#111318", primary: "#adc6ff" },
      font_scale: 1.15,
      locale: "zh-CN",
    });
    state = applyAppMessage(state, { type: "insets", bottom_px: 142.5 });
    assert.equal(state.style?.dark, true);
    assert.equal(state.style?.colors.background, "#111318");
    assert.equal(state.style?.font_scale, 1.15);
    assert.equal(state.bottomPx, 142.5);
  });

  it("drops stale generation messages and handles session switch cleanly", () => {
    let state = createInitialBridgeState();
    state = applyAppMessage(state, {
      type: "session",
      generation: 3,
      session_id: "s-3",
      state: "running",
      records: [userRecord(10, "hi"), assistantRecord(11, "hello")],
      has_older: true,
    });
    assert.equal(state.generation, 3);
    assert.equal(state.records.length, 2);
    assert.equal(state.hasOlder, true);

    const staleRecords: AppMessage = {
      type: "records",
      generation: 2,
      records: [userRecord(12, "stale")],
    };
    state = applyAppMessage(state, staleRecords);
    assert.equal(state.records.length, 2);

    const staleSession: AppMessage = {
      type: "session",
      generation: 1,
      session_id: "s-1",
      state: "idle",
      records: [],
      has_older: false,
    };
    state = applyAppMessage(state, staleSession);
    assert.equal(state.generation, 3);
    assert.equal(state.sessionId, "s-3");
  });

  it("handles rewind and filters voided older records", () => {
    let state = createInitialBridgeState();
    state = applyAppMessage(state, {
      type: "session",
      generation: 1,
      session_id: "s-1",
      state: "idle",
      records: [userRecord(5, "keep"), assistantRecord(6, "drop")],
      has_older: true,
    });
    state = applyAppMessage(state, {
      type: "records",
      generation: 1,
      records: [
        {
          seq: 7,
          at_ms: 7000,
          model: null,
          body: { kind: "rewind", to_seq: 5 },
        },
      ],
    });
    assert.deepEqual(
      state.records.map((r) => r.seq),
      [5],
    );

    state = applyAppMessage(state, {
      type: "older",
      generation: 1,
      records: [userRecord(4, "earlier"), userRecord(6, "voided")],
      has_older: false,
    });
    assert.deepEqual(
      state.records.map((r) => r.seq),
      [4, 5],
    );
    assert.equal(state.hasOlder, false);
  });

  it("tracks streaming deltas and clears stream when committed record arrives", () => {
    let state = createInitialBridgeState();
    state = applyAppMessage(state, {
      type: "session",
      generation: 1,
      session_id: "s-1",
      state: "running",
      records: [userRecord(1, "q")],
      has_older: false,
    });
    state = applyAppMessage(state, {
      type: "stream",
      generation: 1,
      event: { kind: "thinking", seq: 2, text: "hmm" },
    });
    state = applyAppMessage(state, {
      type: "stream",
      generation: 1,
      event: { kind: "text", seq: 2, text: "ans" },
    });
    assert.equal(state.streaming?.thinking, "hmm");
    assert.equal(state.streaming?.text, "ans");

    state = applyAppMessage(state, {
      type: "records",
      generation: 1,
      records: [assistantRecord(2, "ans")],
    });
    assert.equal(state.streaming, null);
    assert.equal(state.records.length, 2);
  });

  it("clears attachment-only and text interjections combined into an answer", () => {
    let state = createInitialBridgeState();
    state = applyAppMessage(state, {
      type: "session",
      generation: 1,
      session_id: "s-1",
      state: "waiting",
      records: [
        userRecord(1, "go"),
        {
          seq: 2,
          at_ms: 2000,
          model: "openai/gpt-5",
          body: {
            kind: "tool_call",
            call_id: "q",
            tool: "ask_user",
            arguments: { action: "ask", input: { question: "Which?" } },
          },
        },
      ],
      has_older: false,
    });
    state = applyAppMessage(state, {
      type: "stream",
      generation: 1,
      event: {
        kind: "pending",
        sending: false,
        items: [
          { id: 1, text: "", attachments: ["a.png"], after_seq: 1, interjection: true },
          { id: 2, text: "follow-up", attachments: [], after_seq: 1, interjection: true },
        ],
      },
    });
    state = applyAppMessage(state, {
      type: "records",
      generation: 1,
      records: [
        {
          seq: 3,
          at_ms: 3000,
          model: null,
          body: {
            kind: "user",
            text: "\n\nfollow-up",
            attachments: ["a.png"],
            source: "answer",
            answers_call: "q",
          },
        },
      ],
    });
    assert.deepEqual(state.pending, []);
  });
});
