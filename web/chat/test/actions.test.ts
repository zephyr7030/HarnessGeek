import assert from "node:assert/strict";
import { describe, it } from "node:test";
import {
  applyAppMessage,
  createInitialBridgeState,
  postToApp,
  type PageMessage,
} from "../src/bridge.ts";
import { deriveChatView, type FoldedItem, type ToolItem } from "../src/view.ts";

describe("bridge tool expansion, task output, and page actions", () => {
  it("replaces truncated tool output when tool_result arrives and stores live task_output", () => {
    let state = createInitialBridgeState();
    state = applyAppMessage(state, {
      type: "session",
      generation: 4,
      session_id: "s-4",
      state: "idle",
      records: [
        {
          seq: 1,
          at_ms: 0,
          model: null,
          body: {
            kind: "tool_call",
            call_id: "c1",
            tool: "command",
            arguments: { action: "run", input: { command: "ls" } },
          },
        },
        {
          seq: 2,
          at_ms: 0,
          model: null,
          body: {
            kind: "tool_result",
            call_id: "c1",
            outcome: "ok",
            output: "short preview...",
            output_truncated: true,
          },
        },
      ],
      has_older: false,
    });

    let view = deriveChatView(state);
    let folded = view.items[0] as FoldedItem;
    let tool = folded.items[0] as ToolItem;
    assert.equal(tool.result?.output_truncated, true);
    assert.equal(tool.result?.output, "short preview...");

    state = applyAppMessage(state, {
      type: "tool_result",
      generation: 4,
      seq: 2,
      result: {
        seq: 2,
        at_ms: 0,
        model: null,
        body: {
          kind: "tool_result",
          call_id: "c1",
          outcome: "ok",
          output: "full unabridged output from session.record",
        },
      },
    });
    view = deriveChatView(state);
    folded = view.items[0] as FoldedItem;
    tool = folded.items[0] as ToolItem;
    assert.equal(tool.result?.output, "full unabridged output from session.record");
    assert.equal(tool.result?.output_truncated, undefined);

    state = applyAppMessage(state, {
      type: "task_output",
      generation: 4,
      task_id: "task-99",
      output: { state: "running", command_output: { stdout: "working..." } },
    });
    assert.deepEqual(state.taskOutputs["task-99"], {
      state: "running",
      command_output: { stdout: "working..." },
    });
  });

  it("serializes outgoing Page -> App messages cleanly", () => {
    const sent: PageMessage[] = [];
    const globalObj = globalThis as unknown as { window?: { harnessgeekBridge?: unknown } };
    const prevWindow = globalObj.window;
    globalObj.window = {
      harnessgeekBridge: {
        postMessage(raw: string) {
          sent.push(JSON.parse(raw) as PageMessage);
        },
      },
    };
    try {
      postToApp({ type: "edit", generation: 2, seq: 5, text: "hello" });
      postToApp({ type: "regenerate", generation: 2, seq: 6 });
      postToApp({ type: "export", generation: 2, seq: 6 });
      postToApp({ type: "answer", generation: 2, call_id: "c1", option: "Opt A" });
      postToApp({ type: "answer_other", generation: 2, call_id: "c1" });
      postToApp({ type: "task", generation: 2, task_id: "t1", op: "cancel" });
      postToApp({ type: "open_diff", generation: 2, seq: 7 });
      postToApp({ type: "open_summary", generation: 2, seq: 8 });
      postToApp({ type: "open_link", url: "https://example.com" });
      assert.equal(sent.length, 9);
      assert.deepEqual(sent[0], { type: "edit", generation: 2, seq: 5, text: "hello" });
      assert.deepEqual(sent[5], { type: "task", generation: 2, task_id: "t1", op: "cancel" });
    } finally {
      globalObj.window = prevWindow;
    }
  });
});
