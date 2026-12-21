export function preparationValidity(preparation, currentBuildId) {
  if (preparation.generationId && preparation.gameBuildId && currentBuildId && preparation.gameBuildId !== currentBuildId) {
    return {prepared: false, state: 'build_changed'};
  }
  return {prepared: preparation.prepared, state: preparation.state};
}

export function preparationIssue(preparation, currentBuildId) {
  if (!preparation.generationId) return "The launch plan hasn’t been prepared yet.";
  if (preparation.state === 'build_changed') {
    const versions = preparation.gameBuildId && currentBuildId && preparation.gameBuildId !== currentBuildId ? ` (${preparation.gameBuildId} → ${currentBuildId})` : '';
    return `Steam build changed${versions}. Prepare again for the installed version.`;
  }
  if (preparation.state === 'installation_changed') return "The game installation folder changed. Prepare again.";
  return "The game installation or mod selection changed. Prepare again.";
}

export function launchBlocker({ healthy, busy, prepared, settingsBlocked, steamConfigured, preparationReason }) {
  if (!healthy) return "Reconnect the LGMod service before launching.";
  if (busy) return "Wait for the current operation to finish.";
  if (!prepared) return preparationReason || "Prepare the current mod plan first.";
  if (settingsBlocked) return "Review incompatible settings in Overview.";
  if (!steamConfigured) return "Add the LGMod wrapper to Steam launch options, then confirm it in Overview.";
  return "";
}

export function overviewVisibility({ sessionPresent, importing, hasLaunchOptions, settingsCount, hasReport }) {
  return {
    session: sessionPresent,
    import: importing,
    plan: true,
    steam: !sessionPresent && hasLaunchOptions,
    settings: settingsCount > 0,
    report: hasReport,
  };
}

export function sessionView(session) {
  if (session.state === "recovery_required") return { label: "Recovery needed", tone: "error", canDeactivate: !["running", "redmod-build"].includes(session.launchState), hint: "Close the game, then recover this session." };
  if (session.state === "preparing") return { label: "Preparing mods", tone: "pending", canDeactivate: false, hint: "Do not start the game directly while setup is in progress." };
  if (session.state === "draining") return { label: "Cleaning up", tone: "pending", canDeactivate: false, hint: "Waiting for the mod filesystem to unmount." };
  if (session.launchState === "redmod-build") return { label: "Compiling REDmod before launch", tone: "pending", canDeactivate: false, hint: "The game starts once compilation finishes." };
  if (session.launchState === "running") return { label: "Cyberpunk is running", tone: "ready", canDeactivate: false, hint: "Exit the game normally to finish and retain compatible settings." };
  if (["requested", "claimed"].includes(session.launchState)) return { label: "Waiting for Steam to start Cyberpunk", tone: "pending", canDeactivate: false, hint: "Waiting for the game to launch." };
  return { label: "Mods mounted (game not started)", tone: "ready", canDeactivate: true, hint: "Mods are mounted for inspection." };
}

const regularWorkerStates = ["running", "expected_exit"];
const isRegularWorker = (attempt) => regularWorkerStates.includes(attempt.state);
const frameworkStates = {
  initialized: {label: "initialized", tone: "ready"},
  loaded: {label: "loaded", tone: "ready"},
  failed: {label: "failed", tone: "error"},
  loaded_with_errors: {label: "loaded with errors", tone: "attention"},
  unknown: {label: "not confirmed", tone: "pending"},
};
const frameworkDisplay = (state) => Object.hasOwn(frameworkStates, state) ? frameworkStates[state] : frameworkStates.unknown;
const frameworksWithTone = (frameworks, tone) => frameworks.filter(item => frameworkDisplay(item.state).tone === tone);

