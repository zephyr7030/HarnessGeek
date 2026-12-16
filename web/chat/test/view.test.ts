import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  applyAppMessage,
  createInitialBridgeState,
  type ChatBridgeState,
  type TranscriptRecord,
} from "../src/bridge.ts";
import { chatStrings, formatTemplate } from "../src/strings.ts";
import {
  attachmentLabel,
  deriveActivity,
  deriveActiveTool,
  deriveChatView,
  deriveRecordedView,
  deriveTransientItems,
  enteringKeys,
  isImageAttachment,
  recordedItems,
  toolSummary,
  type AskItem,
  type EndedItem,
  type FoldedItem,
  type ReplyItem,
  type ToolItem,
  type UserItem,
} from "../src/view.ts";

function buildSessionState(records: TranscriptRecord[], sessionState = "idle"): ChatBridgeState {
  let state = createInitialBridgeState();
  state = applyAppMessage(state, {
    type: "session",
    generation: 1,
    session_id: "s-1",
    state: sessionState,
    records,
    has_older: false,
  });
  return state;
}

function user(seq: number, text: string, source: "user" | "interjection" | "answer" | "continuation" = "user", answers_call?: string): TranscriptRecord {
  return {
    seq,
    at_ms: 0,
    model: null,
    body: {
      kind: "user",
      text,
      source,
      ...(answers_call ? { answers_call } : {}),
    },
  };
}

function assistant(seq: number, text: string, options?: { thinking?: string; complete?: boolean; thinking_ms?: number }): TranscriptRecord {
  return {
    seq,
    at_ms: 0,
    model: "p/m",
    body: {
      kind: "assistant",
      text,
      complete: options?.complete ?? true,
      ...(options?.thinking ? { thinking: [{ type: "thinking", text: options.thinking }] } : {}),
      ...(options?.thinking_ms !== undefined ? { thinking_ms: options.thinking_ms } : {}),
    },
  };
}

function toolCall(seq: number, call_id: string, tool = "command", args: Record<string, unknown> = { action: "run", input: { command: "ls" } }): TranscriptRecord {
  return {
    seq,
    at_ms: 0,
    model: null,
    body: {
      kind: "tool_call",
      call_id,
      tool,
      arguments: args as never,
    },
  };
}

function toolResult(seq: number, call_id: string, outcome: "ok" | "error" | "cancelled" = "ok", output = "x"): TranscriptRecord {
  return {
    seq,
    at_ms: 0,
    model: null,
    body: {
      kind: "tool_result",
      call_id,
      outcome,
      output,
    },
  };
}

function turnEnd(seq: number, status: "completed" | "stopped" | "failed" | "interrupted", error?: string, cause?: string): TranscriptRecord {
  return {
    seq,
    at_ms: 0,
    model: null,
    body: {
      kind: "turn_end",
      status,
      ...(error !== undefined ? { error } : {}),
      ...(cause !== undefined ? { cause } : {}),
    },
  };
}

