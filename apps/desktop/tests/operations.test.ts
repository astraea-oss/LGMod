import test from "node:test";
import assert from "node:assert/strict";
import {
  assertOperationNotFailed,
  assertOperationSucceeded,
  cancelOperation,
  defaultPollIntervalMs,
  hasPendingOperation,
  isOperationActive,
  pendingOperationKey,
  resumePendingOperation,
  runOperation,
} from "../src/operations.ts";
import type { OperationSummary } from "../src/transport.ts";
import { createFakeTransport } from "./fake-transport.ts";

const op = (overrides: Partial<OperationSummary> = {}): OperationSummary => ({
  id: "op-1",
  kind: "prepare",
  state: "queued",
  completedUnits: 0,
  totalUnits: 100,
  message: "Working",
  error: "",
  resultId: "",
  cancelRequested: false,
  ...overrides,
});

test("runOperation persists pending ID, polls until terminal, and clears storage", async () => {
  const states: OperationSummary[] = [
    op({ id: "op-42", state: "running", completedUnits: 50 }),
    op({ id: "op-42", state: "succeeded", completedUnits: 100, message: "Prepared" }),
  ];
  const { transport, calls, sleeps, store } = createFakeTransport({
    handlers: {
      prepare_mods: () => op({ id: "op-42", state: "queued" }),
      operation_status: ({ operationId }) => {
        assert.equal(operationId, "op-42");
        assert.equal(store.get(pendingOperationKey), "op-42");
        return states.shift()!;
      },
    },
  });

  const updates: string[] = [];
  const final = await runOperation(
    transport,
    "prepare_mods",
    { gameId: "steam:1091500" },
    { onUpdate: (current) => updates.push(current.state) },
  );

  assert.equal(final.state, "succeeded");
  assert.deepEqual(updates, ["queued", "running", "succeeded"]);
  assert.deepEqual(sleeps, [defaultPollIntervalMs, defaultPollIntervalMs]);
  assert.equal(hasPendingOperation(transport.storage), false);
  assert.equal(calls[0].command, "prepare_mods");
  assert.deepEqual(calls[0].args, { gameId: "steam:1091500" });
});

test("resumePendingOperation reconnects to a stored operation and clears storage on completion", async () => {
  const { transport, calls, store } = createFakeTransport({
    storage: { [pendingOperationKey]: "op-resume" },
    handlers: {
      operation_status: ({ operationId }) =>
        op({ id: operationId, kind: "import", state: calls.length === 1 ? "running" : "succeeded" }),
    },
  });

  assert.equal(hasPendingOperation(transport.storage), true);
  const seen: string[] = [];
  const final = await resumePendingOperation(transport, { onUpdate: (current) => seen.push(current.state) });
  assert.equal(final?.state, "succeeded");
  assert.deepEqual(seen, ["running", "succeeded"]);
  assert.equal(store.has(pendingOperationKey), false);
});

test("resumePendingOperation returns null when no operation is pending", async () => {
  const { transport, calls } = createFakeTransport();
  assert.equal(await resumePendingOperation(transport), null);
  assert.equal(calls.length, 0);
});

test("stopping mid-poll suppresses stale onUpdate callbacks and keeps pendingOperationKey intact", async () => {
  let stopped = false;
  const updates: string[] = [];
  const { transport, store } = createFakeTransport({
    storage: { [pendingOperationKey]: "op-live" },
    handlers: {
      operation_status: () => {
        stopped = true;
        return op({ id: "op-live", state: "running" });
      },
    },
  });

  const result = await resumePendingOperation(transport, {
    isStopped: () => stopped,
    onUpdate: (current) => updates.push(current.state),
  });
  assert.equal(result, null);
  assert.deepEqual(updates, []);
  assert.equal(store.get(pendingOperationKey), "op-live");

  let secondPollStopped = false;
  let pollCount = 0;
  const secondUpdates: string[] = [];
  const second = createFakeTransport({
    storage: { [pendingOperationKey]: "op-live-2" },
    handlers: {
      operation_status: () => {
        pollCount++;
        if (pollCount === 2) secondPollStopped = true;
        return op({ id: "op-live-2", state: "running" });
      },
    },
  });
  const secondResult = await resumePendingOperation(second.transport, {
    isStopped: () => secondPollStopped,
    onUpdate: (current) => secondUpdates.push(current.state),
  });
  assert.equal(secondResult, null);
  assert.deepEqual(secondUpdates, ["running"]);
  assert.equal(second.store.get(pendingOperationKey), "op-live-2");
});

test("cancelOperation forwards cancel_operation and assertions enforce terminal state", async () => {
  const { transport, calls } = createFakeTransport({
    handlers: {
      cancel_operation: ({ operationId }) => op({ id: operationId, state: "running", cancelRequested: true }),
    },
  });

  const updated = await cancelOperation(transport, "op-9");
  assert.equal(updated.cancelRequested, true);
  assert.equal(isOperationActive(updated), true);
  assert.deepEqual(calls, [{ command: "cancel_operation", args: { operationId: "op-9" } }]);

  assert.doesNotThrow(() => assertOperationSucceeded(op({ state: "succeeded" })));
  assert.throws(() => assertOperationSucceeded(op({ state: "cancelled", message: "Cancelled" }), "Import"), /Cancelled/);
  assert.doesNotThrow(() => assertOperationNotFailed(op({ state: "cancelled" })));
  assert.throws(() => assertOperationNotFailed(op({ state: "failed", error: "Disk full" })), /Disk full/);
});
