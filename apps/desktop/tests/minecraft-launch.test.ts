import test from "node:test";
import assert from "node:assert/strict";
import { followMinecraftLog, launchMinecraft, minecraftLogLimit, sessionResult, type MinecraftLog } from "../src/minecraft-launch.ts";
import { pendingOperationKey } from "../src/operations.ts";
import type { MinecraftSession, OperationSummary } from "../src/transport.ts";
import { createFakeTransport } from "./fake-transport.ts";

const operation = (state: string, overrides: Partial<OperationSummary> = {}): OperationSummary => ({
  id: "launch-op", kind: "minecraft_launch", state, completedUnits: 0, totalUnits: 0,
  message: "", error: "", resultId: "", cancelRequested: false, ...overrides,
});
const session = (overrides: Partial<MinecraftSession> = {}): MinecraftSession => ({
  id: "s1", state: "finished", detail: "", visibilityConfirmed: true, worker: null, game: null,
  exitCode: null, exitSignal: null, crashReports: [], ...overrides,
});
const target = { gameId: "minecraft:abc", instancesDirectory: "" } as const;

test("a launch reports its download and ends with the session", async () => {
  const states = [operation("running", { completedUnits: 1, totalUnits: 2 }), operation("succeeded", { resultId: "s1" })];
  const { transport, calls, store } = createFakeTransport({
    storage: { [pendingOperationKey]: "an-import" },
    handlers: {
      start_minecraft_launch: () => ({ operation: operation("queued"), offlineReason: "" }),
      operation_status: () => states.shift()!,
    },
  });
  const seen: string[] = [];
  const final = await launchMinecraft(transport, target, { onUpdate: (current) => seen.push(current.state) });
  assert.equal(final?.resultId, "s1");
  assert.deepEqual(seen, ["queued", "running", "succeeded"]);
  assert.deepEqual(calls[0].args, { ...target, offline: false });
  assert.equal(store.get(pendingOperationKey), "an-import");
});

test("only the user chooses to play offline", async () => {
  const run = async (agree: boolean) => {
    const questions: string[] = [];
    const { transport, calls } = createFakeTransport({
      dialogs: { confirm: async (message) => { questions.push(message); return agree; } },
      handlers: {
        start_minecraft_launch: ({ offline }) =>
          offline ? { operation: operation("succeeded"), offlineReason: "" } : { operation: null, offlineReason: "Microsoft cannot be reached" },
      },
    });
    const final = await launchMinecraft(transport, target);
    return { final, questions, offline: calls.map((call) => (call.args as { offline: boolean }).offline) };
  };
  const accepted = await run(true);
  assert.equal(accepted.final?.state, "succeeded");
  assert.deepEqual(accepted.offline, [false, true]);
  assert.match(accepted.questions[0], /Microsoft cannot be reached/);
  const declined = await run(false);
  assert.equal(declined.final, null);
  assert.deepEqual(declined.offline, [false]);
});

test("the game log continues where it stopped and starts again for another session", async () => {
  const replies = [
    { start: 100, end: 110, text: "first\n" },
    { start: 110, end: 120, text: "second\n" },
    { start: 120, end: 120, text: "" },
    { start: 120, end: 120, text: "" },
    { start: 0, end: 4, text: "new\n" },
    { start: 4, end: 4, text: "" },
  ];
  const { transport, calls } = createFakeTransport({ handlers: { minecraft_log: () => replies.shift()! } });
  const log = await followMinecraftLog(transport, "minecraft:abc", "s1", null);
  assert.equal(log.text, "first\nsecond\n");
  assert.equal(log.earlier, true);
  assert.deepEqual(calls.map((call) => call.args), [
    { gameId: "minecraft:abc", sessionId: "s1", position: null },
    { gameId: "minecraft:abc", sessionId: "s1", position: 110 },
    { gameId: "minecraft:abc", sessionId: "s1", position: 120 },
  ]);
  // Nothing new: the same object, so that nothing is drawn again.
  assert.equal(await followMinecraftLog(transport, "minecraft:abc", "s1", log), log);
  const next = await followMinecraftLog(transport, "minecraft:abc", "s2", log);
  assert.deepEqual({ text: next.text, earlier: next.earlier }, { text: "new\n", earlier: false });
});

test("a long game log keeps its newest whole lines", async () => {
  const line = `${"x".repeat(99)}\n`;
  const current: MinecraftLog = { sessionId: "s1", text: line.repeat(minecraftLogLimit / 100), end: 5, earlier: false };
  const replies = [{ start: 5, end: 9, text: "end\n" }, { start: 9, end: 9, text: "" }];
  const { transport } = createFakeTransport({ handlers: { minecraft_log: () => replies.shift()! } });
  const log = await followMinecraftLog(transport, "minecraft:abc", "s1", current);
  assert.ok(log.text.length <= minecraftLogLimit && log.text.startsWith("x".repeat(99) + "\n") && log.text.endsWith("\nend\n"));
  assert.equal(log.earlier, true);
});

test("how a game ended is told apart", () => {
  assert.equal(sessionResult(session({ exitCode: 0 })), "Exit code 0");
  assert.equal(sessionResult(session({ exitCode: 134 })), "Exit code 134");
  assert.equal(sessionResult(session({ exitSignal: 9 })), "Ended by signal 9");
  assert.equal(sessionResult(session()), "Not known");
  assert.equal(sessionResult(session({ state: "running" })), "Still running");
});
