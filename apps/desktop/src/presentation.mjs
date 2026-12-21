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

export function reportView(report) {
  if (report.crash) return {tone: "error", title: "Cyberpunk crashed", detail: report.crash.reason, next: "Settings from this session were not saved. Your previous settings are still available."};
  const workerFailure = report.worker_attempts?.find(attempt => !regularWorkerStates.includes(attempt.state));
  if (workerFailure) return {tone: "error", title: "Mod filesystem worker needs attention", detail: workerFailure.detail, next: "Review the logs in the session report. Close the game before recovering."};
  const failure = report.failures.failures[0];
  const failedFramework = report.frameworks.find(item => item.state === "failed");
  if (failure) return { tone: "error", title: "A filesystem operation failed", detail: `${failure.operation}: ${failure.path} (errno ${failure.errno})`, next: "Check permissions for this path, or save the report to share it." };
  if (report.failures.dropped > 0) return { tone: "error", title: "Diagnostics are incomplete", detail: report.summary, next: "Some failure events exceeded the capture limit. Save the report before retrying." };
  if (failedFramework) return { tone: "error", title: `${failedFramework.name} reported a failure`, detail: failedFramework.evidence, next: "Review its logs, version and dependencies; other frameworks may still have loaded." };
  if (report.cleanup === "recovery_required") return { tone: "error", title: "Session needs recovery", detail: report.summary, next: "Close the game and use Recover session. Previous captured files are retained." };
  if (report.redmod?.deployment_only && report.redmod.phase === "gameplay" && report.cleanup === "unmounted") return { tone: "ready", title: "REDmod deployment verified", detail: "REDmod was deployed without launching the game.", next: "" };
  if (report.exit_status === "abnormal") return {tone: "error", title: "Game exited abnormally", detail: report.summary, next: "Settings from this session were not saved. Review the session report before retrying."};
  if (report.exit_status === "unknown" && !report.graceful_shutdown) return {tone: "pending", title: "Game exit status unconfirmed", detail: report.summary, next: "Settings from this session were not saved because the game didn't confirm a clean exit."};
  const pluginErrors = report.frameworks.find(item => item.state === "loaded_with_errors");
  if (pluginErrors) return {tone: "attention", title: `${pluginErrors.name} loaded with errors`, detail: pluginErrors.evidence, next: "Tweak processing completed. Review the affected mod tweaks in its logs."};
  if (!report.game_started || !report.projection_visible || report.frameworks.some(item => item.state === "unknown")) return { tone: "pending", title: "Not fully confirmed", detail: report.summary, next: "Some startup checks couldn't be confirmed. Check the session report if mods didn't load." };
  return { tone: "ready", title: report.cleanup === "unmounted" ? "Session completed and cleaned up" : "Startup checks passed", detail: report.summary, next: "" };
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

const regularWorkerStates = ["running", "expected_exit"];

const workerView = ({state, detail, record}) => {
  const regular = regularWorkerStates.includes(state);
  return {
    role: record.intent.role, regular,
    summary: `${record.intent.role} worker · ${state.replaceAll("_", " ")}${detail ? ` · ${detail}` : ""}`,
    details: {workerPid: record.worker?.pid ?? null, supervisorPid: record.supervisor?.pid ?? null, lastPhase: record.progress?.phase ?? null, shutdownReason: record.shutdown_reason ?? null},
  };
};

const logErrorMarkers = /\[error\]|error:|\[critical\]|exception/i;

const logView = ({path, text = ""}) => {
  const slash = path.lastIndexOf("/");
  const empty = !text?.trim();
  return {
    name: path.slice(slash + 1), folder: slash < 0 ? "" : path.slice(0, slash), path,
    hasErrors: !empty && logErrorMarkers.test(text), empty,
    lines: empty ? 0 : text.replace(/\n$/, "").split("\n").length, text: text ?? "",
  };
};

const logRank = (log) => log.hasErrors ? 0 : log.empty ? 2 : 1;

export function sessionReportPresentation(report, session, { seenSavedAt } = {}) {
  const summary = reportView(report);
  const savedAt = session.reportSavedAt;
  const seen = Number.isFinite(savedAt) && Number.isFinite(seenSavedAt) && seenSavedAt >= savedAt;
  const problems = report.failures.failures.length
    + report.frameworks.filter(item => ["failed", "loaded_with_errors"].includes(item.state)).length
    + (report.worker_attempts ?? []).filter(attempt => !regularWorkerStates.includes(attempt.state)).length
    + (report.crash || report.exit_status === "abnormal" ? 1 : 0);
  const count = Math.max(1, problems);
  const severity = summary.tone === "error" ? "Error" : "Warning";
  const alert = ["error", "attention"].includes(summary.tone) ? {
    tone: summary.tone, count, headline: summary.title, seen,
    accessibleLabel: `Session diagnostics: ${severity}, ${count} ${count === 1 ? "problem" : "problems"}. ${summary.title}`,
  } : null;
  const {label, savedAt: savedLabel, policyLabel, note} = reportContext(report, session);
  const policyMismatch = policyVersion(report.policy_version) === policyVersion(session.currentPolicyVersion) ? null : policyLabel;
  const status = [
    {id: "game", label: "Game ran", state: report.crash || report.exit_status === "abnormal" ? "failed" : report.game_started ? "confirmed" : "unconfirmed"},
    {id: "projection", label: "Mods visible", state: report.projection_visible ? "confirmed" : "unconfirmed"},
    {id: "cleanup", label: "Cleaned up", state: report.cleanup === "unmounted" ? "confirmed" : report.cleanup === "recovery_required" ? "failed" : "unconfirmed"},
  ];
  const logs = (report.logs ?? []).map(logView);
  const {redmod: deploy} = report;
  const redmod = deploy ? `REDmod: ${deploy.phase === "gameplay" ? deploy.cache_reused ? "validated cached deployment" : "deployment completed" : deploy.phase} · Order: ${deploy.identity?.order.join(" → ") || "awaiting Steam runtime"}` : null;
  return {
    alert,
    header: {label, savedAt: savedLabel, policyMismatch, note},
    summary,
    status,
    redmod,
    workers: (report.worker_attempts ?? []).map(workerView),
    logs: {items: [...logs].sort((a, b) => logRank(a) - logRank(b)), emptyCount: logs.filter(log => log.empty).length},
    frameworks: frameworkGroups(report.frameworks),
    failures: failureList(report.failures),
  };
}

// #7: frameworks and failed filesystem operations.
const frameworkDisplay = {
  failed: {label: "failed", tone: "error"},
  loaded_with_errors: {label: "loaded with errors", tone: "attention"},
  unknown: {label: "not confirmed", tone: "pending"},
};
function frameworkGroups(frameworks) {
  const items = frameworks.map(({name, state, evidence}) => ({name, evidence, ...(frameworkDisplay[state] ?? {label: state, tone: "ready"})}));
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
  const items = failures.map(({path, operation, errno, rule, count}) => {
    const slash = path.lastIndexOf("/");
    return {
      key: `${path}:${operation}:${errno}`, name: path.slice(slash + 1), folder: slash < 0 ? "" : path.slice(0, slash), operation,
      errnoLabel: errnoLabel(errno), ruleLabel: rule === "undeclared" ? "no write rule for this path" : rule, count: count > 1 ? count : null,
    };
  });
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
