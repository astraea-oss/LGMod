import type { DesktopTransport, GameId, StoragePort } from "./transport.ts";

export type ReportView = { tone: string; title: string; detail: string; next: string };

export type SessionReport = {
  crash?: { path: string; reason: string; written_at: number } | null;
  graceful_shutdown?: boolean;
  policy_version?: number;
  session_id: string;
  summary: string;
  game_started: boolean;
  projection_visible: boolean;
  cleanup: string;
  exit_status?: "clean" | "abnormal" | "unknown" | null;
  worker_attempts?: {
    state: string;
    detail: string;
    record: {
      intent: { attempt_id: string; role: string };
      worker: { pid: number } | null;
      supervisor: { pid: number } | null;
      ready_ms: number | null;
      ended_ms: number | null;
      shutdown_reason: string | null;
      progress: { phase: string; path: string } | null;
    };
  }[];
  frameworks: { name: string; owner: string; state: string; evidence: string }[];
  failures: {
    failures: { path: string; operation: string; errno: number; rule: string; owner: string; count: number }[];
    dropped: number;
  };
  logs?: { path: string; text?: string | null }[];
  redmod?: { phase: string; cache_reused: boolean; deployment_only?: boolean; identity?: { order: string[] } } | null;
};

export type SessionAlert = {
  tone: "error" | "attention";
  count: number;
  headline: string;
  seen: boolean;
  accessibleLabel: string;
};

export type SessionReportHeader = {
  label: string;
  savedAt: string;
  policyMismatch: string | null;
  note: string;
};

export type SessionStatusItem = {
  id: "game" | "projection" | "cleanup";
  label: string;
  state: "confirmed" | "failed" | "unconfirmed";
  stateLabel: string;
  tone: "ready" | "error" | "idle";
};

export type SessionWorker = {
  role: string;
  regular: boolean;
  summary: string;
  details: {
    workerPid: number | null;
    supervisorPid: number | null;
    lastPhase: string | null;
    shutdownReason: string | null;
  };
};

export type PathParts = { name: string; folder: string };

export type SessionLog = PathParts & {
  path: string;
  hasErrors: boolean;
  empty: boolean;
  lines: number;
  label: string;
  text: string;
};

export type ReportFramework = {
  name: string;
  label: string;
  tone: "error" | "attention" | "pending" | "ready";
  evidence: string;
};

export type ReportFailure = PathParts & {
  key: string;
  operation: string;
  errnoLabel: string;
  ruleLabel: string;
  count: number | null;
};

export type SessionReportPresentation = {
  alert: SessionAlert | null;
  seenSavedAtOnOpen: number | null;
  header: SessionReportHeader;
  summary: ReportView;
  status: SessionStatusItem[];
  redmod: string | null;
  frameworks: { problems: ReportFramework[]; healthy: ReportFramework[] };
  failures: { items: ReportFailure[]; dropped: number };
  workers: SessionWorker[];
  logs: { items: SessionLog[]; emptyCount: number };
};

export type SessionDiagnosticsContext = {
  present: boolean;
  reportJson?: string;
  reportSavedAt?: number;
  currentPolicyVersion?: number;
};

export const reportSeenKey = "lgmod.sessionReportSeen.v1";

const regularWorkerStates = ["running", "expected_exit"];
const isRegularWorker = (attempt: { state: string }) => regularWorkerStates.includes(attempt.state);

const frameworkStates: Record<string, { label: string; tone: ReportFramework["tone"] }> = {
  initialized: { label: "initialized", tone: "ready" },
  loaded: { label: "loaded", tone: "ready" },
  failed: { label: "failed", tone: "error" },
  loaded_with_errors: { label: "loaded with errors", tone: "attention" },
  unknown: { label: "not confirmed", tone: "pending" },
};
const frameworkDisplay = (state: string) =>
  Object.hasOwn(frameworkStates, state) ? frameworkStates[state] : frameworkStates.unknown;
const frameworksWithTone = (frameworks: SessionReport["frameworks"], tone: ReportFramework["tone"]) =>
  frameworks.filter((item) => frameworkDisplay(item.state).tone === tone);

type ReportProblem = { tone: "error" | "attention"; title: string; detail: string; next: string };

