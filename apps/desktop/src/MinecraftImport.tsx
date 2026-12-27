import { useCallback, useEffect, useRef, useState } from "react";
import { instanceOwner } from "./minecraft.ts";
import { adoptionChoices, adoptMinecraftInstance, importMinecraftModpack } from "./minecraft-import.ts";
import { loaderChoices } from "./minecraft-instances.ts";
import { launchProgress } from "./minecraft-launch.ts";
import { cancelOperation, type OperationCallbacks } from "./operations.ts";
import { Modal } from "./Modal";
import type { DesktopTransport, GameId, MinecraftInstance, MinecraftModpack, OperationSummary } from "./transport.ts";

type Created = { gameId: GameId; message: string };

/** One operation that ends with a new instance. */
function useCreation(transport: DesktopTransport, onCreated: (created: Created) => void, onCancel: () => void) {
  const [operation, setOperation] = useState<OperationSummary | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const stopped = useRef(false);
  useEffect(() => { stopped.current = false; return () => { stopped.current = true; }; }, []);
  const run = async (work: (callbacks: OperationCallbacks) => Promise<Created | null>) => {
    setBusy(true); setError("");
    try {
      const created = await work({ onUpdate: setOperation, isStopped: () => stopped.current });
      if (stopped.current) return;
      if (created) onCreated(created); else onCancel();
    } catch (failure) { if (!stopped.current) setError(failure instanceof Error ? failure.message : String(failure)); }
    finally { if (!stopped.current) { setBusy(false); setOperation(null); } }
  };
  /** Closes the dialog, or cancels the work and waits for its end. */
  const dismiss = () => {
    if (!busy) onCancel();
    else if (operation && !operation.cancelRequested) cancelOperation(transport, operation.id).then(setOperation, failure => setError(String(failure)));
  };
  return { operation, busy, error, run, dismiss };
}

function Progress({ operation }: { operation: OperationSummary | null }) {
  const percent = operation && launchProgress(operation);
  return <div className="import-progress" role="status"><span>{operation?.message || "Starting…"}</span>
    {percent !== null && <div className="progress" role="progressbar" aria-label={operation?.message} aria-valuemin={0} aria-valuemax={100} aria-valuenow={percent}><i style={{ width: `${percent}%` }} /></div>}
  </div>;
}

function Actions({ label, busy, ready, cancelling, onDismiss }: { label: string; busy: boolean; ready: boolean; cancelling: boolean; onDismiss: () => void }) {
  return <footer className="drawer-foot"><span className="spacer" />
    <button type="button" className="button ghost" disabled={cancelling} onClick={onDismiss}>{cancelling ? "Cancelling…" : "Cancel"}</button>
    <button type="submit" className="button primary" disabled={busy || !ready}>{busy ? "Working…" : label}</button>
  </footer>;
}

export function AdoptDialog({ instance, instancesDirectory, transport, onCancel, onAdopted }: {
  instance: MinecraftInstance; instancesDirectory: string; transport: DesktopTransport; onCancel: () => void; onAdopted: (created: Created) => void;
}) {
  const [move, setMove] = useState(false);
  const creation = useCreation(transport, onAdopted, onCancel);
  return <Modal title={`Adopt “${instance.name}”`} titleId="adopt-title" className="mc-new-instance" busy={creation.busy} onDismiss={creation.dismiss}
    onSubmit={() => void creation.run(callbacks => adoptMinecraftInstance(transport, instance, instancesDirectory, move, callbacks))}>
    <p className="muted">LGMod makes this its own instance, with its worlds, settings and LGMod mods. You no longer need {instanceOwner(instance)} for it.</p>
    <fieldset className="mc-choice" disabled={creation.busy}><legend>What happens to the original</legend>
      {adoptionChoices(instance).map(choice => <label key={choice.label}><input type="radio" name="adopt-mode" checked={move === choice.move} onChange={() => setMove(choice.move)} /><span><strong>{choice.label}</strong><small>{choice.detail}</small></span></label>)}
    </fieldset>
    {creation.busy && <Progress operation={creation.operation} />}
    {creation.error && <p className="error-text" role="alert">{creation.error}</p>}
    <Actions label={move ? "Move to LGMod" : "Copy to LGMod"} busy={creation.busy} ready cancelling={!!creation.operation?.cancelRequested} onDismiss={creation.dismiss} />
  </Modal>;
}

export function ImportModpackDialog({ path, transport, onCancel, onImported }: {
  path: string; transport: DesktopTransport; onCancel: () => void; onImported: (created: Created) => void;
}) {
  const [pack, setPack] = useState<MinecraftModpack | null>(null);
  const [name, setName] = useState("");
  const [skipped, setSkipped] = useState<string[]>([]);
  const [problem, setProblem] = useState("");
  const creation = useCreation(transport, onImported, onCancel);
  const load = useCallback(() => {
    let current = true;
    setPack(null); setProblem("");
    transport.invoke("preview_minecraft_modpack", { path }).then(
      next => { if (current) { setPack(next); setName(next.name); setSkipped([]); } },
      failure => { if (current) setProblem(String(failure)); },
    );
    return () => { current = false; };
  }, [path, transport]);
  useEffect(load, [load]);
  const loader = pack && loaderChoices.find(choice => choice.id === pack.loader)?.label;
  return <Modal title="Import modpack" titleId="modpack-title" className="mc-new-instance" busy={creation.busy} onDismiss={creation.dismiss}
    onSubmit={() => { if (pack) void creation.run(callbacks => importMinecraftModpack(transport, { path, name, skipFiles: skipped }, callbacks)); }}>
    {!pack && !problem && <p className="muted" role="status">Reading the modpack…</p>}
    {problem && <p className="error-text" role="alert">{problem}</p>}
    {pack && <>
      <p><strong>{pack.name}</strong> {pack.version}<br /><span className="muted">Minecraft {pack.minecraftVersion} · {loader ?? pack.loader}{pack.loaderVersion && ` ${pack.loaderVersion}`} · {pack.fileCount} {pack.fileCount === 1 ? "file" : "files"}</span></p>
      <label className="field"><span>Instance name</span><input value={name} maxLength={120} disabled={creation.busy} onChange={event => setName(event.target.value)} /></label>
      {!!pack.optionalFiles.length && <fieldset className="mc-choice" disabled={creation.busy}><legend>Optional files</legend>
        {pack.optionalFiles.map(file => <label key={file}><input type="checkbox" checked={!skipped.includes(file)} onChange={event => setSkipped(event.target.checked ? skipped.filter(item => item !== file) : [...skipped, file])} /><span>{file}</span></label>)}
      </fieldset>}
      {pack.notes.map(note => <p className="muted" key={note}>{note}</p>)}
    </>}
    {creation.busy && <Progress operation={creation.operation} />}
    {creation.error && <p className="error-text" role="alert">{creation.error}</p>}
    <Actions label="Import" busy={creation.busy} ready={!!pack && !!name.trim()} cancelling={!!creation.operation?.cancelRequested} onDismiss={creation.dismiss} />
  </Modal>;
}
