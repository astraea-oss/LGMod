import type {ReactNode} from "react";
import type {ReportFramework, SessionReportPresentation} from "./presentation.mjs";

export type SessionReport = {
  crash?: {path: string; reason: string; written_at: number} | null;
  graceful_shutdown?: boolean;
  policy_version?: number;
  session_id: string; summary: string; game_started: boolean; projection_visible: boolean; cleanup: string;
  exit_status?: "clean" | "abnormal" | "unknown" | null;
  worker_attempts?: {state: string; detail: string; record: {intent: {attempt_id: string; role: string}; worker: {pid: number} | null; supervisor: {pid: number} | null; ready_ms: number | null; ended_ms: number | null; shutdown_reason: string | null; progress: {phase: string; path: string} | null}}[];
  frameworks: {name: string; owner: string; state: string; evidence: string}[];
  failures: {failures: {path: string; operation: string; errno: number; rule: string; owner: string; count: number}[]; dropped: number};
  logs: {path: string; text: string}[];
  redmod?: {phase: string; cache_reused: boolean; deployment_only?: boolean; identity?: {order: string[]}};
};

function Icon({children}: {children: ReactNode}) {
  return <svg className="icon" width={16} height={16} viewBox="0 0 24 24" aria-hidden="true">{children}</svg>;
}
const CloseIcon = () => <Icon><path d="M6.5 6.5l11 11M17.5 6.5l-11 11" /></Icon>;

const statusText = {confirmed: "confirmed", failed: "failed", unconfirmed: "not confirmed"} as const;

// Header, summary and status come only from the view model (#6).
function ReportTop({view, onClose}: {view: SessionReportPresentation; onClose: () => void}) {
  const {header, summary, status, redmod} = view;
  return <>
    <header className="drawer-head">
      <div><h2 id="report-title">{header.label}</h2><small className="muted">{header.savedAt}</small></div>
      <button className="button icon ghost" onClick={onClose} aria-label="Close"><CloseIcon /></button>
    </header>
    <div className="report-context">{header.policyMismatch && <span>{header.policyMismatch}</span>}<span>{header.note}</span></div>
    <div className={`note ${summary.tone}`}><strong>{summary.title}</strong>{summary.detail && <span>{summary.detail}</span>}{summary.next && <span>{summary.next}</span>}</div>
    <ul className="report-status" aria-label="Session status">{status.map(item => <li key={item.id} className={item.state}><i className={`tone-dot ${item.state === "confirmed" ? "ready" : item.state === "failed" ? "error" : ""}`} /><strong>{item.label}</strong><small>{statusText[item.state]}</small></li>)}</ul>
    {redmod && <p className="muted">{redmod}</p>}
  </>;
}

// Frameworks section (#7): problems first with full evidence, healthy collapsed.
function FrameworkRow({framework}: {framework: ReportFramework}) {
  return <div><i className={`tone-dot ${framework.tone}`} /><strong>{framework.name}</strong><small>{framework.label}</small>{framework.tone !== "ready" && framework.evidence && <p>{framework.evidence}</p>}</div>;
}
function FrameworksSection({frameworks: {problems, healthy}}: {frameworks: SessionReportPresentation["frameworks"]}) {
  if (!problems.length && !healthy.length) return null;
  return <div className="framework-list">
    {problems.map(framework => <FrameworkRow key={framework.name} framework={framework} />)}
    {healthy.length > 0 && <details className="framework-healthy"><summary><i className="tone-dot ready" />{healthy.length} loaded normally</summary>{healthy.map(framework => <FrameworkRow key={framework.name} framework={framework} />)}</details>}
  </div>;
}

// Failed filesystem operations section (#7).
function FailuresSection({failures: {items, dropped}}: {failures: SessionReportPresentation["failures"]}) {
  return <>
    {items.length > 0 && <details open><summary>Failed filesystem operations ({items.length})</summary><ul className="failure-list">{items.map(failure => <li key={failure.key}>
      <strong>{failure.name}</strong>{failure.folder && <small className="mono">{failure.folder}</small>}
      <span>{failure.operation} · {failure.errnoLabel} · {failure.ruleLabel}{failure.count !== null && <b> · {failure.count}×</b>}</span>
    </li>)}</ul></details>}
    {dropped > 0 && <p className="muted">{dropped} additional diagnostic events omitted by the retention limit.</p>}
  </>;
}

// Filesystem worker section, reworked by #8.
function WorkersSection({report}: {report: SessionReport}) {
  if (!report.worker_attempts?.length) return null;
  return <details open><summary>Filesystem worker lifetimes</summary>{report.worker_attempts.map(attempt => <section key={attempt.record.intent.attempt_id}>
    <strong>{attempt.record.intent.role} · {attempt.state.replaceAll("_", " ")}</strong><p>{attempt.detail}</p>
    <small className="muted">Worker PID {attempt.record.worker?.pid ?? "not recorded"} · Supervisor PID {attempt.record.supervisor?.pid ?? "not recorded"}{attempt.record.progress ? ` · Last startup phase: ${attempt.record.progress.phase}` : ""}</small>
    {attempt.record.shutdown_reason && <p className="muted">Requested shutdown: {attempt.record.shutdown_reason}</p>}
  </section>)}</details>;
}

// Logs section, reworked by #8.
function LogsSection({report}: {report: SessionReport}) {
  return <>{report.logs.map((log) => <details key={log.path}><summary>{log.path} {log.text ? "" : "(empty)"}</summary><pre>{log.text || "No log content was written."}</pre></details>)}</>;
}

// Export preview and footer, reworked by #8.
function ReportFooter({report, reportPath, onSave}: {report: SessionReport; reportPath: string; onSave: () => void}) {
  return <>
    <details><summary>Preview diagnostic export (review paths and logs before sharing)</summary><pre>{JSON.stringify(report, null, 2)}</pre></details>
    <footer className="drawer-foot"><span className="mono muted" data-tooltip={reportPath}>Retained locally</span><span className="spacer" /><button className="button small" onClick={onSave}>Save report as JSON</button></footer>
  </>;
}

export function SessionReportDrawer({view, report, reportPath, onClose, onSave}: {
  view: SessionReportPresentation; report: SessionReport; reportPath: string; onClose: () => void; onSave: () => void;
}) {
  return <aside className="drawer report" aria-labelledby="report-title">
    <ReportTop view={view} onClose={onClose} />
    <FrameworksSection frameworks={view.frameworks} />
    <FailuresSection failures={view.failures} />
    <WorkersSection report={report} />
    <LogsSection report={report} />
    <ReportFooter report={report} reportPath={reportPath} onSave={onSave} />
  </aside>;
}