// Every problem the report holds, in summary precedence order. The summary and the alert both read this list.
function reportProblems(report: SessionReport): ReportProblem[] {
  const problem = (tone: "error" | "attention", title: string, detail: string, next: string): ReportProblem => ({
    tone,
    title,
    detail,
    next,
  });
  const problems: ReportProblem[] = [];
  if (report.crash) {
    problems.push(
      problem(
        "error",
        "Cyberpunk crashed",
        report.crash.reason,
        "Settings from this session were not saved. Your previous settings are still available.",
      ),
    );
  }
  for (const attempt of (report.worker_attempts ?? []).filter((item) => !isRegularWorker(item))) {
    problems.push(
      problem(
        "error",
        "Mod filesystem worker needs attention",
        attempt.detail,
        "Review the logs in the session report. Close the game before recovering.",
      ),
    );
  }
  for (const failure of report.failures.failures) {
    problems.push(
      problem(
        "error",
        "A filesystem operation failed",
        `${failure.operation}: ${failure.path} (errno ${failure.errno})`,
        "Check permissions for this path, or save the report to share it.",
      ),
    );
  }
  if (report.failures.dropped > 0) {
    problems.push(
      problem(
        "error",
        "Diagnostics are incomplete",
        report.summary,
        "Some failure events exceeded the capture limit. Save the report before retrying.",
      ),
    );
  }
  for (const item of frameworksWithTone(report.frameworks, "error")) {
    problems.push(
      problem(
        "error",
        `${item.name} reported a failure`,
        item.evidence,
        "Review its logs, version and dependencies; other frameworks may still have loaded.",
      ),
    );
  }
  if (report.cleanup === "recovery_required") {
    problems.push(
      problem(
        "error",
        "Session needs recovery",
        report.summary,
        "Close the game and use Recover session. Previous captured files are retained.",
      ),
    );
  }
  if (!report.crash && report.exit_status === "abnormal") {
    problems.push(
      problem(
        "error",
        "Game exited abnormally",
        report.summary,
        "Settings from this session were not saved. Review the session report before retrying.",
      ),
    );
  }
  for (const item of frameworksWithTone(report.frameworks, "attention")) {
    problems.push(
      problem(
        "attention",
        `${item.name} loaded with errors`,
        item.evidence,
        "Tweak processing completed. Review the affected mod tweaks in its logs.",
      ),
    );
  }
  return problems;
}

// The most severe problem always leads, so the summary and the alert agree. Pending and ready summaries need no problems.
function summarize(report: SessionReport, problems: ReportProblem[]): ReportView {
  const [top] = problems;
  const exitUnconfirmed = report.exit_status === "unknown" && !report.graceful_shutdown && !report.redmod?.deployment_only;
  if (top) {
    return exitUnconfirmed
      ? { ...top, next: `${top.next} The game also didn't confirm a clean exit, so settings from this session were not saved.` }
      : top;
  }
  if (report.redmod?.deployment_only && report.redmod.phase === "gameplay" && report.cleanup === "unmounted") {
    return { tone: "ready", title: "REDmod deployment verified", detail: "REDmod was deployed without launching the game.", next: "" };
  }
  if (exitUnconfirmed) {
    return {
      tone: "pending",
      title: "Game exit status unconfirmed",
      detail: report.summary,
      next: "Settings from this session were not saved because the game didn't confirm a clean exit.",
    };
  }
  if (!report.game_started || !report.projection_visible || frameworksWithTone(report.frameworks, "pending").length) {
    return {
      tone: "pending",
      title: "Not fully confirmed",
      detail: report.summary,
      next: "Some startup checks couldn't be confirmed. Check the session report if mods didn't load.",
    };
  }
  return {
    tone: "ready",
    title: report.cleanup === "unmounted" ? "Session completed and cleaned up" : "Startup checks passed",
    detail: report.summary,
    next: "",
  };
}

const policyVersion = (value: number | undefined) => (Number.isInteger(value) && (value as number) > 0 ? (value as number) : null);

function buildReportContext(
  report: { policy_version?: number },
  session: { present: boolean; reportSavedAt?: number; currentPolicyVersion?: number },
): SessionReportHeader {
  const historical = !session.present;
  const policy = policyVersion(report.policy_version);
  const current = policyVersion(session.currentPolicyVersion);
  const policyLabel = `Report policy ${policy ?? "unknown"} · current build policy ${current ?? "unknown"}`;
  const timestamp = session.reportSavedAt;
  const date = typeof timestamp === "number" && Number.isFinite(timestamp) && timestamp > 0 ? new Date(timestamp * 1000) : null;
  const savedAt =
    date && Number.isFinite(date.getTime())
      ? `Report saved ${new Intl.DateTimeFormat(undefined, {
          year: "numeric",
          month: "short",
          day: "numeric",
          hour: "2-digit",
          minute: "2-digit",
          timeZoneName: "short",
        }).format(date)}`
      : "Report date unavailable";
  return {
    label: historical ? "Last session" : "Current session",
    savedAt,
    // Hidden only when both versions are known and equal.
    policyMismatch: policy !== null && policy === current ? null : policyLabel,
    note:
      historical && policy && current && policy < current
        ? "Recorded by an older version of LGMod."
        : historical
          ? "From your last session."
          : "Live session diagnostics.",
  };
}

