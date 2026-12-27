import { useEffect, useId, useRef, useState, type FormEvent } from "react";
import { createPortal } from "react-dom";
import {
  createMinecraftInstance,
  emptyInstanceDraft,
  forgeSupportPage,
  instanceDraftProblem,
  loaderChoices,
  loaderName,
  loadLoaderVersions,
  loadMinecraftVersions,
  openForgeSupportPage,
  selectableVersions,
  type InstanceDraft,
  type LoaderId,
} from "./minecraft-instances.ts";
import type { DesktopTransport, MinecraftInstance, MinecraftLoaderVersion, MinecraftVersion } from "./transport.ts";

/** Name, Minecraft version and loader; shared by creation and settings. */
export function InstanceFields({ draft, onChange, disabled, transport, autoFocus = false }: {
  draft: InstanceDraft; onChange: (draft: InstanceDraft) => void; disabled: boolean; transport: DesktopTransport; autoFocus?: boolean;
}) {
  const [versions, setVersions] = useState<MinecraftVersion[] | null>(null);
  const [versionNotice, setVersionNotice] = useState("");
  const [showAll, setShowAll] = useState(false);
  const [loaderVersions, setLoaderVersions] = useState<MinecraftLoaderVersion[] | null>(null);
  const [loaderNotice, setLoaderNotice] = useState("");
  const showAllId = useId();

  useEffect(() => {
    let stale = false;
    loadMinecraftVersions(transport)
      .then((list) => {
        if (stale) return;
        setVersions(list.versions);
        setVersionNotice(list.refreshError ? "Mojang can’t be reached. This is the last saved version list." : "");
      })
      .catch((failure) => {
        if (stale) return;
        setVersions([]);
        setVersionNotice(`Version list unavailable. Type the version instead. ${String(failure)}`);
      });
    return () => { stale = true; };
  }, [transport]);

  useEffect(() => {
    let stale = false;
    setLoaderVersions(null); setLoaderNotice("");
    loadLoaderVersions(transport, draft.loader, draft.minecraftVersion)
      .then((list) => { if (!stale) setLoaderVersions(list); })
      .catch((failure) => { if (!stale) setLoaderNotice(`Loader versions unavailable. Type the version instead. ${String(failure)}`); });
    return () => { stale = true; };
  }, [transport, draft.loader, draft.minecraftVersion]);

  const listed = versions ? selectableVersions(versions, showAll, draft.minecraftVersion) : draft.minecraftVersion ? [draft.minecraftVersion] : [];
  const loaderOptions = loaderVersions?.map((item) => item.version) ?? [];
  if (draft.loaderVersion && !loaderOptions.includes(draft.loaderVersion)) loaderOptions.unshift(draft.loaderVersion);

  return <>
    <label className="field"><span>Name</span><input value={draft.name} maxLength={120} disabled={disabled} autoFocus={autoFocus} onChange={(event) => onChange({ ...draft, name: event.target.value })} /></label>
    <label className="field"><span>Minecraft version</span>
      {versions && !versions.length
        ? <input value={draft.minecraftVersion} placeholder="1.21.1" disabled={disabled} onChange={(event) => onChange({ ...draft, minecraftVersion: event.target.value })} />
        : <select value={draft.minecraftVersion} disabled={disabled || !versions} onChange={(event) => onChange({ ...draft, minecraftVersion: event.target.value })}>
          <option value="" disabled>{versions ? "Choose a version" : "Loading versions…"}</option>
          {listed.map((id) => <option key={id}>{id}</option>)}
        </select>}
    </label>
    {!!versions?.length && <label className="mc-check" htmlFor={showAllId}><input id={showAllId} type="checkbox" checked={showAll} disabled={disabled} onChange={(event) => setShowAll(event.target.checked)} />Show snapshots and old versions</label>}
    {versionNotice && <p className="muted" role="status">{versionNotice}</p>}
    <div className="mc-form-pair">
      <label className="field"><span>Mod loader</span>
        <select value={draft.loader} disabled={disabled} onChange={(event) => onChange({ ...draft, loader: event.target.value as LoaderId, loaderVersion: "" })}>
          {loaderChoices.map((choice) => <option key={choice.id} value={choice.id}>{choice.label}</option>)}
        </select>
      </label>
      {draft.loader !== "vanilla" && <label className="field"><span>{loaderName(draft.loader)} version</span>
        {loaderVersions?.length
          ? <select value={draft.loaderVersion} disabled={disabled} onChange={(event) => onChange({ ...draft, loaderVersion: event.target.value })}>
            <option value="" disabled>Choose a version</option>
            {loaderOptions.map((version) => <option key={version} value={version}>{version}{loaderVersions.find((item) => item.version === version)?.stable === false ? " (beta)" : ""}</option>)}
          </select>
          : <input value={draft.loaderVersion} placeholder="Exact version" disabled={disabled} onChange={(event) => onChange({ ...draft, loaderVersion: event.target.value })} />}
      </label>}
    </div>
    {draft.loader === "forge" && <p className="muted">Ads on Forge’s download page pay for its development, and LGMod skips that page. Please consider <a href={forgeSupportPage} onClick={(event) => { event.preventDefault(); setLoaderNotice(""); openForgeSupportPage(transport).catch((failure) => setLoaderNotice(String(failure))); }}>supporting Forge on Patreon</a>.</p>}
    {loaderVersions && !loaderVersions.length && <p className="muted" role="status">{loaderName(draft.loader)} lists no versions for Minecraft {draft.minecraftVersion}.</p>}
    {loaderNotice && <p className="muted" role="status">{loaderNotice}</p>}
  </>;
}

