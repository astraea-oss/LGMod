import { useCallback, useEffect, useRef, useState } from "react";
import { Help } from "./Help";
import { downloadJavaRuntime, downloadableJavaMajors, javaChoices, javaResolutionLabel, javaRuntimeLabel } from "./java-runtimes.ts";
import { cancelOperation, isOperationActive, watchOperation } from "./operations.ts";
import type { DesktopTransport, JavaResolution, JavaSnapshot, OperationSummary } from "./transport.ts";

/** Settings card: every detected runtime, and downloads of managed ones. */
export function JavaRuntimesCard({ transport }: { transport: DesktopTransport }) {
  const [snapshot, setSnapshot] = useState<JavaSnapshot | null>(null);
  const [downloads, setDownloads] = useState<Record<string, OperationSummary>>({});
  const [starting, setStarting] = useState<number | null>(null);
  const [error, setError] = useState("");
  const stopped = useRef(false);
  const watched = useRef(new Set<string>());

  const reload = useCallback(async () => {
    try {
      const next = await transport.invoke("java_runtimes");
      if (stopped.current) return;
      setSnapshot(next);
      for (const operation of next.downloads) {
        if (watched.current.has(operation.id)) continue;
        watched.current.add(operation.id);
        void watchOperation(transport, operation, callbacks()).then(finished, failed);
      }
    } catch (cause) { failed(cause); }
  }, [transport]);

  const failed = (cause: unknown) => { if (!stopped.current) setError(String(cause)); };
  const callbacks = () => ({
    isStopped: () => stopped.current,
    onUpdate: (operation: OperationSummary) => {
      watched.current.add(operation.id);
      setStarting(null);
      setDownloads(current => ({ ...current, [operation.id]: operation }));
    },
  });
  const finished = (operation: OperationSummary | null) => {
    if (!operation || stopped.current) return;
    if (operation.state === "failed") setError(operation.error || operation.message);
    void reload();
  };

  useEffect(() => {
    stopped.current = false;
    watched.current.clear();
    void reload();
    return () => { stopped.current = true; };
  }, [reload]);

  const download = async (major: number) => {
    setError(""); setStarting(major);
    try { finished(await downloadJavaRuntime(transport, major, callbacks())); }
    catch (cause) { failed(cause); }
    finally { if (!stopped.current) setStarting(null); }
  };

  const active = Object.values(downloads).filter(isOperationActive);
  return <section className="card"><div className="card-head"><strong>Java runtimes</strong></div>
    <Help about="How LGMod chooses Java">LGMod picks the Java that each Minecraft version needs. A runtime it downloads is used before one from your system.</Help>
    {snapshot?.runtimes.map(runtime => <div className="setting-row" key={runtime.executable}><div><strong>{javaRuntimeLabel(runtime)}</strong><small>{runtime.executable}{runtime.architecture !== snapshot.architecture ? ` · ${runtime.architecture} build, not usable here` : ""}</small></div></div>)}
    {snapshot && snapshot.runtimes.length === 0 && <p className="muted">No Java found on this system.</p>}
    {active.map(operation => <div className="import-progress" key={operation.id}><span>{operation.message}</span>
      <button className="button small" disabled={operation.cancelRequested} onClick={() => void cancelOperation(transport, operation.id).catch(failed)}>{operation.cancelRequested ? "Cancelling…" : "Cancel"}</button>
      <div className="progress" role="progressbar" aria-label={operation.message} aria-valuemin={0} aria-valuemax={operation.totalUnits || 1} aria-valuenow={operation.completedUnits}><i style={{ width: `${operation.totalUnits ? operation.completedUnits / operation.totalUnits * 100 : 0}%` }} /></div>
    </div>)}
    {snapshot && <div className="field-row">{downloadableJavaMajors(snapshot).map(major => <button className="button small" key={major} disabled={starting !== null} onClick={() => void download(major)}>Download Java {major}</button>)}</div>}
    {error && <p className="error-text" role="alert">{error}</p>}
  </section>;
}

/** Java selection for one instance. The caller owns and saves the value: an
 * empty string is automatic, anything else a path. */
export function JavaRuntimePicker({ transport, minecraftVersion, value, disabled = false, onChange }: {
  transport: DesktopTransport;
  minecraftVersion: string;
  value: string;
  disabled?: boolean;
  onChange: (path: string) => void;
}) {
  const [runtimes, setRuntimes] = useState<JavaSnapshot["runtimes"]>([]);
  const [resolution, setResolution] = useState<JavaResolution | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    let current = true;
    transport.invoke("java_runtimes").then(next => { if (current) setRuntimes(next.runtimes); }, () => undefined);
    return () => { current = false; };
  }, [transport]);
  useEffect(() => {
    let current = true;
    setResolution(null); setError("");
    transport.invoke("resolve_java_runtime", { minecraftVersion, javaOverride: value })
      .then(next => { if (current) setResolution(next); }, cause => { if (current) setError(String(cause)); });
    return () => { current = false; };
  }, [transport, minecraftVersion, value]);

  const browse = async () => {
    const path = await transport.dialogs.open({ title: "Choose a Java executable" });
    if (typeof path === "string") onChange(path);
  };
  return <div className="field">
    <span>Java</span>
    <div className="field-row">
      <select aria-label="Java" value={value} disabled={disabled} onChange={event => onChange(event.target.value)}>{javaChoices(runtimes, value).map(choice => <option key={choice.value} value={choice.value}>{choice.label}</option>)}</select>
      <button className="button small" type="button" disabled={disabled} onClick={() => void browse()}>Choose file…</button>
    </div>
    {resolution && <p className="muted">{javaResolutionLabel(resolution)}</p>}
    {resolution?.warnings.map(warning => <p className="warn-text" key={warning}>{warning}</p>)}
    {error && <p className="error-text" role="alert">{error}</p>}
  </div>;
}