const splitPath = (path: string): PathParts => {
  const slash = path.lastIndexOf("/");
  return { name: path.slice(slash + 1), folder: slash < 0 ? "" : path.slice(0, slash) };
};

const workerView = (attempt: NonNullable<SessionReport["worker_attempts"]>[number]): SessionWorker => {
  const { state, detail, record } = attempt;
  return {
    role: record.intent.role,
    regular: isRegularWorker(attempt),
    summary: `${record.intent.role} worker · ${state.replaceAll("_", " ")}${detail ? ` · ${detail}` : ""}`,
    details: {
      workerPid: record.worker?.pid ?? null,
      supervisorPid: record.supervisor?.pid ?? null,
      lastPhase: record.progress?.phase ?? null,
      shutdownReason: record.shutdown_reason ?? null,
    },
  };
};

const logErrorMarkers = /\[error\]|error:|\[critical\]|exception/i;

const logView = ({ path, text = "" }: { path: string; text?: string | null }): SessionLog => {
  const content = text ?? "";
  const empty = !content.trim();
  const hasErrors = !empty && logErrorMarkers.test(content);
  const lines = empty ? 0 : content.replace(/\n$/, "").split("\n").length;
  const lineCount = `${lines} ${lines === 1 ? "line" : "lines"}`;
  return {
    ...splitPath(path),
    path,
    hasErrors,
    empty,
    lines,
    text: content,
    label: empty ? "empty" : hasErrors ? `has errors · ${lineCount}` : lineCount,
  };
};

const logRank = (log: SessionLog) => (log.hasErrors ? 0 : log.empty ? 2 : 1);

function sessionAlert(problems: ReportProblem[], seen: boolean): SessionAlert | null {
  if (!problems.length) return null;
  // Errors precede warnings in the list, so the first problem sets the tone and headline.
  const { tone, title: headline } = problems[0];
  const count = problems.length;
  return {
    tone,
    count,
    headline,
    seen,
    accessibleLabel: `Session diagnostics: ${tone === "error" ? "Error" : "Warning"}, ${count} ${count === 1 ? "problem" : "problems"}. ${headline}`,
  };
}

const statusDisplay = {
  confirmed: { tone: "ready" as const, stateLabel: "confirmed" },
  failed: { tone: "error" as const, stateLabel: "failed" },
  unconfirmed: { tone: "idle" as const, stateLabel: "not confirmed" },
};

const statusItem = (
  id: SessionStatusItem["id"],
  label: string,
  state: SessionStatusItem["state"],
): SessionStatusItem => ({ id, label, state, ...statusDisplay[state] });

function sessionStatus(report: SessionReport): SessionStatusItem[] {
  // A crash or abnormal exit still means the game ran; the summary reports the failure.
  // The report has no failure signal for projection, so it is only confirmed or unconfirmed.
  return [
    statusItem("game", "Game ran", report.game_started ? "confirmed" : "unconfirmed"),
    statusItem("projection", "Mods visible", report.projection_visible ? "confirmed" : "unconfirmed"),
    statusItem(
      "cleanup",
      "Cleaned up",
      report.cleanup === "unmounted" ? "confirmed" : report.cleanup === "recovery_required" ? "failed" : "unconfirmed",
    ),
  ];
}

function redmodLine(redmod: SessionReport["redmod"]): string | null {
  if (!redmod) return null;
  const phase =
    redmod.phase === "gameplay"
      ? redmod.cache_reused
        ? "validated cached deployment"
        : "deployment completed"
      : redmod.phase;
  return `REDmod: ${phase} · Order: ${redmod.identity?.order.join(" → ") || "awaiting Steam runtime"}`;
}

function frameworkGroups(frameworks: SessionReport["frameworks"]) {
  const items = frameworks.map(({ name, state, evidence }) => ({ name, evidence, ...frameworkDisplay(state) }));
  return {
    problems: items.filter((item) => item.tone !== "ready"),
    healthy: items.filter((item) => item.tone === "ready"),
  };
}

