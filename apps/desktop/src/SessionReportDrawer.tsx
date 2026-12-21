import {useState, type ReactNode} from "react";
import type {ReportFramework, SessionLog, SessionReportPresentation, SessionWorker} from "./presentation.mjs";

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

// Filesystem worker section (#8): a regular exit is one collapsed line, anything else is an expanded problem.
function WorkersSection({workers}: {workers: SessionWorker[]}) {
  if (!workers.length) return null;
  return <section className="report-workers" aria-label="Filesystem worker">{workers.map((worker, index) => {
    const {workerPid, supervisorPid, lastPhase, shutdownReason} = worker.details;
    return <details key={index} className={`report-worker${worker.regular ? "" : " problem"}`} open={!worker.regular}>
      <summary><i className={`tone-dot ${worker.regular ? "ready" : "error"}`} /><span>{worker.summary}</span></summary>
      <dl>
        <dt>Worker PID</dt><dd>{workerPid ?? "not recorded"}</dd>
        <dt>Supervisor PID</dt><dd>{supervisorPid ?? "not recorded"}</dd>
        {lastPhase && <><dt>Last startup phase</dt><dd>{lastPhase}</dd></>}
        {shutdownReason && <><dt>Shutdown reason</dt><dd>{shutdownReason}</dd></>}
      </dl>
    </details>;
  })}</section>;
}

const logLabel = (log: SessionLog) => log.hasErrors ? "has errors" : log.empty ? "empty" : `${log.lines} ${log.lines === 1 ? "line" : "lines"}`;

// Logs section (#8): one heading, error logs first, empty logs behind a toggle.
function LogsSection({logs}: {logs: SessionReportPresentation["logs"]}) {
  const [showEmpty, setShowEmpty] = useState(false);
  if (!logs.items.length) return null;
  const visible = showEmpty ? logs.items : logs.items.filter(log => !log.empty);
  return <section className="report-logs">
    <h3>Logs ({logs.items.length})</h3>
    {visible.map(log => <details key={log.path} className="report-log">
      <summary><span className="report-log-name"><strong>{log.name}</strong>{log.folder && <small>{log.folder}</small>}</span><span className={`report-log-label${log.hasErrors ? " error" : ""}`}>{logLabel(log)}</span></summary>
      <pre className="report-log-text">{log.empty ? "No log content was written." : log.text}</pre>
    </details>)}
    {logs.emptyCount > 0 && <button className="button small ghost" aria-pressed={showEmpty} onClick={() => setShowEmpty(value => !value)}>{showEmpty ? "Hide empty logs" : `Show empty logs (${logs.emptyCount})`}</button>}
  </section>;
}

// Footer (#8): saving is the primary action; the raw export preview is a secondary toggle.
function ReportFooter({report, reportPath, onSave}: {report: SessionReport; reportPath: string; onSave: () => void}) {
  const [preview, setPreview] = useState(false);
  return <>
    {preview && <div className="report-export"><small className="muted">Diagnostic export preview. Review paths and logs before sharing.</small><pre>{JSON.stringify(report, null, 2)}</pre></div>}
    <footer className="drawer-foot"><span className="mono muted" data-tooltip={reportPath}>Retained locally</span><span className="spacer" />
      <button className="button small ghost" aria-expanded={preview} onClick={() => setPreview(value => !value)}>{preview ? "Hide JSON preview" : "Preview JSON"}</button>
      <button className="button small" onClick={onSave}>Save report as JSON</button>
    </footer>
  </>;
}

export function SessionReportDrawer({view, report, reportPath, onClose, onSave}: {
  view: SessionReportPresentation; report: SessionReport; reportPath: string; onClose: () => void; onSave: () => void;
}) {
  return <aside className="drawer report" aria-labelledby="report-title">
    <ReportTop view={view} onClose={onClose} />
    <FrameworksSection frameworks={view.frameworks} />
    <FailuresSection failures={view.failures} />
    <WorkersSection workers={view.workers} />
    <LogsSection logs={view.logs} />
    <ReportFooter report={report} reportPath={reportPath} onSave={onSave} />
  </aside>;
}
