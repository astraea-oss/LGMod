import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { useCallback, useEffect, useState } from "react";
import { launchBlocker as explainLaunchBlocker, sessionView, reportView } from "./presentation.mjs";

type DaemonStatus = {
  connected: boolean;
  compatible: boolean;
  daemonVersion: string;
  apiVersion: number;
  state: string;
  socketPath: string;
  databasePath: string;
  error: string | null;
};

type GameSummary = {
  appId: string;
  name: string;
  platform: string;
  installPath: string;
  buildId: string;
  runtime: string;
  state: string;
};

type LibrarySnapshot = {
  daemon: DaemonStatus;
  games: GameSummary[];
  mods: ModSummary[];
  conflicts: ConflictSummary[];
  preparation: PreparationSummary;
  session: SessionSummary;
  settings: SettingsDecision[];
};
type SettingsDecision = { owner: string; name: string; state: string; reason: string };

type SessionSummary = {
  id: string;
  generationId: string;
  state: string;
  mountRoot: string;
  workerPid: number;
  error: string;
  present: boolean;
  launchState: string;
  launchOptions: string;
  outputRoot: string;
  reportJson: string;
  reportPath: string;
};

const emptySession: SessionSummary = {
  id: "", generationId: "", state: "", mountRoot: "", workerPid: 0, error: "", present: false,
  launchState: "", launchOptions: "", outputRoot: "", reportJson: "", reportPath: "",
};

type SessionReport = {
  session_id: string; summary: string; game_started: boolean; projection_visible: boolean; cleanup: string;
  frameworks: { name: string; owner: string; state: string; evidence: string }[];
  failures: { failures: { path: string; operation: string; errno: number; rule: string; owner: string; count: number }[]; dropped: number };
  logs: { path: string; text: string }[];
  redmod?: { phase: string; cache_reused: boolean; deployment_only?: boolean; identity?: { order: string[] } };
};

type ConflictSummary = {
  destination: string;
  winnerModId: string;
  providers: { modId: string; modName: string }[];
};

type PreparationSummary = {
  prepared: boolean;
  generationId: string;
  baselineId: string;
  baselineIdentitySha256: string;
  gameBuildId: string;
  baselineFileCount: number;
  baselineTotalSize: number;
  entryCount: number;
  state: string;
  baselineCreated: boolean;
};

type OperationSummary = {
  id: string;
  kind: string;
  state: string;
  completedUnits: number;
  totalUnits: number;
  message: string;
  error: string;
  resultId: string;
  cancelRequested: boolean;
};

type VerificationSummary = {
  valid: boolean;
  generationId: string;
  entryCount: number;
  checks: string[];
  error: string;
};

const emptyPreparation: PreparationSummary = {
  prepared: false, generationId: "", baselineId: "", baselineIdentitySha256: "",
  gameBuildId: "", baselineFileCount: 0, baselineTotalSize: 0, entryCount: 0,
  state: "", baselineCreated: false,
};

const pendingOperationKey = "lgmod.pendingOperation";

type ModSummary = {
  id: string;
  name: string;
  enabled: boolean;
  versionId: string;
  archiveHash: string;
  fileCount: number;
};

type ModDetails = {
  mod: ModSummary;
  files: { sourcePath: string; destination: string; kind: string; contentSha256: string; size: number }[];
  source: { kind: string; originalPath: string; originalFilename: string; archiveSize: number; importedAt: number } | null;
};

type ArchiveFilePreview = {
  sourcePath: string;
  destination: string;
  kind: string;
  size: number;
  recognized: boolean;
};

type ArchivePreview = {
  archivePath: string;
  suggestedName: string;
  format: string;
  sha256: string;
  archiveSize: number;
  unpackedSize: number;
  entryCount: number;
  recognizedCount: number;
  files: ArchiveFilePreview[];
  warnings: string[];
  canImport: boolean;
};

function formatBytes(bytes: number) {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 ** 2) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 ** 3) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
}

const emptyStatus: DaemonStatus = {
  connected: false,
  compatible: false,
  daemonVersion: "—",
  apiVersion: 0,
  state: "connecting",
  socketPath: "",
  databasePath: "",
  error: null,
};

function LibraryIcon() {
  return <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 5.5h6v6H4zM14 5.5h6v6h-6zM4 15.5h6v3H4zM14 15.5h6v3h-6z" /></svg>;
}

