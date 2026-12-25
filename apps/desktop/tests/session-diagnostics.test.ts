import test from "node:test";
import assert from "node:assert/strict";
import {
  exportSessionReport,
  laterSeenTime,
  markReportSeen,
  parseSessionReport,
  readReportSeen,
  sessionReportPresentation,
  type SessionReport,
} from "../src/session-diagnostics.ts";
import { createFakeTransport } from "./fake-transport.ts";

const cleanReport: SessionReport = {
  session_id: "s1",
  summary: "Session completed",
  game_started: true,
  projection_visible: true,
  cleanup: "unmounted",
  exit_status: "clean",
  graceful_shutdown: true,
  frameworks: [{ name: "CET", owner: "cet", state: "initialized", evidence: "Initialized" }],
  failures: { failures: [], dropped: 0 },
  worker_attempts: [],
  logs: [],
};

const lastSession = { present: false, reportSavedAt: 1791976201, currentPolicyVersion: 5 };

const workerAttempt = (state: string, overrides: Record<string, unknown> = {}) => ({
  state,
  detail: `Worker ${state}`,
  record: {
    intent: { role: "gameplay", attempt_id: `a-${state}` },
    worker: { pid: 4242 },
    supervisor: { pid: 4241 },
    ready_ms: 10,
    ended_ms: 900,
    shutdown_reason: "session ended",
    progress: { phase: "mounted", path: "/tmp/m" },
    ...overrides,
  },
});

const erofs = {
  path: "bin/x64/plugins/cyber_engine_tweaks/mods/a/db.sqlite3",
  operation: "create",
  errno: 30,
  rule: "undeclared",
  owner: "a",
  count: 1,
};

const summaryOf = (report: Partial<SessionReport>) =>
  sessionReportPresentation({ ...cleanReport, ...report }, lastSession).summary;

test("completed tweak processing with mod errors is a warning, with crash and exit failures taking precedence", () => {
  const report: SessionReport = {
    ...cleanReport,
    summary: "Tweak processing completed with errors",
    frameworks: [{ name: "TweakXL", owner: "tweakxl", state: "loaded_with_errors", evidence: "Cannot modify item.statModifiers, it's not an array." }],
    graceful_shutdown: true,
    exit_status: "unknown",
  };
  const view = summaryOf(report);
  assert.equal(view.tone, "attention");
  assert.equal(view.title, "TweakXL loaded with errors");
  assert.equal(view.detail, report.frameworks[0].evidence);
  assert.match(view.next, /processing completed/i);
  assert.equal(summaryOf({ ...report, crash: { path: "c", reason: "Access violation", written_at: 1 } }).title, "Cyberpunk crashed");
  assert.equal(summaryOf({ ...report, exit_status: "abnormal" }).title, "Game exited abnormally");
  assert.equal(summaryOf({ ...report, graceful_shutdown: false }).title, "TweakXL loaded with errors");
  assert.equal(summaryOf({ ...report, frameworks: [{ name: "RedLogger", owner: "r", state: "failed", evidence: "incompatible" }] }).tone, "error");
});

test("a loaded framework cannot hide an abnormal or unconfirmed game exit", () => {
  const base = { frameworks: [], summary: "Settings retained without publication", graceful_shutdown: false };
  assert.equal(summaryOf({ ...base, exit_status: "abnormal" }).tone, "error");
  assert.equal(summaryOf({ ...base, exit_status: "unknown" }).tone, "pending");
  assert.equal(summaryOf({ ...base, exit_status: "clean" }).tone, "ready");
});

test("a matching crash overrides wrapper success and graceful shutdown does not invent an OS exit", () => {
  assert.equal(summaryOf({ crash: { path: "c", reason: "EXCEPTION_ACCESS_VIOLATION", written_at: 1 } }).title, "Cyberpunk crashed");
  assert.equal(summaryOf({ exit_status: "unknown", graceful_shutdown: true }).tone, "ready");
  assert.equal(summaryOf({ exit_status: "unknown", graceful_shutdown: false }).tone, "pending");
  assert.equal(summaryOf({ exit_status: "abnormal", graceful_shutdown: true }).tone, "error");
});

test("worker exit evidence takes precedence over healthy frameworks and never invents OOM", () => {
  const detail = "Gameplay worker terminated by SIGKILL (signal 9); no shutdown was requested";
  const failed = summaryOf({ worker_attempts: [{ ...workerAttempt("unexpected_exit"), detail }] });
  assert.equal(failed.tone, "error");
  assert.equal(failed.detail, detail);
  assert(!failed.detail.toLowerCase().includes("memory"));
  assert.equal(summaryOf({ worker_attempts: [workerAttempt("unknown_exit")] }).tone, "error");
  assert.equal(summaryOf({ worker_attempts: [workerAttempt("expected_exit")] }).tone, "ready");
});

