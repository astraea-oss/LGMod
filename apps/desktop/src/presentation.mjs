export function launchBlocker({ healthy, busy, prepared, settingsBlocked, steamConfigured }) {
  if (!healthy) return "Reconnect the LGMod service before launching.";
  if (busy) return "Wait for the current operation to finish.";
  if (!prepared) return "Prepare the current mod plan first. An unchanged game uses the cached baseline.";
  if (settingsBlocked) return "Review incompatible retained settings in Overview. Use defaults only for the affected owner.";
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
  if (session.state === "recovery_required") return { label: "Recovery needed", tone: "error", canDeactivate: !["running", "redmod-build"].includes(session.launchState), hint: "Close the game, then recover this session. Captured output will be retained." };
  if (session.state === "preparing") return { label: "Preparing the projection", tone: "pending", canDeactivate: false, hint: "Do not start the game directly while setup is in progress." };
  if (session.state === "draining") return { label: "Cleaning up", tone: "pending", canDeactivate: false, hint: "Waiting for normal unmount; original files are not being replaced." };
  if (session.launchState === "redmod-build") return { label: "Compiling REDmod before launch", tone: "pending", canDeactivate: false, hint: "The game starts only after compilation and output validation succeed." };
  if (session.launchState === "running") return { label: "Cyberpunk is running", tone: "ready", canDeactivate: false, hint: "Exit the game normally to finish and retain compatible settings." };
  if (["requested", "claimed"].includes(session.launchState)) return { label: "Waiting for Steam to start Cyberpunk", tone: "pending", canDeactivate: false, hint: "A Steam submission is not yet confirmation that the game started." };
  return { label: "Projection active (game not started)", tone: "ready", canDeactivate: true, hint: "This is an inspection mount, not evidence that mods loaded in-game." };
}

export function reportView(report) {
  if (report.crash) return {tone: "error", title: "Cyberpunk crashed", detail: report.crash.reason, next: "Crash evidence was retained. Settings from this session are quarantined; prior compatible settings remain available."};
  const workerFailure = report.worker_attempts?.find(attempt => !["running", "expected_exit"].includes(attempt.state));
  if (workerFailure) return {tone: "error", title: "Mod filesystem worker needs attention", detail: workerFailure.detail, next: "Review the retained worker lifetime and logs. A signal alone does not establish an out-of-memory kill. Close the game before recovering; settings are not promoted."};
  const failure = report.failures.failures[0];
  const failedFramework = report.frameworks.find(item => item.state === "failed");
  if (failure) return { tone: "error", title: "A filesystem operation failed", detail: `${failure.operation}: ${failure.path} (errno ${failure.errno})`, next: "Review the denied path and save the report. Permissions are not widened automatically." };
  if (report.failures.dropped > 0) return { tone: "error", title: "Diagnostics are incomplete", detail: report.summary, next: "Some failure events exceeded the capture limit. Save the report before retrying." };
  if (failedFramework) return { tone: "error", title: `${failedFramework.name} did not initialize`, detail: failedFramework.evidence, next: "Check its version and dependencies; other frameworks may still have loaded." };
  if (report.cleanup === "recovery_required") return { tone: "error", title: "Session needs recovery", detail: report.summary, next: "Close the game and use Recover session. Previous captured files are retained." };
  if (report.redmod?.deployment_only && report.redmod.phase === "gameplay" && report.cleanup === "unmounted") return { tone: "ready", title: "REDmod deployment verified", detail: "The game was deliberately not launched.", next: "This confirms deployment and cleanup, not in-game framework health." };
  if (report.exit_status === "abnormal") return {tone: "error", title: "Game exited abnormally", detail: report.summary, next: "Captured settings were retained but not promoted. Review the launch and cleanup diagnostics before retrying."};
  if (report.exit_status === "unknown" && !report.graceful_shutdown) return {tone: "pending", title: "Game exit status unconfirmed", detail: report.summary, next: "Settings remain retained without promotion; a disappeared process alone is not a clean-exit confirmation."};
  if (!report.game_started || !report.projection_visible || report.frameworks.some(item => item.state === "unknown")) return { tone: "pending", title: "Not fully confirmed", detail: report.summary, next: "Missing logs or process evidence are not proof of successful mod loading." };
  return { tone: "ready", title: report.cleanup === "unmounted" ? "Session completed and cleaned up" : "Startup checks passed", detail: report.summary, next: "Framework initialization does not guarantee every mod's in-game behaviour." };
}

export function reportContext(report, session) {
  const historical = !session.present;
  const policy = Number.isInteger(report.policy_version) && report.policy_version > 0 ? report.policy_version : null;
  const current = Number.isInteger(session.currentPolicyVersion) && session.currentPolicyVersion > 0 ? session.currentPolicyVersion : null;
  const timestamp = session.reportSavedAt;
  const date = Number.isFinite(timestamp) && timestamp > 0 ? new Date(timestamp * 1000) : null;
  const savedAt = date && Number.isFinite(date.getTime())
    ? `Report saved ${new Intl.DateTimeFormat(undefined, {year: "numeric", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit", timeZoneName: "short"}).format(date)}`
    : "Report date unavailable";
  return {
    label: historical ? "Last session · historical report" : "Current session",
    savedAt,
    policyLabel: `Report policy ${policy ?? "unknown"} · current build policy ${current ?? "unknown"}`,
    note: historical && policy && current && policy < current
      ? "Recorded with an older write policy. A newer policy is available, but this report is not a retest of it."
      : historical ? "Retained evidence from the previous session, not a new failure detected while opening LGMod." : "Live session diagnostics; startup evidence may still be arriving.",
  };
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
    return { label: diagnosticsFailed ? "Mounted · diagnostics failed" : "Projection mounted", tone: diagnosticsFailed ? "error" : "ready" };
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