function DownloadIcon() {
  return <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3v12m0 0 5-5m-5 5-5-5M5 20h14" /></svg>;
}

function SettingsIcon() {
  return <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 8.5a3.5 3.5 0 1 0 0 7 3.5 3.5 0 0 0 0-7Zm8 3.5-2.2-1 .1-2.4-2.5-1.5-2 1.3-2-1.3-2.5 1.5.1 2.4-2.2 1 2.2 1-.1 2.4 2.5 1.5 2-1.3 2 1.3 2.5-1.5-.1-2.4 2.2-1Z" /></svg>;
}

function RefreshIcon() {
  return <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M19 8a7 7 0 1 0 .2 7.6M19 8V3m0 5h-5" /></svg>;
}

function App() {
  const [status, setStatus] = useState(emptyStatus);
  const [games, setGames] = useState<GameSummary[]>([]);
  const [mods, setMods] = useState<ModSummary[]>([]);
  const [conflicts, setConflicts] = useState<ConflictSummary[]>([]);
  const [preparation, setPreparation] = useState<PreparationSummary>(emptyPreparation);
  const [session, setSession] = useState<SessionSummary>(emptySession);
  const [settings, setSettings] = useState<SettingsDecision[]>([]);
  const [steamConfigured, setSteamConfigured] = useState(false);
  const [diagnosticLogging, setDiagnosticLogging] = useState(false);
  const [loading, setLoading] = useState(true);
  const [preview, setPreview] = useState<ArchivePreview | null>(null);
  const [archiveError, setArchiveError] = useState<string | null>(null);
  const [inspecting, setInspecting] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [modName, setModName] = useState("");
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [operation, setOperation] = useState<OperationSummary | null>(null);
  const [verification, setVerification] = useState<VerificationSummary | null>(null);
  const [modDetails, setModDetails] = useState<ModDetails | null>(null);
  const [detailName, setDetailName] = useState("");

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const snapshot = await invoke<LibrarySnapshot>("library_snapshot");
      setStatus(snapshot.daemon);
      if (!snapshot.daemon.connected || !snapshot.daemon.compatible) return;
      setGames(snapshot.games);
      setMods(snapshot.mods);
      setConflicts(snapshot.conflicts);
      setPreparation(snapshot.preparation);
      setSession(snapshot.session);
      setSettings(snapshot.settings);
      setSteamConfigured(window.localStorage.getItem("lgmod.steamLaunchOptions") === snapshot.session.launchOptions);
    } catch (error) {
      setStatus({ ...emptyStatus, state: "offline", error: String(error) });
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  useEffect(() => {
    if (!session.present) return;
    let stopped = false;
    const timer = window.setInterval(() => {
      void invoke<SessionSummary>("session_status").then((next) => {
        if (stopped) return;
        setSession(next);
        if (!next.present) void refresh();
      }).catch((error) => { if (!stopped) setArchiveError(String(error)); });
    }, 1500);
    return () => { stopped = true; window.clearInterval(timer); };
  }, [session.present, refresh]);

  useEffect(() => {
    const operationId = window.localStorage.getItem(pendingOperationKey);
    if (!operationId) return;
    let stopped = false;
    const resume = async () => {
      try {
        let current = await invoke<OperationSummary>("operation_status", { operationId });
        setBusyAction(current.kind);
        setInstalling(current.kind === "import");
        while (!stopped && (current.state === "queued" || current.state === "running")) {
          setOperation(current);
          await new Promise((resolve) => window.setTimeout(resolve, 400));
          current = await invoke<OperationSummary>("operation_status", { operationId });
        }
        if (stopped) return;
        setOperation(current);
        window.localStorage.removeItem(pendingOperationKey);
        if (current.state === "failed") setArchiveError(current.error || current.message);
        if (current.state === "succeeded" && current.kind === "import") setPreview(null);
        await refresh();
      } catch (error) {
        if (!stopped) setArchiveError(String(error));
      } finally {
        if (!stopped) {
          setBusyAction(null);
          setInstalling(false);
        }
      }
    };
    void resume();
    return () => { stopped = true; };
  }, [refresh]);

  const healthy = status.connected && status.compatible;
  let sessionReport: SessionReport | null = null;
  try { sessionReport = session.reportJson ? JSON.parse(session.reportJson) as SessionReport : null; } catch { /* Report errors are surfaced by the daemon. */ }
  const settingsBlocked = settings.some((decision) => decision.state === "incompatible" || decision.state === "error");
  const launchBlocker = explainLaunchBlocker({ healthy, busy: busyAction !== null, prepared: preparation.prepared, settingsBlocked, steamConfigured });
  const sessionDisplay = sessionView(session);
  const reportDisplay = sessionReport ? reportView(sessionReport) : null;

  const resetSettings = async (decision: SettingsDecision) => {
    if (!window.confirm(`Use default settings for ${decision.name}? Previous captured settings will be retained, not deleted.`)) return;
    setBusyAction("settings");
    try { await invoke("reset_owner_settings", { owner: decision.owner }); await refresh(); }
    catch (error) { setArchiveError(String(error)); } finally { setBusyAction(null); }
  };
  const exportReport = async () => {
    try {
      const path = await save({ defaultPath: `lgmod-session-${session.id}.json`, filters: [{ name: "JSON report", extensions: ["json"] }] });
      if (path) await invoke("export_session_report", { path });
    } catch (error) { setArchiveError(String(error)); }
  };
  const game = games[0];

  const chooseArchive = useCallback(async () => {
    setArchiveError(null);
    const selected = await open({
      multiple: false,
      directory: false,
      title: "Choose a Cyberpunk mod archive",
      filters: [{ name: "Mod archives", extensions: ["zip", "7z", "rar", "ZIP", "7Z", "RAR"] }],
    });
    if (!selected || Array.isArray(selected)) return;
    setInspecting(true);
    try {
      const nextPreview = await invoke<ArchivePreview>("preview_archive", { path: selected });
      setPreview(nextPreview);
      setModName(nextPreview.suggestedName);
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setInspecting(false);
    }
  }, []);

  const importArchive = useCallback(async () => {
    if (!preview || !preview.canImport || !modName.trim()) return;
    setInstalling(true);
    setBusyAction("import");
    setArchiveError(null);
    try {
      let current = await invoke<OperationSummary>("start_import", {
        path: preview.archivePath,
        expectedSha256: preview.sha256,
        name: modName.trim(),
      });
      window.localStorage.setItem(pendingOperationKey, current.id);
      setOperation(current);
      while (current.state === "queued" || current.state === "running") {
        await new Promise((resolve) => window.setTimeout(resolve, 300));
        current = await invoke<OperationSummary>("operation_status", { operationId: current.id });
        setOperation(current);
      }
      window.localStorage.removeItem(pendingOperationKey);
      if (current.state !== "succeeded") throw new Error(current.error || current.message || `Import ${current.state}`);
      setPreview(null);
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setInstalling(false);
      setBusyAction(null);
    }
  }, [modName, preview, refresh]);

  const toggleMod = useCallback(async (item: ModSummary) => {
    setBusyAction(item.id);
    setArchiveError(null);
    try {
      await invoke<ModSummary>("set_mod_enabled", { modId: item.id, enabled: !item.enabled });
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setBusyAction(null);
    }
  }, [refresh]);

  const chooseWinner = useCallback(async (destination: string, winnerModId: string) => {
    setBusyAction(destination);
    setArchiveError(null);
    try {
      await invoke<ConflictSummary>("set_conflict_winner", { destination, winnerModId });
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setBusyAction(null);
    }
  }, [refresh]);

  const prepareMods = useCallback(async () => {
    setBusyAction("prepare");
    setArchiveError(null);
    try {
      let current = await invoke<OperationSummary>("prepare_mods");
      window.localStorage.setItem(pendingOperationKey, current.id);
      setOperation(current);
      while (current.state === "queued" || current.state === "running") {
        await new Promise((resolve) => window.setTimeout(resolve, 400));
        current = await invoke<OperationSummary>("operation_status", { operationId: current.id });
        setOperation(current);
      }
      window.localStorage.removeItem(pendingOperationKey);
      if (current.state === "failed") throw new Error(current.error || current.message);
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setBusyAction(null);
    }
  }, [refresh]);

  const cancelCurrentOperation = useCallback(async () => {
    if (!operation) return;
    try {
      const updated = await invoke<OperationSummary>("cancel_operation", { operationId: operation.id });
      setOperation(updated);
    } catch (error) {
      setArchiveError(String(error));
    }
  }, [operation]);

  const inspectMod = useCallback(async (modId: string) => {
    setArchiveError(null);
    try {
      const details = await invoke<ModDetails>("get_mod", { modId });
      setModDetails(details);
      setDetailName(details.mod.name);
    } catch (error) {
      setArchiveError(String(error));
    }
  }, []);

  const verifyPlan = useCallback(async () => {
    if (!preparation.generationId) return;
    setBusyAction("verify");
    setArchiveError(null);
    try {
      const report = await invoke<VerificationSummary>("verify_generation", { generationId: preparation.generationId });
      setVerification(report);
      if (!report.valid) setArchiveError(report.error);
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setBusyAction(null);
    }
  }, [preparation.generationId]);

  const toggleActivation = useCallback(async () => {
    setBusyAction("activation");
    setArchiveError(null);
    try {
      if (session.present) {
        await invoke<SessionSummary>("deactivate_mods", { sessionId: session.id });
      } else {
        await invoke<SessionSummary>("activate_mods");
      }
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
      await refresh();
    } finally {
      setBusyAction(null);
    }
  }, [refresh, session.id, session.present]);

  const playModded = useCallback(async () => {
    setBusyAction("launch");
    setArchiveError(null);
    try {
      const next = await invoke<SessionSummary>("launch_modded", { diagnosticLogging });
      setDiagnosticLogging(false);
      setSession(next);
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
      await refresh();
    } finally { setBusyAction(null); }
  }, [refresh, diagnosticLogging]);

  const saveModName = useCallback(async () => {
    if (!modDetails || !detailName.trim()) return;
    setBusyAction(modDetails.mod.id);
    try {
      const updated = await invoke<ModSummary>("rename_mod", { modId: modDetails.mod.id, name: detailName.trim() });
      setModDetails({ ...modDetails, mod: updated });
      setDetailName(updated.name);
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setBusyAction(null);
    }
  }, [detailName, modDetails, refresh]);

  const removeMod = useCallback(async () => {
    if (!modDetails || !window.confirm(`Remove “${modDetails.mod.name}” from LGMod?\n\nIts cached files will be retained for recovery and future cleanup.`)) return;
    setBusyAction(modDetails.mod.id);
    try {
      await invoke<ModSummary>("remove_mod", { modId: modDetails.mod.id });
      setModDetails(null);
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setBusyAction(null);
    }
  }, [modDetails, refresh]);

  const operationPercent = operation?.totalUnits ? Math.min(100, Math.round(operation.completedUnits / operation.totalUnits * 100)) : 0;

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand" aria-label="LGMod">
          <span className="brand-mark"><i /><i /></span>
          <div><strong>LGMod</strong><small>Linux Game Mod</small></div>
        </div>

        <nav aria-label="Primary navigation">
          <button className="nav-item active"><LibraryIcon /><span>Library</span></button>
          <button className="nav-item" disabled><DownloadIcon /><span>Downloads</span><em>Soon</em></button>
          <button className="nav-item" disabled><SettingsIcon /><span>Settings</span></button>
        </nav>

        <div className="service-status">
          <span className={`status-light ${healthy ? "online" : "offline"}`} />
          <div>
            <strong>{healthy ? "Service ready" : loading ? "Starting service" : "Service offline"}</strong>
            <small>{healthy ? `lgmd ${status.daemonVersion} · API ${status.apiVersion}` : "LGMod background service"}</small>
          </div>
        </div>
      </aside>

      <main className="main-content">
        <header className="topbar" data-tauri-drag-region>
          <div>
            <p className="overline">GAME LIBRARY</p>
            <h1>Your games</h1>
            <p className="subtitle">Manage modded games without touching their original files.</p>
          </div>
          <button className="icon-button" onClick={() => void refresh()} disabled={loading} title="Refresh library">
            <RefreshIcon /><span>{loading ? "Checking" : "Refresh"}</span>
          </button>
        </header>

        {status.error && (
          <div className="error-banner" role="alert">
            <span>!</span><div><strong>{status.compatible ? "LGMod service needs attention" : "LGMod service is unavailable or outdated"}</strong><small>Reconnect with Refresh. If you just updated, close the game before restarting the testing service. Your saved library has not been deleted.</small><details><summary>Technical details</summary><small>{status.error}</small></details></div>
          </div>
        )}

        <section className="library-heading">
          <h2>Installed</h2>
          <span>{games.length} {games.length === 1 ? "game" : "games"}</span>
        </section>

        {game ? <article className="game-feature">
          <div className="game-visual">
            <div className="scanlines" />
            <div className="city"><i /><i /><i /><i /><i /><i /><i /></div>
            <span className="edition">NIGHT CITY // 2077</span>
            <div className="game-logo"><small>CYBERPUNK</small><strong>2077</strong></div>
          </div>

          <div className="game-details">
            <div className="game-state"><span className="platform">{game.platform}</span><span className="runtime">PROTON</span><span className="detected"><i />{game.state === "found" ? "Detected" : "Needs attention"}</span></div>
            <h2>{game.name}</h2>
            <p className="description">Ready for a clean, isolated mod setup. Your Steam installation stays untouched.</p>

            <div className="stats">
              <div><span>Installed mods</span><strong>{mods.length}</strong></div>
              <div><span>Enabled</span><strong>{mods.filter((item) => item.enabled).length}</strong></div>
              <div><span>Game build</span><strong>{game.buildId}</strong></div>
              <div><span>Compatibility</span><strong>{game.runtime || "Not detected"}</strong></div>
            </div>

            <div className="actions">
              <button className="primary-action enabled" onClick={() => void chooseArchive()} disabled={!healthy || inspecting || busyAction !== null || session.present}>{inspecting ? "Inspecting…" : "Add a mod"}</button>
              {!session.present && <button className="prepare-action" onClick={() => void prepareMods()} disabled={!healthy || mods.length === 0 || busyAction !== null}>{busyAction === "prepare" ? "Preparing plan…" : preparation.prepared ? "Prepare again" : "Prepare mods"}</button>}
              {session.present && <button className="prepare-action" onClick={() => void toggleActivation()} disabled={!healthy || busyAction !== null || !sessionDisplay.canDeactivate}>{busyAction === "activation" ? "Cleaning up…" : session.state === "recovery_required" ? "Recover session" : "Deactivate"}</button>}
              {!session.present && <button className="prepare-action" onClick={() => void playModded()} disabled={Boolean(launchBlocker)}>{busyAction === "launch" ? "Starting…" : "Play modded"}</button>}
              {!session.present && preparation.prepared && <button className="text-action" onClick={() => void toggleActivation()} disabled={!healthy || busyAction !== null}>Inspect projection without launching</button>}
              {!session.present && launchBlocker && <p className="launch-blocker" role="status">{launchBlocker}</p>}
              <div><strong>ZIP, 7z and RAR archives</strong><small>LGMod previews every destination before import</small></div>
            </div>
          </div>
        </article> : (
          <section className="no-games">
            <div className="empty-icon"><span>?</span></div>
            <div><h3>{healthy ? "Cyberpunk 2077 wasn’t found" : "Library cannot be refreshed yet"}</h3><p>{healthy ? "Refresh after Steam finishes installing the game." : "Reconnect the LGMod service to check your installed games."}</p></div>
          </section>
        )}

        {mods.length === 0 ? <section className="empty-state">
          <div className="empty-icon"><span>+</span></div>
          <div><h3>No mods installed yet</h3><p>Once archive import is ready, your mods and conflicts will appear here.</p></div>
          <button className="text-action" onClick={() => void chooseArchive()} disabled={!game || inspecting}>Choose archive</button>
        </section> : <section className="mod-list">
          <header><div><h3>Installed mods</h3><p>Stored outside the game directory</p></div><button className="text-action" onClick={() => void chooseArchive()} disabled={session.present}>Add another</button></header>
          {mods.map((item) => <div className="mod-row" key={item.id}><button type="button" role="switch" aria-checked={item.enabled} aria-label={`${item.enabled ? "Disable" : "Enable"} ${item.name}`} className={item.enabled ? "mod-toggle enabled" : "mod-toggle"} disabled={busyAction === item.id || session.present} onClick={() => void toggleMod(item)}><i /></button><button className="mod-info-button" onClick={() => void inspectMod(item.id)}><strong>{item.name}</strong><small>{item.fileCount} mapped {item.fileCount === 1 ? "file" : "files"} · {item.archiveHash.slice(0, 10)}…</small></button><span className={item.enabled ? "enabled-label" : "disabled-label"}>{session.present ? session.state === "recovery_required" ? "Recovery needed" : session.state === "preparing" ? "Preparing…" : session.state === "draining" ? "Cleaning up…" : "Mounted" : busyAction === item.id ? "Saving…" : item.enabled ? "Enabled" : "Disabled"}</span></div>)}
        </section>}

        {conflicts.length > 0 && <section className="conflict-list">
          <header><div><p className="overline">LOAD ORDER</p><h3>{conflicts.length} overlapping {conflicts.length === 1 ? "file" : "files"}</h3><span>The selected mod wins when LGMod prepares the game.</span></div></header>
          {conflicts.map((conflict) => <div className="conflict-row" key={conflict.destination}>
            <div><strong title={conflict.destination}>{conflict.destination}</strong><small>{conflict.providers.map((provider) => provider.modName).join(" · ")}</small></div>
            <label><span>Use file from</span><select value={conflict.winnerModId} disabled={busyAction === conflict.destination || session.present} onChange={(event) => void chooseWinner(conflict.destination, event.target.value)}>{conflict.providers.map((provider) => <option value={provider.modId} key={provider.modId}>{provider.modName}</option>)}</select></label>
          </div>)}
        </section>}

        {(preparation.generationId || busyAction === "prepare") && <section className={preparation.prepared ? "preparation-card ready" : "preparation-card stale"}>
          <span className="preparation-light" />
          <div><strong>{busyAction === "prepare" ? operation?.message || "Preparing projection…" : preparation.prepared ? "Launch plan prepared" : "Launch plan needs preparing"}</strong><small>{busyAction === "prepare" ? operation?.totalUnits ? `${formatBytes(operation.completedUnits)} of ${formatBytes(operation.totalUnits)} · ${operationPercent}%` : "Reusing the baseline when the game build and location are unchanged…" : preparation.prepared ? `${preparation.entryCount} mod files · game build ${preparation.gameBuildId} · baseline ${preparation.baselineIdentitySha256.slice(0, 10)}…` : "The enabled mods or conflict choices changed."}</small>{busyAction === "prepare" && <span className="progress-track"><i style={{ width: `${operationPercent}%` }} /></span>}</div>
          {busyAction === "prepare" ? <button className="cancel-prepare" disabled={operation?.cancelRequested} onClick={() => void cancelCurrentOperation()}>{operation?.cancelRequested ? "Cancelling…" : "Cancel"}</button> : preparation.prepared && <div className="verification-actions"><span>{verification?.valid && verification.generationId === preparation.generationId ? "Plan and mod payloads verified" : `${formatBytes(preparation.baselineTotalSize)} baseline cached`}</span><button disabled={busyAction === "verify"} onClick={() => void verifyPlan()}>{busyAction === "verify" ? "Verifying…" : "Verify plan"}</button></div>}
        </section>}

        {busyAction === "import" && !preview && <section className="preparation-card stale">
          <span className="preparation-light" />
          <div><strong>{operation?.message || "Resuming archive import…"}</strong><small>{operation?.totalUnits ? `${formatBytes(operation.completedUnits)} of ${formatBytes(operation.totalUnits)} · ${operationPercent}%` : "Validating the selected archive…"}</small><span className="progress-track"><i style={{ width: `${operationPercent}%` }} /></span></div>
          <button className="cancel-prepare" disabled={operation?.cancelRequested} onClick={() => void cancelCurrentOperation()}>{operation?.cancelRequested ? "Cancelling…" : "Cancel"}</button>
        </section>}

        {session.present && <section className={`preparation-card ${sessionDisplay.tone}`}>
          <span className="preparation-light" />
          <div><strong>{sessionDisplay.label}</strong><small>{sessionDisplay.hint}</small>{session.error && <small>{session.error}</small>}<details><summary>Projection and captured files</summary><small>{session.mountRoot}</small><small>{session.outputRoot}</small></details></div>
          <button className="cancel-prepare" disabled={!healthy || busyAction !== null || !sessionDisplay.canDeactivate} onClick={() => void toggleActivation()}>{session.state === "recovery_required" ? "Recover session" : "Deactivate"}</button>
        </section>}

        {!session.present && session.launchOptions && <section className="steam-setup">
          <strong>Steam launch setup</strong>
          <p>In Steam, open Cyberpunk 2077 → Properties → Launch Options. Use this wrapper around %command% and keep any existing game arguments.</p>
          <input aria-label="Steam launch options" readOnly value={session.launchOptions} onFocus={(event) => event.target.select()} />
          <button className="text-action" onClick={() => void navigator.clipboard.writeText(session.launchOptions).catch(() => setArchiveError("Automatic copy is unavailable. Select the command above and copy it manually."))}>Copy launch command</button>
          <label className="steam-confirmation"><input type="checkbox" checked={steamConfigured} onChange={(event) => {
            setSteamConfigured(event.target.checked);
            if (event.target.checked) window.localStorage.setItem("lgmod.steamLaunchOptions", session.launchOptions);
            else window.localStorage.removeItem("lgmod.steamLaunchOptions");
          }} />I’ve added this to Cyberpunk’s Steam launch options — enable Play modded</label>
          <label><input type="checkbox" checked={diagnosticLogging} onChange={(event) => setDiagnosticLogging(event.target.checked)} />Collect Proton DLL-loading diagnostics for the next launch only (may generate a large log during play)</label>
        </section>}

        {settings.length > 0 && <section className="session-report"><h3>Retained settings</h3>{settings.map((decision) => <div className={`framework-health ${decision.state === "incompatible" || decision.state === "error" ? "failed" : ""}`} key={decision.owner}><strong>{decision.name}: {decision.state}</strong><small>{decision.reason}</small>{(decision.state === "compatible" || decision.state === "incompatible") && <button className="text-action" disabled={session.present || busyAction !== null} onClick={() => void resetSettings(decision)}>Use defaults (retain old settings)</button>}</div>)}</section>}

        {sessionReport && reportDisplay && <section className={`session-report ${reportDisplay.tone}`}>
          <header><h3>{session.present ? "Current session diagnostics" : "Last session report"}</h3><strong>{reportDisplay.title}</strong><p>{reportDisplay.detail}</p><p>{reportDisplay.next}</p></header>
          <p>Game process: {sessionReport.game_started ? "observed" : "not yet observed"} · Projection: {sessionReport.projection_visible ? "visible to the game" : "unconfirmed"} · Cleanup: {sessionReport.cleanup}</p>
          {sessionReport.redmod && <p>REDmod: {sessionReport.redmod.phase === "gameplay" ? sessionReport.redmod.cache_reused ? "validated cached deployment" : "deployment completed" : sessionReport.redmod.phase} · Order: {sessionReport.redmod.identity?.order.join(" → ") || "awaiting Steam runtime"}</p>}
          {sessionReport.frameworks.map((framework) => <div className={`framework-health ${framework.state}`} key={framework.name}><strong>{framework.name}: {framework.state === "unknown" ? "initialization unconfirmed" : framework.state}</strong><small>{framework.evidence}</small></div>)}
          {sessionReport.failures.failures.length > 0 && <details open><summary>Failed filesystem operations ({sessionReport.failures.failures.length})</summary>{sessionReport.failures.failures.map((failure) => <p key={`${failure.path}:${failure.operation}:${failure.errno}`}><code>{failure.path}</code><br />{failure.operation} · errno {failure.errno} · rule {failure.rule} · {failure.count} occurrence(s)</p>)}</details>}
          {sessionReport.failures.dropped > 0 && <p>{sessionReport.failures.dropped} additional diagnostic events omitted by the retention limit.</p>}
          {sessionReport.logs.map((log) => <details key={log.path}><summary>{log.path} {log.text ? "" : "(empty — not proof of success)"}</summary><pre>{log.text || "No log content was written."}</pre></details>)}
          <small>Retained locally: {session.reportPath}</small>
          <details><summary>Preview diagnostic export (review paths/logs before sharing)</summary><pre>{JSON.stringify(sessionReport, null, 2)}</pre><button className="text-action" onClick={() => void exportReport()}>Save report as JSON</button></details>
        </section>}

        {archiveError && <div className="archive-error"><strong>LGMod couldn’t complete that action</strong><span>{archiveError}</span><button onClick={() => setArchiveError(null)}>Dismiss</button></div>}

        {preview && (
          <div className="modal-backdrop" role="presentation" onMouseDown={() => { if (!installing) setPreview(null); }}>
            <section className="import-modal" role="dialog" aria-modal="true" aria-labelledby="import-title" onMouseDown={(event) => event.stopPropagation()}>
              <header><div><p className="overline">IMPORT PREVIEW</p><h2 id="import-title">{preview.suggestedName}</h2></div><button className="close-button" onClick={() => setPreview(null)} aria-label="Close">×</button></header>
              <label className="name-field"><span>Mod name</span><input value={modName} maxLength={120} onChange={(event) => setModName(event.target.value)} /></label>
              <div className="preview-summary">
                <div><span>Format</span><strong>{preview.format.toUpperCase()}</strong></div>
                <div><span>Archive</span><strong>{formatBytes(preview.archiveSize)}</strong></div>
                <div><span>Unpacked</span><strong>{formatBytes(preview.unpackedSize)}</strong></div>
                <div><span>Recognized</span><strong>{preview.recognizedCount} / {preview.entryCount}</strong></div>
              </div>
              {preview.warnings.map((warning) => <p className="preview-warning" key={warning}>⚠ {warning}</p>)}
              <div className="file-preview">
                <div className="file-preview-head"><span>Archive file</span><span>Game destination</span></div>
                {preview.files.slice(0, 100).map((file) => (
                  <div className={file.recognized ? "" : "ignored"} key={file.sourcePath}>
                    <span title={file.sourcePath}>{file.sourcePath}</span>
                    <span title={file.destination}>{file.destination || "Ignored"}</span>
                    <em>{file.kind}</em>
                  </div>
                ))}
              </div>
              {installing && <div className="import-progress"><strong>{operation?.message || "Starting import…"}</strong><span>{operation?.totalUnits ? `${operationPercent}%` : "Working…"}</span><span className="progress-track"><i style={{ width: `${operationPercent}%` }} /></span></div>}
              <div className="modal-actions"><span title={preview.sha256}>SHA-256 · {preview.sha256.slice(0, 12)}…</span><button onClick={() => installing ? void cancelCurrentOperation() : setPreview(null)} disabled={installing && operation?.cancelRequested}>{installing ? operation?.cancelRequested ? "Cancelling…" : "Cancel import" : "Cancel"}</button><button className="install-action" onClick={() => void importArchive()} disabled={!preview.canImport || !modName.trim() || installing}>{installing ? "Importing…" : "Import mod"}</button></div>
            </section>
          </div>
        )}

        {modDetails && <div className="modal-backdrop" role="presentation" onMouseDown={() => setModDetails(null)}><section className="import-modal mod-details-modal" role="dialog" aria-modal="true" aria-labelledby="mod-details-title" onMouseDown={(event) => event.stopPropagation()}><header><div><p className="overline">MOD DETAILS</p><h2 id="mod-details-title">{modDetails.mod.name}</h2></div><button className="close-button" onClick={() => setModDetails(null)} aria-label="Close">×</button></header><label className="name-field"><span>Mod name</span><div className="rename-field"><input value={detailName} maxLength={120} onChange={(event) => setDetailName(event.target.value)} /><button disabled={!detailName.trim() || detailName.trim() === modDetails.mod.name || busyAction === modDetails.mod.id} onClick={() => void saveModName()}>Save</button></div></label><div className="preview-summary"><div><span>State</span><strong>{modDetails.mod.enabled ? "Enabled" : "Disabled"}</strong></div><div><span>Files</span><strong>{modDetails.mod.fileCount}</strong></div><div><span>Archive</span><strong title={modDetails.mod.archiveHash}>{modDetails.mod.archiveHash.slice(0, 12)}…</strong></div><div><span>Source</span><strong title={modDetails.source?.originalPath}>{modDetails.source?.originalFilename || "Legacy import"}</strong></div></div><div className="file-preview"><div className="file-preview-head"><span>Stored file</span><span>Game destination</span></div>{modDetails.files.map((file) => <div key={file.destination}><span title={file.sourcePath}>{file.sourcePath}</span><span title={file.destination}>{file.destination}</span><em>{file.kind}</em></div>)}</div><div className="modal-actions"><button className="remove-action" disabled={busyAction === modDetails.mod.id} onClick={() => void removeMod()}>Remove mod</button><span>{modDetails.mod.id}</span><button onClick={() => setModDetails(null)}>Close</button></div></section></div>}

        <footer className="app-footer">
          <span><i className={healthy ? "online" : "offline"} />{healthy ? "Service ready" : "Service needs attention"}</span>
          <span>Local only · No telemetry</span>
        </footer>
      </main>
    </div>
  );
}

export default App;
