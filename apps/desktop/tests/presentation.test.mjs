import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { sessionReportPresentation, launchBlocker, preparationIssue, preparationValidity, sessionView, reportView, reportContext, gameStatus, overviewVisibility, sourceCandidates, sourceNeedsChoice } from "../src/presentation.mjs";

test("Steam build and folder changes explain re-preparation before launch",()=>{
  const reason=preparationIssue({generationId:'old-plan',state:'build_changed',gameBuildId:'20383525'},'20494547');
  assert.equal(reason,'Steam build changed (20383525 → 20494547). Prepare again for the installed version.');
  assert.equal(launchBlocker({healthy:true,busy:false,prepared:false,settingsBlocked:false,steamConfigured:true,preparationReason:reason}),reason);
  assert.match(preparationIssue({generationId:'old-plan',state:'installation_changed',gameBuildId:'20383525'}),/installation folder changed/);
  assert.doesNotMatch(preparationIssue({generationId:'old-plan',state:'retired',gameBuildId:'20383525'}),/Steam build changed/);
  assert.match(preparationIssue({generationId:'',state:'',gameBuildId:''}),/hasn’t been prepared/);
  const state={integrated:true,healthy:true,session:{present:false,state:'',launchState:''},preparing:false,prepared:false,settingsBlocked:false,steamConfigured:true};
  assert.equal(gameStatus(state).label,'Needs prepare');
  assert.equal(gameStatus({...state,session:{present:true,state:'mounted',launchState:'running'}}).label,'Running');
  const legacy={prepared:true,generationId:'old-plan',state:'prepared',gameBuildId:'20383525'};
  assert.deepEqual(preparationValidity(legacy,'20494547'),{prepared:false,state:'build_changed'});
  assert.deepEqual(preparationValidity(legacy,'20383525'),{prepared:true,state:'prepared'});
  assert.deepEqual(legacy,{prepared:true,generationId:'old-plan',state:'prepared',gameBuildId:'20383525'});
});

test("completed tweak processing with mod errors is a warning, with crash and exit failures taking precedence", () => {
  const report = {game_started: true, projection_visible: true, cleanup: "unmounted", summary: "Tweak processing completed with errors", frameworks: [{name: "TweakXL", state: "loaded_with_errors", evidence: "Cannot modify item.statModifiers, it's not an array."}], failures: {failures: [], dropped: 0}, graceful_shutdown: true, exit_status: "unknown"};
  const view = reportView(report);
  assert.equal(view.tone, "attention");
  assert.equal(view.title, "TweakXL loaded with errors");
  assert.equal(view.detail, report.frameworks[0].evidence);
  assert.match(view.next, /processing completed/i);
  assert.equal(reportView({...report, crash: {reason: "Access violation"}}).title, "Cyberpunk crashed");
  assert.equal(reportView({...report, exit_status: "abnormal"}).title, "Game exited abnormally");
  assert.equal(reportView({...report, graceful_shutdown: false}).title, "TweakXL loaded with errors");
  assert.equal(reportView({...report, frameworks: [{name: "RedLogger", state: "failed", evidence: "incompatible"}]}).tone, "error");
});

test("a loaded framework cannot hide an abnormal or unconfirmed game exit", () => {
  const report = {game_started: true, projection_visible: true, frameworks: [], failures: {failures: [], dropped: 0}, cleanup: "unmounted", summary: "Settings retained without publication"};
  assert.equal(reportView({...report, exit_status: "abnormal"}).tone, "error");
  assert.equal(reportView({...report, exit_status: "unknown"}).tone, "pending");
  assert.equal(reportView({...report, exit_status: "clean"}).tone, "ready");
});

test("a matching crash overrides wrapper success and graceful shutdown does not invent an OS exit", () => {
  const report = {game_started:true, projection_visible:true, frameworks:[], failures:{failures:[],dropped:0}, cleanup:"unmounted", summary:"Retained evidence", exit_status:"clean"};
  assert.equal(reportView({...report, crash:{reason:"EXCEPTION_ACCESS_VIOLATION"}}).title,"Cyberpunk crashed");
  assert.equal(reportView({...report, exit_status:"unknown",graceful_shutdown:true}).tone,"ready");
  assert.equal(reportView({...report, exit_status:"unknown",graceful_shutdown:false}).tone,"pending");
  assert.equal(reportView({...report, exit_status:"abnormal",graceful_shutdown:true}).tone,"error");
});