describe("chat view derivation", () => {
  it("keeps the recorded projection intact across text-only stream updates", () => {
    let state = buildSessionState([user(1, "hi"), assistant(2, "first reply")], "running");
    const recorded = deriveRecordedView(state.records, state.toolResults);
    for (const text of ["next", " reply"]) {
      state = applyAppMessage(state, {
        type: "stream",
        generation: 1,
        event: { kind: "text", seq: 3, text },
      });
      assert.strictEqual(recordedItems(recorded, state.streaming?.seq), recorded.items);
    }
    const [live] = deriveTransientItems(state);
    assert.equal(live.type, "reply");
    assert.equal(live.text, "next reply");
  });

  it("turns a stopped turn into bubble, folded completed step, and reply, and formats tool summaries", () => {
    const state = buildSessionState([
      user(1, "hi"),
      assistant(2, "", { thinking: "hmm", thinking_ms: 1200 }),
      toolCall(3, "c1", "filesystem", { action: "write", input: { path: "/a.sh", content: "x" } }),
      { seq: 4, at_ms: 0, model: null, body: { kind: "diff", call_id: "c1", path: "/a.sh", change: { type: "text", added: 6, removed: 2 } } },
      toolResult(5, "c1", "ok", "done"),
      assistant(6, "ok"),
      turnEnd(7, "stopped"),
    ]);
    const view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "ft2", "r6"],
    );
    const group = view.items[1] as FoldedItem;
    const tool = group.items[1] as ToolItem;
    assert.equal(tool.result?.outcome, "ok");
    assert.equal(tool.diffs[0].change.added, 6);
    assert.equal(toolSummary(tool.arguments), "write /a.sh");
    assert.equal(
      toolSummary({ action: "write", input: { content: "#!/bin/sh", mode: "create", target: { type: "path", value: "/b.sh" } } }),
      "write /b.sh",
    );
    assert.equal(
      toolSummary({ action: "interact", input: { observation_id: "7a3f-uuid", operation: "tap", node: 12 } }),
      "interact tap",
    );
    // A one-action tool's arguments are its input.
    assert.equal(toolSummary({ command: "uptime" }), "uptime");
  });

  it("shows output-limit completed turn error without retry", () => {
    const state = buildSessionState([
      user(1, "hi"),
      assistant(2, "long"),
      turnEnd(3, "completed", "the reply reached the maximum output length"),
    ]);
    const view = deriveChatView(state);
    const ended = view.items[view.items.length - 1] as EndedItem;
    assert.equal(ended.type, "ended");
    assert.equal(ended.status, "completed");
    assert.equal(ended.retry, false);
  });

  it("streams deltas until committed record arrives and drops repeats", () => {
    let state = buildSessionState([user(1, "hi")], "running");
    state = applyAppMessage(state, { type: "stream", generation: 1, event: { kind: "thinking", seq: 2, text: "a" } });
    state = applyAppMessage(state, { type: "stream", generation: 1, event: { kind: "text", seq: 2, text: "he" } });
    state = applyAppMessage(state, { type: "stream", generation: 1, event: { kind: "text", seq: 2, text: "llo" } });
    let view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "t2", "r2"],
    );
    assert.equal((view.items[2] as ReplyItem).text, "hello");

    state = applyAppMessage(state, { type: "records", generation: 1, records: [assistant(2, "hello")] });
    assert.equal(state.streaming, null);
    state = applyAppMessage(state, { type: "records", generation: 1, records: [assistant(2, "other")] });
    state = applyAppMessage(state, { type: "stream", generation: 1, event: { kind: "text", seq: 1, text: "late" } });
    view = deriveChatView(state);
    assert.equal((view.items[1] as ReplyItem).text, "hello");
  });

  it("shows ask answer and rewind voids later records", () => {
    let state = buildSessionState([
      user(1, "go"),
      toolCall(2, "q", "ask_user", { action: "ask", input: { question: "Clean?", options: ["Yes", "No"] } }),
    ]);
    let view = deriveChatView(state);
    const openAsk = view.items[view.items.length - 1] as AskItem;
    assert.deepEqual(openAsk.options, ["Yes", "No"]);
    assert.equal(openAsk.answer, null);
    assert.equal(deriveActiveTool(state), "ask_user");

    state = applyAppMessage(state, { type: "records", generation: 1, records: [user(3, "Yes", "answer", "q")] });
    view = deriveChatView(state);
    assert.equal((view.items[view.items.length - 1] as AskItem).answer, "Yes");
    assert.equal(deriveActiveTool(state), null);

    state = applyAppMessage(state, { type: "records", generation: 1, records: [{ seq: 4, at_ms: 0, model: null, body: { kind: "rewind", to_seq: 1 } }] });
    view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1"],
    );
    assert.equal(state.lastSeq, 4);
  });

  it("offers retry only on the last failed turn", () => {
    const state = buildSessionState([
      user(1, "a"),
      turnEnd(2, "failed", "401"),
      user(3, "b"),
      turnEnd(4, "interrupted"),
    ]);
    const view = deriveChatView(state);
    const ended = view.items.filter((i): i is EndedItem => i.type === "ended");
    assert.deepEqual(
      ended.map((e) => e.retry),
      [false, true],
    );
    assert.equal(ended[0].error, "401");
  });

  it("does not bring back voided records from older pages after rewind", () => {
    let state = buildSessionState([user(10, "ten"), assistant(11, "r11")]);
    state = applyAppMessage(state, { type: "records", generation: 1, records: [{ seq: 12, at_ms: 0, model: null, body: { kind: "rewind", to_seq: 7 } }] });
    state = applyAppMessage(state, { type: "records", generation: 1, records: [user(13, "edited")] });
    state = applyAppMessage(state, {
      type: "older",
      generation: 1,
      records: [user(5, "five"), assistant(6, "r6"), user(7, "seven"), assistant(8, "r8"), user(9, "nine")],
      has_older: false,
    });
    const view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u5", "r6", "u7", "u13"],
    );
  });

  it("drops streamed attempt on retry and preserves error cause", () => {
    let state = buildSessionState([user(1, "hi")], "running");
    state = applyAppMessage(state, { type: "stream", generation: 1, event: { kind: "text", seq: 2, text: "par" } });
    state = applyAppMessage(state, { type: "stream", generation: 1, event: { kind: "retry", attempt: 1, delay_ms: 5000, cause: "overloaded" } });
    assert.equal(state.streaming, null);
    assert.equal(state.retry?.cause, "overloaded");

    state = applyAppMessage(state, { type: "stream", generation: 1, event: { kind: "text", seq: 2, text: "whole" } });
    assert.equal(state.retry, null);

    state = applyAppMessage(state, {
      type: "records",
      generation: 1,
      records: [
        assistant(2, "cut"),
        user(3, "go on", "continuation"),
        turnEnd(4, "failed", "model API returned 401: no", "auth"),
      ],
    });
    const view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "r2", "e4"],
    );
    const ended = view.items[view.items.length - 1] as EndedItem;
    assert.equal(ended.cause, "auth");
    assert.equal(ended.retry, true);
  });

  it("folds completed and running finished tools, but leaves stopped turns open", () => {
    let state = buildSessionState([
      user(1, "go"),
      assistant(2, "", { thinking: "hm" }),
      toolCall(3, "a"),
      toolResult(4, "a"),
      toolCall(5, "b"),
      toolResult(6, "b"),
      assistant(7, "done"),
      turnEnd(8, "completed"),
    ]);
    let view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "ft2", "r7"],
    );
    assert.equal((view.items[1] as FoldedItem).tools, 2);

    state = applyAppMessage(state, {
      type: "records",
      generation: 1,
      records: [user(9, "again"), toolCall(10, "c"), toolResult(11, "c"), toolCall(12, "d")],
    });
    view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "ft2", "r7", "u9", "fc10", "c12"],
    );

    state = applyAppMessage(state, {
      type: "records",
      generation: 1,
      records: [toolResult(13, "d"), turnEnd(14, "interrupted")],
    });
    view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "ft2", "r7", "u9", "fc10", "c12", "e14"],
    );
  });

  it("keeps earlier completed segments folded and skips whitespace-only replies in stopped turns", () => {
    const state = buildSessionState([
      user(1, "auto"),
      assistant(2, "", { thinking: "step1" }),
      toolCall(3, "a", "visual", { action: "observe", input: {} }),
      toolResult(4, "a", "ok", "obs1"),
      assistant(5, " \n ", { thinking: "step2" }),
      toolCall(6, "b", "visual", { action: "interact", input: { observation_id: "id-1", operation: "tap" } }),
      toolResult(7, "b", "ok", "ok"),
      assistant(8, "检测到登录页", { thinking: "step3" }),
      toolCall(9, "c", "visual", { action: "observe", input: {} }),
      toolResult(10, "c", "ok", "obs2"),
      assistant(11, "", { thinking: "step4" }),
      toolCall(12, "d", "command", { action: "run", input: { command: "sleep 10" } }),
      toolResult(13, "d", "cancelled", "cancelled"),
      turnEnd(14, "stopped"),
    ]);
    const view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "ft2", "r8", "fc9", "t11", "c12"],
    );
    // Whitespace-only reply at seq 5 is omitted so t2..c3..t5..c6..t8 fold into one group before r8.
    assert.deepEqual(
      (view.items[1] as FoldedItem).items.map((i) => i.key),
      ["t2", "c3", "t5", "c6", "t8"],
    );
  });

  it("folds finished thinking with finished tools while running, never the streaming parts", () => {
    let state = buildSessionState(
      [
        user(1, "go"),
        assistant(2, "", { thinking: "planning" }),
        toolCall(3, "a"),
        toolResult(4, "a"),
        toolCall(5, "b"),
        toolResult(6, "b"),
      ],
      "running",
    );
    state = applyAppMessage(state, {
      type: "stream",
      generation: 1,
      event: { kind: "thinking", seq: 7, text: "live thinking" },
    });
    state = applyAppMessage(state, {
      type: "stream",
      generation: 1,
      event: { kind: "text", seq: 7, text: "streaming answer" },
    });
    const view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "ft2", "t7", "r7"],
    );
    assert.deepEqual((view.items[1] as FoldedItem).items.map((i) => i.key), ["t2", "c3", "c5"]);
  });

  it("while running, reply text and a running tool end a group, and thinking alone stays open", () => {
    const state = buildSessionState(
      [
        user(1, "go"),
        assistant(2, "", { thinking: "first" }),
        toolCall(3, "a"),
        toolResult(4, "a"),
        assistant(5, "found it", { thinking: "second" }),
        toolCall(6, "b"),
        toolResult(7, "b"),
        assistant(8, "", { thinking: "third" }),
        toolCall(9, "c"),
      ],
      "running",
    );
    const items = deriveChatView(state).items;
    assert.deepEqual(items.map((i) => i.key), ["u1", "ft2", "r5", "fc6", "c9"]);
    assert.deepEqual((items[1] as FoldedItem).items.map((i) => i.key), ["t2", "c3", "t5"]);
    assert.deepEqual((items[3] as FoldedItem).items.map((i) => i.key), ["c6", "t8"]);

    const thinkingOnly = buildSessionState([user(1, "go"), assistant(2, "hello", { thinking: "x" })], "running");
    assert.deepEqual(deriveChatView(thinkingOnly).items.map((i) => i.key), ["u1", "t2", "r2"]);
  });

  it("folds active finished tools, splits completed turns by interjections, and displays pending list", () => {
    let state = buildSessionState(
      [
        user(1, "go"),
        assistant(2, "looking"),
        toolCall(3, "a"),
        toolResult(4, "a"),
        toolCall(5, "q", "ask_user", { action: "ask", input: { question: "Which?" } }),
        user(6, "A", "answer", "q"),
        assistant(7, "half"),
        user(8, "also B", "interjection"),
        toolCall(9, "b"),
        toolResult(10, "b"),
        assistant(11, "done"),
        turnEnd(12, "completed"),
      ],
    );
    const view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "fr2", "a5", "r7", "u8", "fc9", "r11"],
    );
    assert.deepEqual(
      (view.items[1] as FoldedItem).items.map((i) => i.key),
      ["r2", "c3"],
    );
    assert.equal((view.items[4] as UserItem).awaiting, false);
    // Only what the user sent opens a turn they can edit; an interjection does not.
    assert.equal((view.items[0] as UserItem).editable, true);
    assert.equal((view.items[4] as UserItem).editable, false);

    // Page displays the pending list provided by App and clears it when App updates pending
    let pendingState = buildSessionState([user(1, "go")], "running");
    pendingState = applyAppMessage(pendingState, {
      type: "stream",
      generation: 1,
      event: {
        kind: "pending",
        sending: false,
        items: [{ id: 1, text: "first", attachments: [], after_seq: 1, interjection: true }],
      },
    });
    assert.equal(deriveChatView(pendingState).items.filter((i) => i.type === "user" && i.pending).length, 1);
    pendingState = applyAppMessage(pendingState, {
      type: "stream",
      generation: 1,
      event: { kind: "pending", sending: false, items: [] },
    });
    assert.equal(deriveChatView(pendingState).items.filter((i) => i.type === "user" && i.pending).length, 0);
  });

  it("handles pending interjections awaiting reply until model delta arrives", () => {
    let state = buildSessionState([user(1, "go")], "running");
    state = applyAppMessage(state, {
      type: "stream",
      generation: 1,
      event: {
        kind: "pending",
        sending: false,
        items: [{ id: 1, text: "also B", attachments: [], after_seq: 1, interjection: true }],
      },
    });
    let view = deriveChatView(state);
    const sent = view.items[view.items.length - 1] as UserItem;
    assert.equal(sent.pending, true);
    assert.equal(sent.awaiting, true);

    state = applyAppMessage(state, {
      type: "records",
      generation: 1,
      records: [user(2, "also B", "interjection")],
    });
    state = applyAppMessage(state, {
      type: "stream",
      generation: 1,
      event: { kind: "pending", sending: false, items: [] },
    });
    view = deriveChatView(state);
    assert.deepEqual(
      view.items.map((i) => i.key),
      ["u1", "u2"],
    );
    assert.equal((view.items[view.items.length - 1] as UserItem).awaiting, true);

    state = applyAppMessage(state, { type: "stream", generation: 1, event: { kind: "text", seq: 3, text: "ok" } });
    view = deriveChatView(state);
    assert.equal((view.items[1] as UserItem).awaiting, false);
  });

  it("formats attachment labels, image prefixes, and activity status", () => {
    assert.equal(isImageAttachment("img-1234abcd-photo.png"), true);
    assert.equal(isImageAttachment("att-1234abcd-doc.txt"), false);
    assert.equal(attachmentLabel("img-1234abcd-photo.png"), "photo.png");
    assert.equal(attachmentLabel("/sdcard/test.txt"), "/sdcard/test.txt");

    const strings = chatStrings({ text: { waitingModel: "等待模型回复…" }, plurals: {}, causes: {} }, "zh-CN");
    const running = buildSessionState([user(1, "hi")], "running");
    const act = deriveActivity(running, null, strings);
    assert.equal(act?.label, "等待模型回复…");
    assert.equal(act?.waitingDots, true);
  });
});