test("missing evidence and empty logs cannot turn green", () => {
  const pendingBase = { summary: "unknown", game_started: false, projection_visible: false, frameworks: [], failures: { failures: [], dropped: 0 } };
  assert.equal(summaryOf(pendingBase).tone, "pending");
  assert.equal(
    summaryOf({ ...pendingBase, game_started: true, projection_visible: true, frameworks: [{ name: "CET", owner: "cet", state: "unknown", evidence: "" }] }).tone,
    "pending",
  );
  assert.equal(summaryOf({ ...pendingBase, failures: { failures: [erofs], dropped: 0 } }).tone, "error");
  assert.equal(summaryOf({ ...pendingBase, failures: { failures: [], dropped: 1 } }).tone, "error");
  const deployed = summaryOf({ ...pendingBase, redmod: { phase: "gameplay", cache_reused: false, deployment_only: true } });
  assert.equal(deployed.tone, "ready");
  assert.match(deployed.detail, /without launching/);
});

test("the diagnostics alert appears only for error and attention reports, matching summary tone and headline", () => {
  const tweak = { name: "TweakXL", owner: "t", state: "loaded_with_errors", evidence: "bad" };
  const unconfirmed = { exit_status: "unknown" as const, graceful_shutdown: false };
  const deployment = { redmod: { phase: "gameplay", cache_reused: false, deployment_only: true } };
  const variants: Partial<SessionReport>[] = [
    {},
    { game_started: false },
    { projection_visible: false },
    { frameworks: [{ name: "CET", owner: "c", state: "unknown", evidence: "" }] },
    unconfirmed,
    { frameworks: [tweak] },
    { ...unconfirmed, frameworks: [tweak] },
    { exit_status: "abnormal" },
    { exit_status: "abnormal", frameworks: [tweak] },
    { crash: { path: "c", reason: "x", written_at: 1 }, frameworks: [tweak] },
    { cleanup: "recovery_required" },
    { failures: { failures: [erofs], dropped: 2 } },
    { worker_attempts: [workerAttempt("unknown_exit")], frameworks: [tweak] },
    { frameworks: [tweak, { name: "CET", owner: "c", state: "failed", evidence: "" }] },
    deployment,
    { ...deployment, ...unconfirmed },
    { ...deployment, exit_status: "abnormal" },
    { ...deployment, frameworks: [tweak] },
  ];
  for (const variant of variants) {
    const { summary, alert } = sessionReportPresentation({ ...cleanReport, ...variant }, lastSession, { seenSavedAt: null });
    const label = JSON.stringify(variant);
    if (["error", "attention"].includes(summary.tone)) {
      assert.deepEqual([alert?.tone, alert?.headline], [summary.tone, summary.title], label);
    } else {
      assert.equal(alert, null, label);
    }
  }
});

test("seen-state persistence moves monotonically forward and falls back to session ID when unsaved", () => {
  const report = { ...cleanReport, failures: { failures: [erofs], dropped: 0 } };
  const { transport } = createFakeTransport();

  assert.equal(readReportSeen(transport.storage), null);
  const firstView = sessionReportPresentation(report, lastSession, { seenSavedAt: readReportSeen(transport.storage) });
  assert.equal(firstView.alert?.seen, false);
  assert.equal(firstView.seenSavedAtOnOpen, lastSession.reportSavedAt);

  const stored = markReportSeen(transport.storage, firstView.seenSavedAtOnOpen!);
  assert.equal(stored, lastSession.reportSavedAt);
  assert.equal(readReportSeen(transport.storage), lastSession.reportSavedAt);

  // Opening an older report never lowers the stored seen timestamp.
  assert.equal(markReportSeen(transport.storage, lastSession.reportSavedAt - 120), lastSession.reportSavedAt);
  assert.equal(laterSeenTime(lastSession.reportSavedAt, lastSession.reportSavedAt - 60), lastSession.reportSavedAt);

  const afterOpen = sessionReportPresentation(report, lastSession, { seenSavedAt: readReportSeen(transport.storage) });
  assert.equal(afterOpen.alert?.seen, true);

  // Save time of 0 counts as unsaved; seen state tracks session_id in memory only.
  const unsaved = sessionReportPresentation(report, { present: false, reportSavedAt: 0 }, { seenSavedAt: 0 });
  assert.equal(unsaved.seenSavedAtOnOpen, null);
  assert.equal(unsaved.alert?.seen, false);
  const unsavedSeen = sessionReportPresentation(report, { present: false, reportSavedAt: 0 }, { seenSavedAt: null, seenSessionId: report.session_id });
  assert.equal(unsavedSeen.alert?.seen, true);
});

