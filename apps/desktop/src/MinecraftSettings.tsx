import { useState, type FormEvent } from "react";
import { InstanceFields } from "./MinecraftInstanceForm";
import { instanceOwner, type MinecraftInstance } from "./minecraft.ts";
import {
  instanceDraft,
  instanceDraftProblem,
  memoryRange,
  runtimeDraft,
  runtimeSettingsFrom,
  saveRuntimeSettings,
  updateMinecraftInstance,
} from "./minecraft-instances.ts";
import type { DesktopTransport, MinecraftRuntimeSettings } from "./transport.ts";

type Shared = { instance: MinecraftInstance; locked: boolean; transport: DesktopTransport; onSaved: () => Promise<unknown> };

export function MinecraftSettings({ settings, systemMemoryMb, instancesDirectory, ...shared }: Shared & {
  settings: MinecraftRuntimeSettings | undefined; systemMemoryMb: number | null; instancesDirectory: string;
}) {
  const { instance } = shared;
  // Remounting on a saved change drops the draft it replaced.
  return <section id="mc-settings" role="tabpanel" aria-label="Instance settings" className="mc-workspace-panel mc-settings">
    {instance.capabilities.canEditMetadata && <MetadataForm key={JSON.stringify(instanceDraft(instance))} {...shared} />}
    {settings
      ? <RuntimeForm key={JSON.stringify(settings)} {...shared} settings={settings} systemMemoryMb={systemMemoryMb} instancesDirectory={instancesDirectory} />
      : <div className="empty mc-empty" role="status">Reading settings…</div>}
  </section>;
}

function useSave(onSaved: Shared["onSaved"]) {
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const save = (work: () => Promise<unknown>) => async (event: FormEvent) => {
    event.preventDefault();
    if (saving) return;
    setSaving(true); setError("");
    try { await work(); await onSaved(); }
    catch (failure) { setError(failure instanceof Error ? failure.message : String(failure)); }
    finally { setSaving(false); }
  };
  return { saving, error, save };
}

function MetadataForm({ instance, locked, transport, onSaved }: Shared) {
  const saved = instanceDraft(instance);
  const [draft, setDraft] = useState(saved);
  const { saving, error, save } = useSave(onSaved);
  const problem = instanceDraftProblem(draft);
  const changed = JSON.stringify(draft) !== JSON.stringify(saved);
  return <form className="mc-settings-form" aria-labelledby="mc-instance-heading" onSubmit={(event) => void save(() => updateMinecraftInstance(transport, instance.gameId, draft))(event)}>
    <h2 id="mc-instance-heading">Instance</h2>
    <InstanceFields draft={draft} onChange={setDraft} disabled={locked || saving} transport={transport} />
    {error && <p className="error-text" role="alert">{error}</p>}
    <div className="row"><button type="submit" className="button" disabled={locked || saving || !changed || !!problem} data-tooltip={problem ?? undefined}>{saving ? "Saving…" : "Save instance"}</button></div>
  </form>;
}

function RuntimeForm({ instance, locked, transport, onSaved, settings, systemMemoryMb, instancesDirectory }: Shared & {
  settings: MinecraftRuntimeSettings; systemMemoryMb: number | null; instancesDirectory: string;
}) {
  const saved = runtimeDraft(settings);
  const [draft, setDraft] = useState(saved);
  const [pickError, setPickError] = useState("");
  const { saving, error, save } = useSave(onSaved);
  const disabled = locked || saving;
  const changed = JSON.stringify(draft) !== JSON.stringify(saved);
  const owner = instanceOwner(instance);
  const browse = async () => {
    setPickError("");
    try {
      const path = await transport.dialogs.open({ multiple: false, directory: false, title: "Choose a java executable" });
      if (typeof path === "string") setDraft((current) => ({ ...current, javaPath: path }));
    } catch (failure) { setPickError(String(failure)); }
  };
  const memory = (key: "minMemoryMb" | "maxMemoryMb", label: string) => {
    const value = draft[key], range = memoryRange(systemMemoryMb, value ?? settings[key]);
    const usual = key === "maxMemoryMb" ? Math.min(4096, range.max) : 1024;
    return <div className="mc-memory">
      <label className="mc-check"><input type="checkbox" checked={value === null} disabled={disabled} onChange={(event) => setDraft({ ...draft, [key]: event.target.checked ? null : settings[key] ?? usual })} />Automatic</label>
      <label className="field"><span>{label}</span><input type="range" {...range} value={value ?? usual} disabled={disabled || value === null} aria-valuetext={value === null ? "Automatic" : `${value} MB`} onChange={(event) => setDraft({ ...draft, [key]: Number(event.target.value) })} /></label>
      <output>{value === null ? "Automatic" : `${value} MB`}</output>
    </div>;
  };
  return <form className="mc-settings-form" aria-labelledby="mc-runtime-heading" onSubmit={(event) => void save(() => saveRuntimeSettings(transport, instance.gameId, instancesDirectory, runtimeSettingsFrom(draft)))(event)}>
    <h2 id="mc-runtime-heading">Java and window</h2>
    {instance.origin !== "native" && <p className="muted">These settings are stored in LGMod. {owner}’s own files stay unchanged, and launches through {owner} keep using its settings.</p>}
    <label className="field"><span>Java executable</span><input value={draft.javaPath} placeholder={instance.origin === "native" ? "Automatic" : `Automatic (managed by ${owner})`} disabled={disabled} onChange={(event) => setDraft({ ...draft, javaPath: event.target.value })} /></label>
    <div className="row"><button type="button" className="button small" disabled={disabled} onClick={() => void browse()}>Browse…</button><button type="button" className="button small ghost" disabled={disabled || !draft.javaPath} onClick={() => setDraft({ ...draft, javaPath: "" })}>Use automatic</button></div>
    {memory("minMemoryMb", "Minimum memory")}
    {memory("maxMemoryMb", "Maximum memory")}
    <label className="field"><span>JVM arguments</span><textarea rows={3} spellCheck={false} value={draft.jvmArguments} placeholder="-XX:+UseG1GC" disabled={disabled} onChange={(event) => setDraft({ ...draft, jvmArguments: event.target.value })} /></label>
    <div className="mc-form-pair">
      <label className="field"><span>Window width</span><input inputMode="numeric" value={draft.width} placeholder="Automatic" disabled={disabled} onChange={(event) => setDraft({ ...draft, width: event.target.value })} /></label>
      <label className="field"><span>Window height</span><input inputMode="numeric" value={draft.height} placeholder="Automatic" disabled={disabled} onChange={(event) => setDraft({ ...draft, height: event.target.value })} /></label>
    </div>
    {(error || pickError) && <p className="error-text" role="alert">{error || pickError}</p>}
    <div className="row"><button type="submit" className="button primary" disabled={disabled || !changed}>{saving ? "Saving…" : "Save settings"}</button><button type="button" className="button ghost" disabled={disabled || !changed} onClick={() => setDraft(saved)}>Discard changes</button></div>
  </form>;
}