export function NewInstanceDialog({ transport, onCancel, onCreated }: {
  transport: DesktopTransport; onCancel: () => void; onCreated: (instance: MinecraftInstance) => void;
}) {
  const [draft, setDraft] = useState(emptyInstanceDraft);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const dialog = useRef<HTMLFormElement>(null);
  const dismiss = useRef(() => {});
  dismiss.current = () => { if (!busy) onCancel(); };
  useEffect(() => {
    const opener = document.activeElement;
    const keyboard = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); dismiss.current(); return; }
      if (event.key !== "Tab") return;
      const items = Array.from(dialog.current!.querySelectorAll<HTMLElement>("input:not(:disabled),select:not(:disabled),button:not(:disabled)"));
      const first = items[0], last = items.at(-1);
      if (!first || !dialog.current!.contains(document.activeElement) || document.activeElement === (event.shiftKey ? first : last)) {
        event.preventDefault(); (event.shiftKey ? last : first)?.focus();
      }
    };
    document.addEventListener("keydown", keyboard, true);
    return () => {
      document.removeEventListener("keydown", keyboard, true);
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
    };
  }, []);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (busy || problem) return;
    setBusy(true); setError("");
    try { onCreated(await createMinecraftInstance(transport, draft)); }
    catch (failure) { setError(String(failure)); setBusy(false); }
  };
  const problem = instanceDraftProblem(draft);
  return createPortal(<div className="modal-backdrop">
    <form ref={dialog} className="dialog mc-new-instance" role="dialog" aria-modal="true" aria-labelledby="new-instance-title" aria-busy={busy} onSubmit={(event) => void submit(event)}>
      <h2 id="new-instance-title">New instance</h2>
      <InstanceFields draft={draft} onChange={setDraft} disabled={busy} transport={transport} autoFocus />
      {error && <p className="error-text" role="alert">{error}</p>}
      <footer className="drawer-foot"><span className="spacer" /><button type="button" className="button ghost" disabled={busy} onClick={onCancel}>Cancel</button><button type="submit" className="button primary" disabled={busy || !!problem} data-tooltip={problem ?? undefined}>{busy ? "Creating…" : "Create"}</button></footer>
    </form>
  </div>, document.body);
}