const errnoNames: Record<number, [string, string]> = {
  1: ["not permitted", "EPERM"],
  2: ["not found", "ENOENT"],
  5: ["I/O error", "EIO"],
  13: ["permission denied", "EACCES"],
  16: ["busy", "EBUSY"],
  17: ["already exists", "EEXIST"],
  18: ["cross-device link", "EXDEV"],
  20: ["not a folder", "ENOTDIR"],
  21: ["is a folder", "EISDIR"],
  28: ["no space left", "ENOSPC"],
  30: ["read-only", "EROFS"],
  36: ["name too long", "ENAMETOOLONG"],
  39: ["folder not empty", "ENOTEMPTY"],
};

const errnoLabel = (errno: number) => (errnoNames[errno] ? `${errnoNames[errno][0]} (${errnoNames[errno][1]})` : `errno ${errno}`);

function failureList({ failures, dropped }: SessionReport["failures"]) {
  const items: ReportFailure[] = failures.map(({ path, operation, errno, rule, count }) => ({
    key: `${path}:${operation}:${errno}`,
    ...splitPath(path),
    operation,
    errnoLabel: errnoLabel(errno),
    ruleLabel: rule === "undeclared" ? "no write rule for this path" : rule,
    count: count > 1 ? count : null,
  }));
  return { items, dropped };
}

// The seen time only moves forward: opening an older report never lowers it.
export const laterSeenTime = (seenSavedAt: number | null, savedAt: number): number =>
  Math.max(typeof seenSavedAt === "number" && Number.isFinite(seenSavedAt) ? seenSavedAt : savedAt, savedAt);

export function readReportSeen(storage: Pick<StoragePort, "getItem">): number | null {
  try {
    const value = JSON.parse(storage.getItem(reportSeenKey) || "null");
    return typeof value === "number" && Number.isFinite(value) ? value : null;
  } catch {
    return null;
  }
}

export function markReportSeen(storage: Pick<StoragePort, "getItem" | "setItem">, seenOnOpen: number): number {
  const seenAt = laterSeenTime(readReportSeen(storage), seenOnOpen);
  try {
    storage.setItem(reportSeenKey, JSON.stringify(seenAt));
  } catch {
    /* Seen state stays in memory when webview storage is unavailable. */
  }
  return seenAt;
}

export function parseSessionReport(reportJson: string | undefined): SessionReport | null {
  if (!reportJson) return null;
  try {
    return JSON.parse(reportJson) as SessionReport;
  } catch {
    return null;
  }
}

export function sessionReportPresentation(
  report: SessionReport,
  session: { present: boolean; reportSavedAt?: number; currentPolicyVersion?: number },
  { seenSavedAt = null, seenSessionId = null }: { seenSavedAt?: number | null; seenSessionId?: string | null } = {},
): SessionReportPresentation {
  const problems = reportProblems(report);
  const summary = summarize(report, problems);
  const savedAt = session.reportSavedAt;
  const saved = typeof savedAt === "number" && Number.isFinite(savedAt) && savedAt > 0;
  const seen = saved
    ? typeof seenSavedAt === "number" && Number.isFinite(seenSavedAt) && seenSavedAt >= savedAt
    : Boolean(report.session_id) && seenSessionId === report.session_id;
  const header = buildReportContext(report, session);
  const logs = (report.logs ?? []).map(logView);
  return {
    alert: sessionAlert(problems, seen),
    seenSavedAtOnOpen: saved ? laterSeenTime(seenSavedAt, savedAt) : null,
    header,
    summary,
    status: sessionStatus(report),
    redmod: redmodLine(report.redmod),
    workers: (report.worker_attempts ?? []).map(workerView),
    logs: { items: [...logs].sort((a, b) => logRank(a) - logRank(b)), emptyCount: logs.filter((log) => log.empty).length },
    frameworks: frameworkGroups(report.frameworks),
    failures: failureList(report.failures),
  };
}

export async function exportSessionReport(
  transport: DesktopTransport,
  gameId: GameId,
  sessionId: string,
): Promise<boolean> {
  const path = await transport.dialogs.save({
    defaultPath: `lgmod-session-${sessionId}.json`,
    filters: [{ name: "JSON report", extensions: ["json"] }],
  });
  if (!path) return false;
  await transport.invoke("export_session_report", { gameId, path });
  return true;
}
