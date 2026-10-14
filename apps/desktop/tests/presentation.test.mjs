import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { launchBlocker, sessionView, reportView, gameStatus } from "../src/presentation.mjs";
test("secondary theme text has readable contrast on every base surface", () => {
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  const color = name => css.match(new RegExp(`--${name}: (#[a-f0-9]{6});`))[1];
  const luminance = hex => {
    const rgb = hex.slice(1).match(/../g).map(value => {
      const c = parseInt(value, 16) / 255;
      return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
    });
    return rgb[0] * 0.2126 + rgb[1] * 0.7152 + rgb[2] * 0.0722;
  };
  for (const text of ["muted", "dim"]) for (const surface of ["bg", "bg-raised", "panel", "panel-hover", "control"]) {
    const ratio = (luminance(color(text)) + 0.05) / (luminance(color(surface)) + 0.05);
    assert.ok(ratio >= 4.5, `${text} on ${surface}: ${ratio.toFixed(2)}:1`);
  }
});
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
test("game status never reports ready before the plan, settings and Steam setup are", () => {
  const idle = { present: false, state: "", launchState: "" };
  const ready = { integrated: true, healthy: true, session: idle, preparing: false, prepared: true, settingsBlocked: false, steamConfigured: true };
  assert.deepEqual(gameStatus(ready), { label: "Ready", tone: "ready" });
  assert.equal(gameStatus({ ...ready, integrated: false }).tone, "idle");
  for (const field of ["prepared", "steamConfigured"]) assert.equal(gameStatus({ ...ready, [field]: false }).tone, "attention");
  assert.equal(gameStatus({ ...ready, settingsBlocked: true }).tone, "attention");
  assert.equal(gameStatus({ ...ready, healthy: false }).tone, "error");
  assert.equal(gameStatus({ ...ready, session: { present: true, state: "recovery_required", launchState: "" } }).label, "Recovery needed");
  assert.equal(gameStatus({ ...ready, session: { present: true, state: "mounted", launchState: "running" } }).label, "Running");
});
test("diagnostic failures remain visible without blocking a corrective relaunch", () => {
  const report = { summary: "startup failed", game_started: true, projection_visible: true, cleanup: "unmounted", frameworks: [{name: "CET", state: "failed", evidence: "loader error 998"}], failures: {failures: [], dropped: 0} };
  assert.equal(reportView(report).tone, "error");
  assert.match(reportView(report).title, /CET/);
  const ready = { integrated: true, healthy: true, session: {present: false, state: "", launchState: ""}, preparing: false, prepared: true, settingsBlocked: false, steamConfigured: true, diagnosticsFailed: true };
  assert.deepEqual(gameStatus(ready), {label: "Last session needs review", tone: "error"});
  assert.equal(launchBlocker({...ready, busy: false}), "");
  assert.deepEqual(gameStatus({...ready, session: {present: true, state: "mounted", launchState: "running"}}), {label: "Running · diagnostics failed", tone: "error"});
  assert.equal(gameStatus({...ready, session: {present: true, state: "recovery_required", launchState: ""}}).label, "Recovery needed");
  assert.equal(gameStatus({...ready, integrated: false}).tone, "idle");
});