// Every problem the report holds, in summary precedence order. The summary and the alert both read this list.
function reportProblems(report) {
  const problem = (kind, tone, title, detail, next) => ({kind, tone, view: {tone, title, detail, next}});
  const problems = [];
  if (report.crash) problems.push(problem("crash", "error", "Cyberpunk crashed", report.crash.reason, "Settings from this session were not saved. Your previous settings are still available."));
  for (const attempt of (report.worker_attempts ?? []).filter(attempt => !isRegularWorker(attempt))) problems.push(problem("worker", "error", "Mod filesystem worker needs attention", attempt.detail, "Review the logs in the session report. Close the game before recovering."));
  for (const failure of report.failures.failures) problems.push(problem("failure", "error", "A filesystem operation failed", `${failure.operation}: ${failure.path} (errno ${failure.errno})`, "Check permissions for this path, or save the report to share it."));
  if (report.failures.dropped > 0) problems.push(problem("dropped", "error", "Diagnostics are incomplete", report.summary, "Some failure events exceeded the capture limit. Save the report before retrying."));
  for (const item of frameworksWithTone(report.frameworks, "error")) problems.push(problem("framework_error", "error", `${item.name} reported a failure`, item.evidence, "Review its logs, version and dependencies; other frameworks may still have loaded."));
  if (report.cleanup === "recovery_required") problems.push(problem("recovery", "error", "Session needs recovery", report.summary, "Close the game and use Recover session. Previous captured files are retained."));
  if (!report.crash && report.exit_status === "abnormal") problems.push(problem("abnormal_exit", "error", "Game exited abnormally", report.summary, "Settings from this session were not saved. Review the session report before retrying."));
  for (const item of frameworksWithTone(report.frameworks, "attention")) problems.push(problem("framework_warning", "attention", `${item.name} loaded with errors`, item.evidence, "Tweak processing completed. Review the affected mod tweaks in its logs."));
  return problems;
}

// The most severe problem always leads, so the summary and the alert agree. Pending and ready summaries need no problems.
function summarize(report, problems) {
  const [top] = problems;
  const exitUnconfirmed = report.exit_status === "unknown" && !report.graceful_shutdown && !report.redmod?.deployment_only;
  if (top) return exitUnconfirmed ? {...top.view, next: `${top.view.next} The game also didn't confirm a clean exit, so settings from this session were not saved.`} : top.view;
  if (report.redmod?.deployment_only && report.redmod.phase === "gameplay" && report.cleanup === "unmounted") return { tone: "ready", title: "REDmod deployment verified", detail: "REDmod was deployed without launching the game.", next: "" };
  if (exitUnconfirmed) return {tone: "pending", title: "Game exit status unconfirmed", detail: report.summary, next: "Settings from this session were not saved because the game didn't confirm a clean exit."};
  if (!report.game_started || !report.projection_visible || frameworksWithTone(report.frameworks, "pending").length) return { tone: "pending", title: "Not fully confirmed", detail: report.summary, next: "Some startup checks couldn't be confirmed. Check the session report if mods didn't load." };
  return { tone: "ready", title: report.cleanup === "unmounted" ? "Session completed and cleaned up" : "Startup checks passed", detail: report.summary, next: "" };
}

export function reportView(report) {
  return summarize(report, reportProblems(report));
}

const policyVersion = (value) => Number.isInteger(value) && value > 0 ? value : null;

export function reportContext(report, session) {
  const historical = !session.present;
  const policy = policyVersion(report.policy_version), current = policyVersion(session.currentPolicyVersion);
  const timestamp = session.reportSavedAt;
  const date = Number.isFinite(timestamp) && timestamp > 0 ? new Date(timestamp * 1000) : null;
  const savedAt = date && Number.isFinite(date.getTime())
    ? `Report saved ${new Intl.DateTimeFormat(undefined, {year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", timeZoneName: "short"}).format(date)}`
    : "Report date unavailable";
  return {
    label: historical ? "Last session" : "Current session",
    savedAt,
    policyLabel: `Report policy ${policy ?? "unknown"} · current build policy ${current ?? "unknown"}`,
    note: historical && policy && current && policy < current
      ? "Recorded by an older version of LGMod."
      : historical ? "From your last session." : "Live session diagnostics.",
  };
}