describe("page strings from the App", () => {
  it("fills Android templates and picks plural forms by the language's rules", () => {
    assert.equal(formatTemplate("%1$s，%2$d 秒后重试（第 %3$d 次）", "限流", 5, 2), "限流，5 秒后重试（第 2 次）");
    assert.equal(formatTemplate("已完成 %d 项", 3), "已完成 3 项");
    const en = chatStrings(
      {
        text: { failed: "Failed: %1$s" },
        plurals: { foldedSteps: { one: "%d step done", other: "%d steps done" } },
        causes: { quota: "Out of quota", unknown: "The model request failed" },
      },
      "en-US",
    );
    assert.equal(en.failed("boom"), "Failed: boom");
    assert.equal(en.foldedSteps(1), "1 step done");
    assert.equal(en.foldedSteps(4), "4 steps done");
    assert.equal(en.causeText("quota"), "Out of quota");
    assert.equal(en.causeText("other"), "The model request failed");
    assert.equal(en.causeText(null), "The model request failed");
  });
});

describe("row entrance", () => {
  it("animates only rows added after the last row already seen", () => {
    const seen = new Set(["u1", "r2"]);
    assert.deepEqual(enteringKeys(["u1", "r2", "u3", "t4"], seen), ["u3", "t4"]);
    // An older page loads above: nothing enters.
    assert.deepEqual(enteringKeys(["u0", "r0", "u1", "r2"], seen), []);
    // A fold that replaces seen rows before the newest seen row does not enter either.
    assert.deepEqual(enteringKeys(["u1", "ft5", "r2"], seen), []);
    // A running-turn fold wrapping an already-seen first row at the tail must not flash back in.
    assert.deepEqual(enteringKeys(["u1", "ft2"], new Set(["u1", "t2", "c3"])), []);
    assert.deepEqual(enteringKeys(["u1", "r2"], new Set()), ["u1", "r2"]);
  });

  it("renders failed or malformed ask_user calls as failed tool rows instead of cancelled ask cards", () => {
    const state = buildSessionState(
      [
        user(1, "run"),
        toolCall(2, "q-err", "ask_user", { action: "ask", input: { question: "Pick?" } }),
        toolResult(3, "q-err", "error", "ask_user is disabled in automation"),
        turnEnd(4, "completed"),
      ],
      "idle",
    );
    const items = deriveChatView(state).items;
    assert.equal(items.some((i) => i.type === "ask"), false);
    assert.equal(items.some((i) => i.type === "folded"), true);
  });
});
