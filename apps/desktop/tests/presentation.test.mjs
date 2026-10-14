import test from "node:test";
import assert from "node:assert/strict";
import { launchBlocker, sessionView, reportView } from "../src/presentation.mjs";
test("launch gating explains setup, cached preparation and incompatible state", () => {
  const ready = { healthy: true, busy: false, prepared: true, settingsBlocked: false, steamConfigured: true };
  assert.equal(launchBlocker(ready), "");
  for (const field of ["healthy", "prepared", "steamConfigured"]) assert.notEqual(launchBlocker({ ...ready, [field]: false }), "");
  assert.match(launchBlocker({ ...ready, prepared: false }), /cached baseline/);
  assert.match(launchBlocker({ ...ready, settingsBlocked: true }), /affected owner/);
});
test("build, cleanup and running game cannot offer deactivation", () => {
  for (const session of [{ state: "preparing", launchState: "" }, { state: "draining", launchState: "" }, { state: "mounted", launchState: "redmod-build" }, { state: "mounted", launchState: "running" }]) assert.equal(sessionView(session).canDeactivate, false);
  assert.equal(sessionView({ state: "recovery_required", launchState: "ambiguous" }).tone, "error");
  assert.equal(sessionView({ state: "mounted", launchState: "" }).canDeactivate, true);
});
test("missing evidence and empty logs cannot turn green", () => {
  const report = { summary: "unknown", game_started: false, projection_visible: false, cleanup: "unmounted", frameworks: [], failures: {failures: [], dropped: 0} };
  assert.equal(reportView(report).tone, "pending");
  assert.equal(reportView({ ...report, game_started: true, projection_visible: true, frameworks: [{name:"CET", state:"unknown", evidence:""}] }).tone, "pending");
  assert.equal(reportView({ ...report, failures: {failures:[{path:"red4ext/config.ini",operation:"create",errno:30}],dropped:0} }).tone, "error");
  assert.equal(reportView({ ...report, failures: {failures:[],dropped:1} }).tone, "error");
  const deployed = reportView({ ...report, redmod:{phase:"gameplay",deployment_only:true} });
  assert.equal(deployed.tone, "ready");
  assert.match(deployed.detail, /not launched/);
});