test("worker exit evidence takes precedence over healthy frameworks and never invents OOM", () => {
  const report = {game_started:true,projection_visible:true,frameworks:[{name:"CET",state:"initialized"}],failures:{failures:[],dropped:0},cleanup:"unmounted",exit_status:"clean",summary:"startup passed"};
  const detail="Gameplay worker terminated by SIGKILL (signal 9); no shutdown was requested";
  const failed=reportView({...report,worker_attempts:[{state:"unexpected_exit",detail}]});
  assert.equal(failed.tone,"error");assert.equal(failed.detail,detail);assert(!failed.detail.toLowerCase().includes("memory"));
  assert.equal(reportView({...report,worker_attempts:[{state:"unknown_exit",detail:"Exit reason unavailable"}]}).tone,"error");
  assert.equal(reportView({...report,worker_attempts:[{state:"expected_exit",detail:"Regular shutdown"}]}).tone,"ready");
});

test("a selected Nexus source hides alternatives until its selection is revoked", () => {
  const candidates = [{fileId: 1}, {fileId: 2}];
  assert.deepEqual(sourceCandidates({selectedFileId: 2, candidates}), [{fileId: 2}]);
  assert.deepEqual(sourceCandidates({selectedFileId: 0, candidates}), candidates);
  assert.deepEqual(sourceCandidates({selectedFileId: 0, candidates: []}), []);
});

test("source review includes unselected matches and excludes unchecked, unmatched and chosen archives", () => {
  assert.equal(sourceNeedsChoice(null), false);
  assert.equal(sourceNeedsChoice({selectedFileId: 0, candidates: []}), false);
  assert.equal(sourceNeedsChoice({selectedFileId: 0, candidates: [{fileId: 1}]}), true);
  assert.equal(sourceNeedsChoice({selectedFileId: 0, candidates: [{fileId: 1}, {fileId: 2}]}), true);
  assert.equal(sourceNeedsChoice({selectedFileId: 2, candidates: [{fileId: 1}, {fileId: 2}]}), false);
});

test("shutdown diagnostics are opt-in per launch, named clearly, with a log-size warning", () => {
  const app = readFileSync(new URL("../src/App.tsx", import.meta.url), "utf8");
  const cli = readFileSync(new URL("../../../crates/lgm/src/main.rs", import.meta.url), "utf8");
  assert.match(app, /onClick=\{\(\) => void playModded\(false\)\}/);
  assert.match(app, /playModded\(true\).*Play with shutdown diagnostics/);
  assert(app.includes("Logs may be large"));
  assert(cli.includes('if !ticket.proton_log_dir.is_empty()'));
  assert(cli.includes("WINEDEBUG=-all,+timestamp,+pid,+tid,+loaddll,+seh,+process"));
});

test("native drag hover cannot cover the app or initiate an archive import", () => {
  const app = readFileSync(new URL("../src/App.tsx", import.meta.url), "utf8");
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  assert(!app.includes("dropActive"));
  assert(!app.includes("drop-overlay"));
  assert(!css.includes(".drop-overlay"));
  const listener = app.slice(app.indexOf("onDragDropEvent(event =>"), app.indexOf("}).then(dispose", app.indexOf("onDragDropEvent(event =>")));
  assert.match(listener, /if \(stopped \|\| event.payload.type !== "drop"\) return;/);
  assert(listener.indexOf('event.payload.type !== "drop"') < listener.indexOf("const allowed"));
  assert(listener.includes("void loadArchives(paths)"));
  assert(!listener.includes("paths.length !== 1"));
});