test("alert counts distinct problems and accessibleLabel carries severity and count", () => {
  const mixed: SessionReport = {
    ...cleanReport,
    failures: { failures: [{ ...erofs, count: 7 }, { ...erofs, path: "archive/pc/mod/a.archive", operation: "write" }], dropped: 0 },
    frameworks: [
      { name: "CET", owner: "c", state: "initialized", evidence: "" },
      { name: "TweakXL", owner: "t", state: "loaded_with_errors", evidence: "bad" },
      { name: "AppearanceRuntimePlugin", owner: "a", state: "failed", evidence: "missing" },
      { name: "RED4ext", owner: "r", state: "unknown", evidence: "" },
    ],
    worker_attempts: [workerAttempt("expected_exit"), workerAttempt("unexpected_exit"), workerAttempt("running")],
  };
  const alert = sessionReportPresentation(mixed, lastSession, { seenSavedAt: null }).alert!;
  assert.equal(alert.count, 5);
  assert.match(alert.accessibleLabel, /error/i);
  assert.match(alert.accessibleLabel, /5 problems/);
  assert(alert.accessibleLabel.includes(alert.headline));
});

test("report header hides policy line only when both versions are known and equal", () => {
  const header = (report: Partial<SessionReport>, session: { present: boolean; reportSavedAt?: number; currentPolicyVersion?: number } = lastSession) =>
    sessionReportPresentation({ ...cleanReport, ...report }, session, { seenSavedAt: null }).header;

  assert.equal(header({ policy_version: 5 }).policyMismatch, null);
  assert.equal(header({ policy_version: 5 }).label, "Last session");
  assert.match(header({ policy_version: 5 }).savedAt, /2026/);
  assert.equal(header({ policy_version: 6 }).policyMismatch, "Report policy 6 · current build policy 5");
  assert.match(header({ policy_version: 4 }).note, /older version/);
  assert.equal(header({ policy_version: 5 }, { ...lastSession, present: true }).label, "Current session");
  assert.equal(header({}, { present: false, reportSavedAt: 0 }).savedAt, "Report date unavailable");
  assert.equal(header({ policy_version: 0 }, { present: false, currentPolicyVersion: 0 }).policyMismatch, "Report policy unknown · current build policy unknown");
});

test("status labels, REDmod line, workers, logs, frameworks, and failures format accurately", () => {
  const view = sessionReportPresentation(
    {
      ...cleanReport,
      projection_visible: false,
      cleanup: "recovery_required",
      redmod: { phase: "gameplay", cache_reused: true, identity: { order: ["a", "b"] } },
      worker_attempts: [workerAttempt("expected_exit"), workerAttempt("unexpected_exit")],
      logs: [
        { path: "red4ext/logs/red4ext.log", text: "loaded\nready\n" },
        { path: "bin/x64/plugins/cyber_engine_tweaks/scripting.log", text: "   \n" },
        { path: "r6/logs/tweakxl.log", text: "[ERROR] Cannot modify item.statModifiers" },
      ],
      frameworks: [
        { name: "CET", owner: "c", state: "initialized", evidence: "Initialized" },
        { name: "Codeware", owner: "cw", state: "constructor", evidence: "" },
      ],
      failures: { failures: [erofs, { ...erofs, path: "db.sqlite3", errno: 9999, rule: "cet-mod-data", count: 3 }], dropped: 2 },
    },
    lastSession,
    { seenSavedAt: null },
  );

  assert.deepEqual(
    view.status.map((item) => [item.id, item.state]),
    [["game", "confirmed"], ["projection", "unconfirmed"], ["cleanup", "failed"]],
  );
  assert.match(view.redmod!, /cached.*a → b/);
  assert.deepEqual(view.workers.map((w) => w.regular), [true, false]);
  assert.deepEqual(view.logs.items.map((l) => l.name), ["tweakxl.log", "red4ext.log", "scripting.log"]);
  assert.equal(view.logs.emptyCount, 1);
  assert.deepEqual(view.frameworks.healthy.map((f) => f.name), ["CET"]);
  assert.deepEqual(view.frameworks.problems.map((f) => [f.name, f.tone]), [["Codeware", "pending"]]);
  assert.equal(view.failures.items[0].errnoLabel, "read-only (EROFS)");
  assert.equal(view.failures.items[0].ruleLabel, "no write rule for this path");
  assert.equal(view.failures.items[1].errnoLabel, "errno 9999");
  assert.equal(view.failures.items[1].count, 3);
  assert.equal(view.failures.dropped, 2);
});

test("parseSessionReport tolerates empty or corrupt JSON and exportSessionReport respects dialog cancellation", async () => {
  assert.equal(parseSessionReport(""), null);
  assert.equal(parseSessionReport("{bad json"), null);
  assert.equal(parseSessionReport(JSON.stringify(cleanReport))?.session_id, "s1");

  const cancelled = createFakeTransport({ dialogs: { save: async () => null } });
  assert.equal(await exportSessionReport(cancelled.transport, "steam:1091500", "s1"), false);
  assert.equal(cancelled.calls.length, 0);

  const saved = createFakeTransport({
    dialogs: { save: async () => "/tmp/report.json" },
    handlers: { export_session_report: () => undefined },
  });
  assert.equal(await exportSessionReport(saved.transport, "steam:1091500", "s1"), true);
  assert.deepEqual(saved.calls, [{ command: "export_session_report", args: { gameId: "steam:1091500", path: "/tmp/report.json" } }]);
});