const splitPath = (path) => {
  const slash = path.lastIndexOf("/");
  return {name: path.slice(slash + 1), folder: slash < 0 ? "" : path.slice(0, slash)};
};

const workerView = (attempt) => {
  const {state, detail, record} = attempt;
  return {
    role: record.intent.role, regular: isRegularWorker(attempt),
    summary: `${record.intent.role} worker · ${state.replaceAll("_", " ")}${detail ? ` · ${detail}` : ""}`,
    details: {workerPid: record.worker?.pid ?? null, supervisorPid: record.supervisor?.pid ?? null, lastPhase: record.progress?.phase ?? null, shutdownReason: record.shutdown_reason ?? null},
  };
};

const logErrorMarkers = /\[error\]|error:|\[critical\]|exception/i;

const logView = ({path, text = ""}) => {
  const empty = !text?.trim();
  const hasErrors = !empty && logErrorMarkers.test(text);
  const lines = empty ? 0 : text.replace(/\n$/, "").split("\n").length;
  const lineCount = `${lines} ${lines === 1 ? "line" : "lines"}`;
  return {
    ...splitPath(path), path, hasErrors, empty, lines, text: text ?? "",
    label: empty ? "empty" : hasErrors ? `has errors · ${lineCount}` : lineCount,
  };
};

const logRank = (log) => log.hasErrors ? 0 : log.empty ? 2 : 1;

function sessionAlert(problems, seen) {
  if (!problems.length) return null;
  // Errors precede warnings in the list, so the first problem sets the tone and headline.
  const {tone, view: {title: headline}} = problems[0], count = problems.length;
  return {
    tone, count, headline, seen,
    accessibleLabel: `Session diagnostics: ${tone === "error" ? "Error" : "Warning"}, ${count} ${count === 1 ? "problem" : "problems"}. ${headline}`,
  };
}

const statusDisplay = {confirmed: {tone: "ready", stateLabel: "confirmed"}, failed: {tone: "error", stateLabel: "failed"}, unconfirmed: {tone: "idle", stateLabel: "not confirmed"}};
const statusItem = (id, label, state) => ({id, label, state, ...statusDisplay[state]});

function sessionStatus(report) {
  // A crash or abnormal exit still means the game ran; the summary reports the failure.
  // The report has no failure signal for projection, so it is only confirmed or unconfirmed.
  return [
    statusItem("game", "Game ran", report.game_started ? "confirmed" : "unconfirmed"),
    statusItem("projection", "Mods visible", report.projection_visible ? "confirmed" : "unconfirmed"),
    statusItem("cleanup", "Cleaned up", report.cleanup === "unmounted" ? "confirmed" : report.cleanup === "recovery_required" ? "failed" : "unconfirmed"),
  ];
}

function redmodLine(redmod) {
  if (!redmod) return null;
  const phase = redmod.phase === "gameplay" ? redmod.cache_reused ? "validated cached deployment" : "deployment completed" : redmod.phase;
  return `REDmod: ${phase} · Order: ${redmod.identity?.order.join(" → ") || "awaiting Steam runtime"}`;
}

// The seen time only moves forward: opening an older report never lowers it.
export const laterSeenTime = (seenSavedAt, savedAt) => Math.max(Number.isFinite(seenSavedAt) ? seenSavedAt : savedAt, savedAt);