test("game toolbar is compact and has only one library service indicator", () => {
  const app = readFileSync(new URL("../src/App.tsx", import.meta.url), "utf8");
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  const toolbar = app.slice(app.indexOf('<nav className="tab-row"'), app.indexOf('</nav>}', app.indexOf('<nav className="tab-row"')));
  assert(toolbar.includes('"Output"'));
  assert(!toolbar.includes("Captured output"));
  assert(!toolbar.includes("<em"));
  assert(toolbar.includes('aria-label="Filter mods"'));
  assert.match(css, /\.tab-row\s*\{[^}]*flex-wrap:\s*nowrap/);
  assert.match(app, /section === "settings" && <span className=\{`service-light/);
});

test("configuration controls use atomic bulk IPC and a mixed master toggle outside the tab toolbar", () => {
  const app = readFileSync(new URL("../src/App.tsx", import.meta.url), "utf8");
  const table = readFileSync(new URL("../src/ModTable.tsx", import.meta.url), "utf8");
  const css = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
  assert(app.includes('invoke("set_all_mods_enabled", {gameId: actionGameId,enabled})'));
  assert(app.includes('const enabled = !mods.every(item => item.enabled)'));
  assert(table.includes('aria-checked={enabledCount === totalCount ? true : enabledCount === 0 ? false : "mixed"}'));
  assert(table.includes('role="columnheader" aria-label="Enable or disable all installed mods"'));
  assert(app.includes('invoke("apply_mod_configuration", {gameId: actionGameId,configurationId})'));
  assert(app.includes('onClick={() => setConfigurationConfirm("restore")}'));
  assert.match(css, /\.configuration-controls\s*\{[^}]*flex-wrap:\s*nowrap/);
  assert(!app.slice(app.indexOf('<nav className="tab-row"'), app.indexOf('</nav>}', app.indexOf('<nav className="tab-row"'))).includes("configuration"));
});

test("overview retains useful information without a miniature mod list", () => {
  const ready = {sessionPresent: false, importing: false, hasLaunchOptions: true, settingsCount: 4, hasReport: true};
  assert.deepEqual(overviewVisibility(ready), {session: false, import: false, plan: true, steam: true, settings: true, report: true});
  assert.equal("mods" in overviewVisibility(ready), false);
  const active = overviewVisibility({...ready, sessionPresent: true, importing: true});
  assert.equal(active.session, true);
  assert.equal(active.import, true);
  assert.equal(active.steam, false);
  assert.equal(active.plan, true);
  const fresh = overviewVisibility({...ready, hasLaunchOptions: false, settingsCount: 0, hasReport: false});
  assert.equal(fresh.plan, true);
  assert.equal(fresh.steam, false);
  assert.equal(fresh.settings, false);
  assert.equal(fresh.report, false);
});

test("historical reports show their date and policy without claiming a successful retest", () => {
  const session = {present: false, reportSavedAt: 1791976201, currentPolicyVersion: 5};
  const info = reportContext({policy_version: 4}, session);
  assert.equal(info.label, "Last session");
  assert.match(info.savedAt, /2026/);
  assert.equal(info.policyLabel, "Report policy 4 · current build policy 5");
  assert.match(info.note, /older version/);
  assert.doesNotMatch(reportContext({policy_version: 5}, session).note, /older version/);
  assert.doesNotMatch(reportContext({policy_version: 6}, session).note, /older version/);
  const live = reportContext({policy_version: 4}, {...session, present: true});
  assert.equal(live.label, "Current session");
  assert.match(live.note, /Live session/);
  const missing = reportContext({}, {present: false, reportSavedAt: 0});
  assert.equal(missing.savedAt, "Report date unavailable");
  assert.equal(missing.policyLabel, "Report policy unknown · current build policy unknown");
  assert.equal(reportContext({}, {present: false, reportSavedAt: Infinity}).savedAt, "Report date unavailable");
});
const themeCss = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");
const token = name => themeCss.match(new RegExp(`--${name}: #([a-f0-9]{6});`))[1].match(/../g).map(value => parseInt(value, 16));
const mix = (a, weight, b) => token(a).map((channel, index) => channel * weight + token(b)[index] * (1 - weight));
const luminance = channels => {
  const [r, g, b] = channels.map(value => { const c = value / 255; return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4; });
  return r * 0.2126 + g * 0.7152 + b * 0.0722;
};
const contrast = (a, b) => { const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x); return (hi + 0.05) / (lo + 0.05); };
const assertReadable = (label, text, surface) => { const ratio = contrast(text, surface); assert.ok(ratio >= 4.5, `${label}: ${ratio.toFixed(2)}:1`); };

test("secondary and tone text has readable contrast on every base surface", () => {
  for (const text of ["muted", "dim", "red", "amber"]) for (const surface of ["bg", "bg-raised", "panel", "panel-hover", "control"])
    assertReadable(`${text} on ${surface}`, token(text), token(surface));
});

test("background-coloured text stays readable on solid tone fills, at rest and mixed toward text on hover", () => {
  for (const tone of ["red", "amber"]) {
    assertReadable(`bg on ${tone}`, token("bg"), token(tone));
    assertReadable(`bg on ${tone} 80% text`, token("bg"), mix(tone, 0.8, "text"));
  }
});

test("launch gating explains setup, cached preparation and incompatible state", () => {
  const ready = { healthy: true, busy: false, prepared: true, settingsBlocked: false, steamConfigured: true };
  assert.equal(launchBlocker(ready), "");
  for (const field of ["healthy", "prepared", "steamConfigured"]) assert.notEqual(launchBlocker({ ...ready, [field]: false }), "");
  assert.match(launchBlocker({ ...ready, prepared: false }), /Prepare/);
  assert.match(launchBlocker({ ...ready, settingsBlocked: true }), /incompatible settings/);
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
  assert.match(deployed.detail, /without launching/);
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

const cleanReport = {session_id: "s1", summary: "Session completed", game_started: true, projection_visible: true, cleanup: "unmounted", exit_status: "clean", graceful_shutdown: true, frameworks: [{name: "CET", owner: "cet", state: "initialized", evidence: "Initialized"}], failures: {failures: [], dropped: 0}, worker_attempts: [], logs: []};
const lastSession = {present: false, reportSavedAt: 1791976201, currentPolicyVersion: 5};
const workerAttempt = (state, overrides = {}) => ({state, detail: `Worker ${state}`, record: {intent: {role: "gameplay", attempt_id: `a-${state}`}, worker: {pid: 4242}, supervisor: {pid: 4241}, ready_ms: 10, ended_ms: 900, shutdown_reason: "session ended", progress: {phase: "mounted", path: "/tmp/m"}, ...overrides}});
const erofs = {path: "bin/x64/plugins/cyber_engine_tweaks/mods/a/db.sqlite3", operation: "create", errno: 30, rule: "undeclared", owner: "a", count: 1};

test("the diagnostics alert appears only for error and attention reports", () => {
  const present = (report) => sessionReportPresentation(report, lastSession, {seenSavedAt: null}).alert;
  assert.equal(present(cleanReport), null);
  assert.equal(present({...cleanReport, game_started: false}), null);
  const attention = present({...cleanReport, frameworks: [{name: "TweakXL", state: "loaded_with_errors", evidence: "bad tweak"}]});
  assert.equal(attention.tone, "attention");
  assert.equal(attention.headline, "TweakXL loaded with errors");
  const error = present({...cleanReport, failures: {failures: [erofs], dropped: 0}});
  assert.equal(error.tone, "error");
  assert.equal(error.headline, "A filesystem operation failed");
});

test("an opened report stays quiet until a newer report is saved", () => {
  const report = {...cleanReport, failures: {failures: [erofs], dropped: 0}};
  const seen = (seenSavedAt) => sessionReportPresentation(report, lastSession, {seenSavedAt}).alert.seen;
  assert.equal(seen(null), false);
  assert.equal(seen(lastSession.reportSavedAt - 60), false);
  assert.equal(seen(lastSession.reportSavedAt), true);
  assert.equal(seen(lastSession.reportSavedAt + 60), true);
});

test("opening a report never lowers the stored seen time", () => {
  const report = {...cleanReport, failures: {failures: [erofs], dropped: 0}};
  const onOpen = (seenSavedAt, session = lastSession) => sessionReportPresentation(report, session, {seenSavedAt}).seenSavedAtOnOpen;
  assert.equal(onOpen(null), lastSession.reportSavedAt);
  assert.equal(onOpen(lastSession.reportSavedAt - 60), lastSession.reportSavedAt);
  assert.equal(onOpen(lastSession.reportSavedAt + 60), lastSession.reportSavedAt + 60);
  assert.equal(onOpen(lastSession.reportSavedAt + 60, {present: false}), null);
});

test("a report without a save time stays seen in memory once opened", () => {
  const report = {...cleanReport, failures: {failures: [erofs], dropped: 0}};
  const seen = (options) => sessionReportPresentation(report, {present: false}, options).alert.seen;
  assert.equal(seen({seenSavedAt: 1791976201}), false);
  assert.equal(seen({seenSavedAt: null, seenSessionId: "another"}), false);
  assert.equal(seen({seenSavedAt: null, seenSessionId: report.session_id}), true);
  assert.equal(sessionReportPresentation(report, lastSession, {seenSavedAt: null, seenSessionId: report.session_id}).alert.seen, false);
});

test("the alert counts distinct problems, not occurrences, and is never zero", () => {
  const count = (report) => sessionReportPresentation(report, lastSession, {seenSavedAt: null}).alert.count;
  const mixed = {...cleanReport,
    failures: {failures: [{...erofs, count: 7}, {...erofs, path: "archive/pc/mod/a.archive", operation: "write"}], dropped: 0},
    frameworks: [{name: "CET", state: "initialized", evidence: ""}, {name: "TweakXL", state: "loaded_with_errors", evidence: "bad"}, {name: "AppearanceRuntimePlugin", state: "failed", evidence: "missing"}, {name: "RED4ext", state: "unknown", evidence: ""}],
    worker_attempts: [workerAttempt("expected_exit"), workerAttempt("unexpected_exit"), workerAttempt("running")],
  };
  assert.equal(count(mixed), 5);
  assert.equal(count({...mixed, crash: {reason: "Access violation"}}), 6);
  assert.equal(count({...mixed, exit_status: "abnormal"}), 6);
  assert.equal(count({...cleanReport, frameworks: [{name: "TweakXL", state: "loaded_with_errors", evidence: "bad"}]}), 1);
  assert.equal(count({...cleanReport, failures: {failures: [], dropped: 3}}), 1);
  assert.equal(count({...cleanReport, cleanup: "recovery_required"}), 1);
  assert.equal(count({...cleanReport, failures: {failures: [erofs], dropped: 3}}), 2);
  assert.equal(count({...cleanReport, cleanup: "recovery_required", failures: {failures: [erofs], dropped: 0}}), 2);
  const tweak = (name) => ({name, state: "loaded_with_errors", evidence: "bad"});
  assert.equal(count({...cleanReport, frameworks: [tweak("TweakXL"), tweak("ArchiveXL")]}), 2);
  for (const report of [{...cleanReport, crash: {reason: "x"}}, {...cleanReport, exit_status: "abnormal"}, {...cleanReport, worker_attempts: [workerAttempt("unknown_exit")]}, {...cleanReport, frameworks: [{name: "CET", state: "failed", evidence: ""}]}])
    assert.equal(count(report), 1);
});

test("the alert's accessible name carries severity and problem count", () => {
  const error = sessionReportPresentation({...cleanReport, failures: {failures: [erofs, {...erofs, path: "b"}], dropped: 0}}, lastSession, {seenSavedAt: null}).alert;
  assert.match(error.accessibleLabel, /error/i);
  assert.match(error.accessibleLabel, /2 problems/);
  assert(error.accessibleLabel.includes(error.headline));
  const warning = sessionReportPresentation({...cleanReport, frameworks: [{name: "TweakXL", state: "loaded_with_errors", evidence: "bad"}]}, lastSession, {seenSavedAt: null}).alert;
  assert.match(warning.accessibleLabel, /warning/i);
  assert.match(warning.accessibleLabel, /1 problem\b/);
});

test("the report header names the session and shows the policy only when it differs", () => {
  const header = (report, session) => sessionReportPresentation(report, session, {seenSavedAt: null}).header;
  const matching = header({...cleanReport, policy_version: 5}, lastSession);
  assert.equal(matching.label, "Last session");
  assert.match(matching.savedAt, /2026/);
  assert.equal(matching.policyMismatch, null);
  const older = header({...cleanReport, policy_version: 4}, lastSession);
  assert.match(older.policyMismatch, /4/);
  assert.match(older.policyMismatch, /5/);
  assert.match(older.note, /older version/);
  assert.notEqual(header({...cleanReport}, lastSession).policyMismatch, null);
  assert.equal(header({...cleanReport, policy_version: 5}, {...lastSession, present: true}).label, "Current session");
});

test("the policy line hides only when both versions are known and equal", () => {
  const policy = (report, session = lastSession) => sessionReportPresentation({...cleanReport, ...report}, session, {seenSavedAt: null}).header.policyMismatch;
  assert.equal(policy({policy_version: 5}), null);
  assert.equal(policy({policy_version: 6}), "Report policy 6 · current build policy 5");
  assert.equal(policy({policy_version: 5}, {...lastSession, currentPolicyVersion: undefined}), "Report policy 5 · current build policy unknown");
  assert.equal(policy({}), "Report policy unknown · current build policy 5");
  assert.equal(policy({}, {...lastSession, currentPolicyVersion: null}), "Report policy unknown · current build policy unknown");
  assert.equal(policy({policy_version: 0}, {...lastSession, currentPolicyVersion: 0}), "Report policy unknown · current build policy unknown");
});

test("status labels tell confirmed evidence apart from failures and missing evidence", () => {
  const status = (report) => Object.fromEntries(sessionReportPresentation(report, lastSession, {seenSavedAt: null}).status.map(item => [item.id, item.state]));
  assert.deepEqual(sessionReportPresentation(cleanReport, lastSession, {seenSavedAt: null}).status.map(item => item.id), ["game", "projection", "cleanup"]);
  assert.deepEqual(status(cleanReport), {game: "confirmed", projection: "confirmed", cleanup: "confirmed"});
  assert.deepEqual(status({...cleanReport, game_started: false, projection_visible: false, cleanup: "mounted"}), {game: "unconfirmed", projection: "unconfirmed", cleanup: "unconfirmed"});
  assert.equal(status({...cleanReport, cleanup: "recovery_required"}).cleanup, "failed");
  const statusTones = Object.fromEntries(sessionReportPresentation({...cleanReport, projection_visible: false, cleanup: "recovery_required"}, lastSession, {seenSavedAt: null}).status.map(item => [item.id, [item.tone, item.stateLabel]]));
  assert.deepEqual(statusTones, {game: ["ready", "confirmed"], projection: ["idle", "not confirmed"], cleanup: ["error", "failed"]});
});

test("a crash or abnormal exit still means the game ran, and the summary carries the failure", () => {
  const view = (report) => sessionReportPresentation(report, lastSession, {seenSavedAt: null});
  const crashed = view({...cleanReport, crash: {reason: "Access violation"}});
  assert.equal(crashed.status[0].state, "confirmed");
  assert.deepEqual([crashed.summary.tone, crashed.summary.title, crashed.alert.tone], ["error", "Cyberpunk crashed", "error"]);
  const abnormal = view({...cleanReport, exit_status: "abnormal"});
  assert.equal(abnormal.status[0].state, "confirmed");
  assert.deepEqual([abnormal.summary.title, abnormal.alert.tone], ["Game exited abnormally", "error"]);
  assert.equal(view({...cleanReport, game_started: false, crash: {reason: "x"}}).status[0].state, "unconfirmed");
});

test("mods visible has no failure signal in the report, so it is only confirmed or unconfirmed", () => {
  const projection = (report) => sessionReportPresentation(report, lastSession, {seenSavedAt: null}).status.find(item => item.id === "projection").state;
  for (const report of [{...cleanReport, crash: {reason: "x"}}, {...cleanReport, exit_status: "abnormal"}, {...cleanReport, cleanup: "recovery_required"}, {...cleanReport, failures: {failures: [erofs], dropped: 2}}, {...cleanReport, game_started: false}])
    assert.equal(projection(report), "confirmed");
  assert.equal(projection({...cleanReport, projection_visible: false, crash: {reason: "x"}, cleanup: "recovery_required"}), "unconfirmed");
});

test("REDmod deployment details appear only when the session used REDmod", () => {
  const redmod = (report) => sessionReportPresentation(report, lastSession, {seenSavedAt: null}).redmod;
  assert.equal(redmod(cleanReport), null);
  const cached = redmod({...cleanReport, redmod: {phase: "gameplay", cache_reused: true, identity: {order: ["a", "b"]}}});
  assert.match(cached, /cached/);
  assert.match(cached, /a → b/);
  assert.match(redmod({...cleanReport, redmod: {phase: "build", cache_reused: false}}), /build.*awaiting Steam runtime/);
});

test("a regular worker exit collapses while an unexpected or unknown exit is a problem", () => {
  const workers = (attempts) => sessionReportPresentation({...cleanReport, worker_attempts: attempts}, lastSession, {seenSavedAt: null}).workers;
  assert.deepEqual(workers([]), []);
  const [regular, unexpected, unknown] = workers([workerAttempt("expected_exit"), workerAttempt("unexpected_exit"), workerAttempt("unknown_exit")]);
  assert.equal(regular.regular, true);
  assert.equal(regular.role, "gameplay");
  assert.match(regular.summary, /gameplay/);
  assert.deepEqual(regular.details, {workerPid: 4242, supervisorPid: 4241, lastPhase: "mounted", shutdownReason: "session ended"});
  assert.equal(unexpected.regular, false);
  assert.equal(unknown.regular, false);
  assert.equal(workers([workerAttempt("running")])[0].regular, true);
  const bare = workers([workerAttempt("unexpected_exit", {worker: null, supervisor: null, progress: null, shutdown_reason: null})])[0].details;
  assert.deepEqual(bare, {workerPid: null, supervisorPid: null, lastPhase: null, shutdownReason: null});
});

test("logs with errors come first, then non-empty, then empty, each group in capture order", () => {
  const logs = [
    {path: "red4ext/logs/red4ext.log", text: "loaded\nready\n"},
    {path: "bin/x64/plugins/cyber_engine_tweaks/scripting.log", text: "   \n"},
    {path: "r6/logs/tweakxl.log", text: "[ERROR] Cannot modify item.statModifiers"},
    {path: "archive.log", text: ""},
    {path: "r6/logs/redscript.log", text: "Unhandled Exception in Main"},
    {path: "r6/logs/plain.log", text: "one line"},
    {path: "no-text.log"},
  ];
  const view = sessionReportPresentation({...cleanReport, logs}, lastSession, {seenSavedAt: null}).logs;
  assert.deepEqual(view.items.map(item => item.path), ["r6/logs/tweakxl.log", "r6/logs/redscript.log", "red4ext/logs/red4ext.log", "r6/logs/plain.log", "bin/x64/plugins/cyber_engine_tweaks/scripting.log", "archive.log", "no-text.log"]);
  assert.equal(view.emptyCount, 3);
  const [tweak, , red4ext, plain, scripting, archive] = view.items;
  assert.deepEqual([tweak.name, tweak.folder, tweak.hasErrors, tweak.empty], ["tweakxl.log", "r6/logs", true, false]);
  assert.deepEqual([archive.name, archive.folder, archive.empty, archive.hasErrors], ["archive.log", "", true, false]);
  assert.equal(scripting.empty, true);
  assert.equal(red4ext.lines, 2);
  assert.equal(plain.lines, 1);
  assert.equal(archive.lines, 0);
  assert.equal(tweak.text, logs[2].text);
  assert.deepEqual([tweak.label, red4ext.label, plain.label, archive.label], ["has errors · 1 line", "2 lines", "1 line", "empty"]);
  const long = sessionReportPresentation({...cleanReport, logs: [{path: "a.log", text: `[error] x\n${"line\n".repeat(119)}`}]}, lastSession, {seenSavedAt: null}).logs.items[0];
  assert.equal(long.label, "has errors · 120 lines");
});

test("log error markers match case-insensitively and ordinary words do not", () => {
  const hasErrors = (text) => sessionReportPresentation({...cleanReport, logs: [{path: "a.log", text}]}, lastSession, {seenSavedAt: null}).logs.items[0].hasErrors;
  for (const text of ["[error] x", "Error: failed", "[CRITICAL] boom", "java.lang.EXCEPTION"]) assert.equal(hasErrors(text), true, text);
  for (const text of ["0 errors reported", "error handling enabled", "critical path ok"]) assert.equal(hasErrors(text), false, text);
  assert.deepEqual(sessionReportPresentation(cleanReport, lastSession, {seenSavedAt: null}).logs, {items: [], emptyCount: 0});
});

test("problem frameworks come first and healthy ones collapse, with unconfirmed never healthy", () => {
  const frameworks = (list) => sessionReportPresentation({...cleanReport, frameworks: list}, lastSession, {seenSavedAt: null}).frameworks;
  const view = frameworks([
    {name: "CET", state: "initialized", evidence: "Initialized"},
    {name: "TweakXL", state: "loaded_with_errors", evidence: "3 tweaks failed to apply in r6/tweaks/a.yaml"},
    {name: "ArchiveXL", state: "loaded", evidence: ""},
    {name: "AppearanceRuntimePlugin", state: "failed", evidence: "missing dependency"},
    {name: "RED4ext", state: "unknown", evidence: ""},
  ]);
  assert.deepEqual(view.problems.map(item => item.name), ["TweakXL", "AppearanceRuntimePlugin", "RED4ext"]);
  assert.deepEqual(view.healthy.map(item => item.name), ["CET", "ArchiveXL"]);
  assert.equal(view.problems[0].evidence, "3 tweaks failed to apply in r6/tweaks/a.yaml");
  assert.deepEqual(view.problems.map(item => item.tone), ["attention", "error", "pending"]);
  assert.match(view.problems[2].label, /not confirmed/);
  assert.match(view.problems[0].label, /loaded with errors/);
  assert(view.healthy.every(item => item.tone === "ready"));
  assert.deepEqual(frameworks([]), {problems: [], healthy: []});
});

const failureItems = (failures, dropped = 0) => sessionReportPresentation({...cleanReport, failures: {failures, dropped}}, lastSession, {seenSavedAt: null}).failures;

test("failed paths split into file name and folder", () => {
  const [nested, bare] = failureItems([erofs, {...erofs, path: "db.sqlite3"}]).items;
  assert.equal(nested.name, "db.sqlite3");
  assert.equal(nested.folder, "bin/x64/plugins/cyber_engine_tweaks/mods/a");
  assert.equal(bare.name, "db.sqlite3");
  assert.equal(bare.folder, "");
});

test("errno codes get plain names and unknown codes fall back to the number", () => {
  const label = (errno) => failureItems([{...erofs, errno}]).items[0].errnoLabel;
  const known = {1: "EPERM", 2: "ENOENT", 5: "EIO", 13: "EACCES", 16: "EBUSY", 17: "EEXIST", 18: "EXDEV", 20: "ENOTDIR", 21: "EISDIR", 28: "ENOSPC", 30: "EROFS", 36: "ENAMETOOLONG", 39: "ENOTEMPTY"};
  for (const [errno, symbol] of Object.entries(known)) assert.match(label(Number(errno)), new RegExp(`\\(${symbol}\\)$`));
  assert.equal(label(30), "read-only (EROFS)");
  assert.equal(label(2), "not found (ENOENT)");
  assert.equal(label(13), "permission denied (EACCES)");
  assert.equal(label(9999), "errno 9999");
  const [write] = failureItems([{...erofs, operation: "write"}]).items;
  assert.equal(write.operation, "write");
});

test("undeclared rules are explained and named rules are shown as is", () => {
  const [undeclared, named] = failureItems([erofs, {...erofs, path: "r6/cache/x", rule: "cet-mod-data"}]).items;
  assert.equal(undeclared.ruleLabel, "no write rule for this path");
  assert.equal(named.ruleLabel, "cet-mod-data");
});

test("the occurrence count only shows when a failure repeated", () => {
  const counts = failureItems([erofs, {...erofs, path: "b", count: 2}, {...erofs, path: "c", count: 140}]).items.map(item => item.count);
  assert.deepEqual(counts, [null, 2, 140]);
});

test("failures dropped by the retention limit are surfaced", () => {
  assert.equal(failureItems([erofs], 12).dropped, 12);
  assert.deepEqual(failureItems([], 3), {items: [], dropped: 3});
  assert.equal(failureItems([erofs]).dropped, 0);
});

test("an unrecognised framework state is unconfirmed, never healthy", () => {
  const view = sessionReportPresentation({...cleanReport, frameworks: [{name: "CET", state: "initialized", evidence: ""}, {name: "Codeware", state: "half_loaded", evidence: ""}]}, lastSession, {seenSavedAt: null});
  assert.deepEqual(view.frameworks.healthy.map(item => item.name), ["CET"]);
  assert.deepEqual(view.frameworks.problems.map(item => [item.name, item.tone]), [["Codeware", "pending"]]);
  assert.match(view.frameworks.problems[0].label, /not confirmed/);
  assert.equal(view.summary.tone, "pending");
});

test("a framework state named after an inherited object key is unconfirmed, never healthy", () => {
  for (const state of ["constructor", "__proto__", "toString", "hasOwnProperty", "valueOf"]) {
    const view = sessionReportPresentation({...cleanReport, frameworks: [{name: "Codeware", state, evidence: ""}]}, lastSession, {seenSavedAt: null});
    assert.deepEqual(view.frameworks.healthy, [], state);
    assert.deepEqual(view.frameworks.problems.map(item => [item.tone, item.label]), [["pending", "not confirmed"]], state);
    assert.equal(view.summary.tone, "pending", state);
    assert.equal(view.alert, null, state);
  }
});

test("a framework warning leads the summary over an unconfirmed exit, which stays visible", () => {
  const view = sessionReportPresentation({...cleanReport, exit_status: "unknown", graceful_shutdown: false, frameworks: [{name: "TweakXL", state: "loaded_with_errors", evidence: "bad"}]}, lastSession, {seenSavedAt: null});
  assert.deepEqual([view.summary.tone, view.summary.title], ["attention", "TweakXL loaded with errors"]);
  assert.deepEqual([view.alert.tone, view.alert.headline], ["attention", "TweakXL loaded with errors"]);
  assert.match(view.summary.next, /didn't confirm a clean exit/);
  assert.equal(view.alert.count, 1);
  assert.match(view.alert.accessibleLabel, /warning/i);
  assert.equal(sessionReportPresentation({...cleanReport, exit_status: "unknown", graceful_shutdown: false}, lastSession, {seenSavedAt: null}).alert, null);
});

test("a REDmod deployment-only run with a problem is not reported as verified", () => {
  const deployment = {...cleanReport, exit_status: "unknown", graceful_shutdown: false, frameworks: [], redmod: {phase: "gameplay", deployment_only: true}};
  const summary = (report) => sessionReportPresentation(report, lastSession, {seenSavedAt: null}).summary;
  assert.deepEqual([summary(deployment).tone, summary(deployment).title], ["ready", "REDmod deployment verified"]);
  assert.deepEqual([summary({...deployment, exit_status: "abnormal"}).tone, summary({...deployment, exit_status: "abnormal"}).title], ["error", "Game exited abnormally"]);
  const warned = summary({...deployment, frameworks: [{name: "TweakXL", state: "loaded_with_errors", evidence: "bad"}]});
  assert.deepEqual([warned.tone, warned.title], ["attention", "TweakXL loaded with errors"]);
  assert.doesNotMatch(warned.next, /clean exit/);
});

test("the alert appears exactly when the summary is an error or warning, with the same tone and headline", () => {
  const tweak = {name: "TweakXL", state: "loaded_with_errors", evidence: "bad"};
  const unconfirmed = {exit_status: "unknown", graceful_shutdown: false};
  const deployment = {redmod: {phase: "gameplay", deployment_only: true}};
  const variants = [
    {}, {game_started: false}, {projection_visible: false}, {frameworks: [{name: "CET", state: "unknown", evidence: ""}]}, unconfirmed,
    {frameworks: [tweak]}, {...unconfirmed, frameworks: [tweak]}, {exit_status: "abnormal"}, {exit_status: "abnormal", frameworks: [tweak]},
    {crash: {reason: "x"}, frameworks: [tweak]}, {cleanup: "recovery_required"}, {failures: {failures: [erofs], dropped: 2}},
    {worker_attempts: [workerAttempt("unknown_exit")], frameworks: [tweak]}, {frameworks: [tweak, {name: "CET", state: "failed", evidence: ""}]},
    deployment, {...deployment, ...unconfirmed}, {...deployment, exit_status: "abnormal"}, {...deployment, frameworks: [tweak]}, {...deployment, ...unconfirmed, frameworks: [tweak]},
  ];
  for (const variant of variants) {
    const {summary, alert} = sessionReportPresentation({...cleanReport, ...variant}, lastSession, {seenSavedAt: null});
    const label = JSON.stringify(variant);
    if (["error", "attention"].includes(summary.tone)) assert.deepEqual([alert?.tone, alert?.headline], [summary.tone, summary.title], label);
    else assert.equal(alert, null, label);
  }
});

test("a save time of 0 counts as no save time", () => {
  const report = {...cleanReport, failures: {failures: [erofs], dropped: 0}};
  const view = (options) => sessionReportPresentation(report, {present: false, reportSavedAt: 0}, options);
  assert.equal(view({seenSavedAt: null}).seenSavedAtOnOpen, null);
  assert.equal(view({seenSavedAt: 0}).alert.seen, false);
  assert.equal(view({seenSavedAt: null, seenSessionId: report.session_id}).alert.seen, true);
});
