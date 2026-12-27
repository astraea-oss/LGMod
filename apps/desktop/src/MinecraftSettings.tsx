import { useState, type FormEvent } from "react";
import { Help } from "./Help";
import { JavaRuntimePicker } from "./JavaRuntimes";
import { InstanceFields } from "./MinecraftInstanceForm";
import { instanceOwner, runMinecraftWorkspaceAction, type MinecraftInstance, type Workspace } from "./minecraft.ts";
import {
  instanceDraft,
  instanceDraftProblem,
  memoryRange,
  runtimeDraft,
  runtimeSettingsFrom,
  runtimeSettingsSummary,
  saveRuntimeSettings,
  updateMinecraftInstance,
} from "./minecraft-instances.ts";
import type { DesktopTransport, MinecraftRuntimeSettings, MinecraftWorkspaceSnapshot } from "./transport.ts";

type Shared = { instance: MinecraftInstance; locked: boolean; transport: DesktopTransport; onSaved: () => Promise<unknown> };

export function MinecraftSettings({ snapshot, workspace, ...shared }: Shared & {
  snapshot: MinecraftWorkspaceSnapshot | null; workspace: Workspace;
}) {
  const settings = snapshot?.runtimeSettings, systemMemoryMb = snapshot?.systemMemoryMb ?? null;
  const { instance } = shared;
  // Remounting on a saved change drops the draft it replaced.
  return <section id="mc-settings" role="tabpanel" aria-label="Instance settings" className="mc-workspace-panel mc-settings">
    {instance.capabilities.canEditMetadata && <MetadataForm key={JSON.stringify(instanceDraft(instance))} {...shared} />}
    {snapshot && instance.capabilities.canLaunchPrism && <LauncherForm key={snapshot.launcherChoice} {...shared} snapshot={snapshot} workspace={workspace} />}
    {settings
      ? <RuntimeForm key={JSON.stringify(settings)} {...shared} settings={settings} fallback={snapshot?.launcherSettings} systemMemoryMb={systemMemoryMb} workspace={workspace} />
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

function LauncherForm({ instance, locked, transport, onSaved, snapshot, workspace }: Shared & {
  snapshot: MinecraftWorkspaceSnapshot; workspace: Workspace;
}) {
  const saved = snapshot.launcherChoice ?? "";
  const [choice, setChoice] = useState<string>(saved);
  const { saving, error, save } = useSave(onSaved);
  return <form className="mc-settings-form" aria-labelledby="mc-launcher-heading" onSubmit={(event) => void save(() => runMinecraftWorkspaceAction(transport, workspace, "set_launcher", { name: choice }))(event)}>
    <h2 id="mc-launcher-heading">Launcher</h2>
    <label className="field"><span>Start this instance with</span><select value={choice} disabled={locked || saving} onChange={(event) => setChoice(event.target.value)}>
      <option value="">Automatic — LGMod, or Prism until you sign in</option>
      <option value="direct">LGMod</option>
      <option value="prism">Prism</option>
    </select></label>
    <Help about="About launchers">LGMod starts the game itself, in the instance’s own folder and without Prism. Starting it through Prism needs Prism installed. After a change, prepare the loadout again.</Help>
    {error && <p className="error-text" role="alert">{error}</p>}
    <div className="row"><button type="submit" className="button" disabled={locked || saving || choice === saved}>{saving ? "Saving…" : "Save launcher"}</button></div>
  </form>;
}

function RuntimeForm({ instance, locked, transport, onSaved, settings, fallback, systemMemoryMb, workspace }: Shared & {
  settings: MinecraftRuntimeSettings; fallback: MinecraftRuntimeSettings | undefined; systemMemoryMb: number | null; workspace: Workspace;
}) {
  const saved = runtimeDraft(settings);
  const [draft, setDraft] = useState(saved);
  const { saving, error, save } = useSave(onSaved);
  const disabled = locked || saving;
  const changed = JSON.stringify(draft) !== JSON.stringify(saved);
  const owner = instanceOwner(instance);
  const inherited = fallback && runtimeSettingsSummary(fallback);
  const memory = (key: "minMemoryMb" | "maxMemoryMb", label: string) => {
    const value = draft[key], range = memoryRange(systemMemoryMb, value ?? settings[key]);
    const usual = key === "maxMemoryMb" ? Math.min(4096, range.max) : 1024;
    return <div className="mc-memory">
      <label className="mc-check"><input type="checkbox" checked={value === null} disabled={disabled} onChange={(event) => setDraft({ ...draft, [key]: event.target.checked ? null : settings[key] ?? usual })} />Automatic</label>
      <label className="field"><span>{label}</span><input type="range" {...range} value={value ?? usual} disabled={disabled || value === null} aria-valuetext={value === null ? "Automatic" : `${value} MB`} onChange={(event) => setDraft({ ...draft, [key]: Number(event.target.value) })} /></label>
      <output>{value === null ? "Automatic" : `${value} MB`}</output>
    </div>;
  };
  return <form className="mc-settings-form" aria-labelledby="mc-runtime-heading" onSubmit={(event) => void save(() => saveRuntimeSettings(transport, workspace, runtimeSettingsFrom(draft)))(event)}>
    <h2 id="mc-runtime-heading">Java and window</h2>
    {instance.origin !== "native" && <Help about="Where these settings are kept">These settings are stored in LGMod and apply when LGMod starts the game. {owner}’s own files stay unchanged.</Help>}
    {instance.origin !== "native" && inherited && <p className="muted">Where a setting is automatic, {owner}’s applies: {inherited}.</p>}
    <JavaRuntimePicker transport={transport} minecraftVersion={instance.minecraftVersion} value={draft.javaPath} disabled={disabled} onChange={(javaPath) => setDraft((current) => ({ ...current, javaPath }))} />
    {memory("minMemoryMb", "Minimum memory")}
    {memory("maxMemoryMb", "Maximum memory")}
    <label className="field"><span>JVM arguments</span><textarea rows={3} spellCheck={false} value={draft.jvmArguments} placeholder="-XX:+UseG1GC" disabled={disabled} onChange={(event) => setDraft({ ...draft, jvmArguments: event.target.value })} /></label>
    <div className="mc-form-pair">
      <label className="field"><span>Window width</span><input inputMode="numeric" value={draft.width} placeholder="Automatic" disabled={disabled} onChange={(event) => setDraft({ ...draft, width: event.target.value })} /></label>
      <label className="field"><span>Window height</span><input inputMode="numeric" value={draft.height} placeholder="Automatic" disabled={disabled} onChange={(event) => setDraft({ ...draft, height: event.target.value })} /></label>
    </div>
    {error && <p className="error-text" role="alert">{error}</p>}
    <div className="row"><button type="submit" className="button primary" disabled={disabled || !changed}>{saving ? "Saving…" : "Save settings"}</button><button type="button" className="button ghost" disabled={disabled || !changed} onClick={() => setDraft(saved)}>Discard changes</button></div>
  </form>;
}