export function sessionReportPresentation(report, session, { seenSavedAt = null, seenSessionId = null } = {}) {
  const problems = reportProblems(report), summary = summarize(report, problems);
  const savedAt = session.reportSavedAt;
  const saved = Number.isFinite(savedAt) && savedAt > 0;
  const seen = saved ? Number.isFinite(seenSavedAt) && seenSavedAt >= savedAt : Boolean(report.session_id) && seenSessionId === report.session_id;
  const {label, savedAt: savedLabel, policyLabel, note} = reportContext(report, session);
  const policy = policyVersion(report.policy_version);
  const policyMismatch = policy !== null && policy === policyVersion(session.currentPolicyVersion) ? null : policyLabel;
  const logs = (report.logs ?? []).map(logView);
  return {
    alert: sessionAlert(problems, seen),
    seenSavedAtOnOpen: saved ? laterSeenTime(seenSavedAt, savedAt) : null,
    header: {label, savedAt: savedLabel, policyMismatch, note},
    summary,
    status: sessionStatus(report),
    redmod: redmodLine(report.redmod),
    workers: (report.worker_attempts ?? []).map(workerView),
    logs: {items: [...logs].sort((a, b) => logRank(a) - logRank(b)), emptyCount: logs.filter(log => log.empty).length},
    frameworks: frameworkGroups(report.frameworks),
    failures: failureList(report.failures),
  };
}

function frameworkGroups(frameworks) {
  const items = frameworks.map(({name, state, evidence}) => ({name, evidence, ...frameworkDisplay(state)}));
  return {problems: items.filter(item => item.tone !== "ready"), healthy: items.filter(item => item.tone === "ready")};
}
const errnoNames = {
  1: ["not permitted", "EPERM"], 2: ["not found", "ENOENT"], 5: ["I/O error", "EIO"], 13: ["permission denied", "EACCES"],
  16: ["busy", "EBUSY"], 17: ["already exists", "EEXIST"], 18: ["cross-device link", "EXDEV"], 20: ["not a folder", "ENOTDIR"],
  21: ["is a folder", "EISDIR"], 28: ["no space left", "ENOSPC"], 30: ["read-only", "EROFS"], 36: ["name too long", "ENAMETOOLONG"],
  39: ["folder not empty", "ENOTEMPTY"],
};
const errnoLabel = (errno) => errnoNames[errno] ? `${errnoNames[errno][0]} (${errnoNames[errno][1]})` : `errno ${errno}`;
function failureList({failures, dropped}) {
  const items = failures.map(({path, operation, errno, rule, count}) => ({
    key: `${path}:${operation}:${errno}`, ...splitPath(path), operation,
    errnoLabel: errnoLabel(errno), ruleLabel: rule === "undeclared" ? "no write rule for this path" : rule, count: count > 1 ? count : null,
  }));
  return {items, dropped};
}

export function gameStatus({ integrated, healthy, session, preparing, prepared, settingsBlocked, steamConfigured, diagnosticsFailed = false }) {
  if (!integrated) return { label: "No integration yet", tone: "idle" };
  if (!healthy) return { label: "Service offline", tone: "error" };
  if (session.present) {
    if (session.state === "recovery_required") return { label: "Recovery needed", tone: "error" };
    if (session.state === "preparing") return { label: "Preparing", tone: "pending" };
    if (session.state === "draining") return { label: "Cleaning up", tone: "pending" };
    if (session.launchState === "redmod-build") return { label: "Compiling REDmod", tone: "pending" };
    if (session.launchState === "running") return { label: diagnosticsFailed ? "Running · diagnostics failed" : "Running", tone: diagnosticsFailed ? "error" : "ready" };
    if (["requested", "claimed"].includes(session.launchState)) return { label: "Waiting for Steam", tone: "pending" };
    return { label: diagnosticsFailed ? "Mounted · diagnostics failed" : "Mods mounted", tone: diagnosticsFailed ? "error" : "ready" };
  }
  if (preparing) return { label: "Preparing", tone: "pending" };
  if (!prepared) return { label: "Needs prepare", tone: "attention" };
  if (settingsBlocked) return { label: "Settings need review", tone: "attention" };
  if (!steamConfigured) return { label: "Steam setup needed", tone: "attention" };
  if (diagnosticsFailed) return { label: "Last session needs review", tone: "error" };
  return { label: "Ready", tone: "ready" };
}
export function sourceCandidates(source) {
  if (!source.selectedFileId) return source.candidates;
  return source.candidates.filter(candidate => candidate.fileId === source.selectedFileId);
}

export function sourceNeedsChoice(source) {
  return source != null && source.selectedFileId === 0 && source.candidates.length > 0;
}
