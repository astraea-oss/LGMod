import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { launchBlocker as explainLaunchBlocker, sessionView, reportView, reportContext, gameStatus, overviewVisibility, sourceCandidates } from "./presentation.mjs";
import { modColumns, normaliseModColumns, columnWidth, nextModSort, sortMods, type ColumnId } from "./mod-columns.mjs";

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
  integrationAppId: string;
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
  reportSavedAt?: number;
  currentPolicyVersion?: number;
};

const emptySession: SessionSummary = {
  id: "", generationId: "", state: "", mountRoot: "", workerPid: 0, error: "", present: false,
  launchState: "", launchOptions: "", outputRoot: "", reportJson: "", reportPath: "",
};

type SessionReport = {
  policy_version?: number;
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
  installedAt: number;
  sourceVersion: string;
  nexusModId: number;
  archiveFormat: string;
};

type ModDetails = {
  mod: ModSummary;
  files: { sourcePath: string; destination: string; kind: string; contentSha256: string; size: number }[];
  source: { kind: string; originalPath: string; originalFilename: string; archiveSize: number; importedAt: number } | null;
  nexus: NexusSource | null;
};

type NexusSource = {
  md5: string;
  checkedAt: number;
  selectedFileId: number;
  candidates: { gameDomain: string; modId: number; fileId: number; modName: string; fileName: string; version: string }[];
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

type GameTab = "overview" | "mods" | "conflicts" | "outputs";
type DesktopPreferences = { preferences: {renderer: "auto" | "xwayland" | "native-wayland"}; configPath: string; dataPath: string; storePath: string; archivesPath: string; outputsPath: string; steamRoots: string[]; effectiveBackend: string };
type RetainedFile = {path: string; category: string; owner: string; size: number; deleted: boolean};
type RetainedSession = {id: string; modifiedAt: number; sealed: boolean; gameBuild: string; files: RetainedFile[]; totalFileCount: number; error: string | null};
type ModFilter = "all" | "enabled" | "disabled";
type ArtKind = "capsule" | "header" | "hero" | "logo";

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

// Steam's cached library art, fetched once per game and kind for the lifetime of the window.
const artCache = new Map<string, Promise<string | null>>();
function loadArt(appId: string, kind: ArtKind) {
  const key = `${appId}:${kind}`;
  let entry = artCache.get(key);
  if (!entry) {
    entry = invoke<ArrayBuffer>("game_art", { appId, kind })
      .then((bytes) => URL.createObjectURL(new Blob([bytes])))
      .catch(() => null);
    artCache.set(key, entry);
  }
  return entry;
}

function useGameArt(appId: string | undefined, kind: ArtKind) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    setUrl(null);
    if (!appId) return;
    let live = true;
    void loadArt(appId, kind).then((value) => { if (live) setUrl(value); });
    return () => { live = false; };
  }, [appId, kind]);
  return url;
}

function Icon({ children, size = 16 }: { children: ReactNode; size?: number }) {
  return <svg className="icon" width={size} height={size} viewBox="0 0 24 24" aria-hidden="true">{children}</svg>;
}
const LibraryIcon = () => <Icon size={19}><rect x="4" y="4" width="6.5" height="6.5" rx="1.6" /><rect x="13.5" y="4" width="6.5" height="6.5" rx="1.6" /><rect x="4" y="13.5" width="6.5" height="6.5" rx="1.6" /><rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.6" /></Icon>;
const DownloadIcon = () => <Icon size={19}><path d="M12 4v11m0 0-4.5-4.5M12 15l4.5-4.5M5 20h14" /></Icon>;
const SettingsIcon = () => <Icon size={19}><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.7 1.7 0 0 0 .3 1.8l.1.1a2 2 0 1 1-2.8 2.8l-.1-.1a1.7 1.7 0 0 0-1.8-.3 1.7 1.7 0 0 0-1 1.5V21a2 2 0 1 1-4 0v-.1a1.7 1.7 0 0 0-1.1-1.5 1.7 1.7 0 0 0-1.8.3l-.1.1a2 2 0 1 1-2.8-2.8l.1-.1a1.7 1.7 0 0 0 .3-1.8 1.7 1.7 0 0 0-1.5-1H3a2 2 0 1 1 0-4h.1a1.7 1.7 0 0 0 1.5-1.1 1.7 1.7 0 0 0-.3-1.8l-.1-.1a2 2 0 1 1 2.8-2.8l.1.1a1.7 1.7 0 0 0 1.8.3H9a1.7 1.7 0 0 0 1-1.5V3a2 2 0 1 1 4 0v.1a1.7 1.7 0 0 0 1 1.5 1.7 1.7 0 0 0 1.8-.3l.1-.1a2 2 0 1 1 2.8 2.8l-.1.1a1.7 1.7 0 0 0-.3 1.8V9a1.7 1.7 0 0 0 1.5 1H21a2 2 0 1 1 0 4h-.1a1.7 1.7 0 0 0-1.5 1Z" /></Icon>;
const RefreshIcon = () => <Icon><path d="M19.5 11.5a7.5 7.5 0 1 0-2.2 5.3" /><path d="M19.5 4.5v7h-7" /></Icon>;
const SearchIcon = () => <Icon size={14}><circle cx="11" cy="11" r="6.5" /><path d="m20 20-4.2-4.2" /></Icon>;
const PlayIcon = () => <Icon size={14}><path className="filled" d="M8 5.5v13l10.5-6.5L8 5.5Z" /></Icon>;
const PlusIcon = () => <Icon size={14}><path d="M12 5v14M5 12h14" /></Icon>;
const CaretIcon = () => <Icon size={14}><path d="m6.5 9.5 5.5 5.5 5.5-5.5" /></Icon>;
const MoreIcon = () => <Icon><circle className="filled" cx="5.5" cy="12" r="1.2" /><circle className="filled" cx="12" cy="12" r="1.2" /><circle className="filled" cx="18.5" cy="12" r="1.2" /></Icon>;
const CheckIcon = () => <Icon size={14}><path d="m5 12.5 4.5 4.5L19 7.5" /></Icon>;
const WarnIcon = () => <Icon size={14}><path d="M12 4 2.8 19.5h18.4L12 4Z" /><path d="M12 10v4.5M12 17.2v.1" /></Icon>;
const ShieldIcon = () => <Icon size={14}><path d="M12 3.5 5 6v5.5c0 4.5 3 7.7 7 9 4-1.3 7-4.5 7-9V6l-7-2.5Z" /><path d="m9 12 2.2 2.2L15.5 10" /></Icon>;
const CloseIcon = () => <Icon><path d="M6.5 6.5l11 11M17.5 6.5l-11 11" /></Icon>;
const CopyIcon = () => <Icon size={14}><rect x="9" y="9" width="11" height="11" rx="2" /><path d="M15 9V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h3" /></Icon>;

function Mark() {
  return (
    <svg className="mark" viewBox="96 30 320 410" aria-label="LGMod">
      <path d="M256 128C340 128 396 184 396 258C396 324 342 380 296 410C284 418 270 422 256 422C242 422 228 418 216 410C170 380 116 324 116 258C116 184 172 128 256 128Z" fill="none" strokeWidth="36" strokeLinejoin="round" />
      <path d="M204 134 174 70M308 134 338 70" fill="none" strokeWidth="28" strokeLinecap="round" />
      <circle cx="170" cy="62" r="26" /><circle cx="342" cy="62" r="26" />
      <path d="M164 254C200 244 236 268 240 306C204 310 168 288 164 254Z" />
      <path d="M348 254C312 244 276 268 272 306C308 310 344 288 348 254Z" />
    </svg>
  );
}

function GameListItem({ game, active, detail, tone, onSelect }: { game: GameSummary; active: boolean; detail: string; tone: string; onSelect: () => void }) {
  const header = useGameArt(game.appId, "header");
  return (
    <button className={`game-item ${active ? "active" : ""} ${tone === "idle" ? "unsupported" : ""}`} onClick={onSelect}>
      <span className="game-thumb">{header ? <img src={header} alt="" /> : <span>{game.name.slice(0, 1)}</span>}</span>
      <span className="game-item-text"><strong>{game.name}</strong><small><i className={`tone-dot ${tone}`} />{detail}</small></span>
    </button>
  );
}

function GameHero({ game, compact, badge }: { game: GameSummary; compact: boolean; badge: ReactNode }) {
  const hero = useGameArt(game.appId, "hero");
  const logo = useGameArt(game.appId, "logo");
  return (
    <header className={`hero ${compact ? "compact" : ""}`} style={hero ? { backgroundImage: `url(${hero})` } : undefined} data-tauri-drag-region>
      {logo ? <img className="hero-logo" src={logo} alt={game.name} /> : <h1 className="hero-title">{game.name}</h1>}
      {badge}
    </header>
  );
}

function App() {
  const [status, setStatus] = useState(emptyStatus);
  const [integrationAppId, setIntegrationAppId] = useState("");
  const [games, setGames] = useState<GameSummary[]>([]);
  const [mods, setMods] = useState<ModSummary[]>([]);
  const [conflicts, setConflicts] = useState<ConflictSummary[]>([]);
  const [preparation, setPreparation] = useState<PreparationSummary>(emptyPreparation);
  const [session, setSession] = useState<SessionSummary>(emptySession);
  const [settings, setSettings] = useState<SettingsDecision[]>([]);
  const [steamConfigured, setSteamConfigured] = useState(false);
  const [showSteamSetup, setShowSteamSetup] = useState(false);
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
  const [sourceBusy, setSourceBusy] = useState<string | null>(null);
  const [sourceError, setSourceError] = useState<{ modId: string; message: string } | null>(null);
  const [selectedAppId, setSelectedAppId] = useState<string | null>(null);
  const [tab, setTab] = useState<GameTab>("overview");
  const [modFilter, setModFilter] = useState<ModFilter>("all");
  const [columnPrefs, setColumnPrefs] = useState(() => {
    try { return normaliseModColumns(JSON.parse(localStorage.getItem("lgmod.modColumns.v1") || "null")); }
    catch { return normaliseModColumns(); }
  });
  const [columnsOpen, setColumnsOpen] = useState(false);
  const columnResize = useRef<{id: ColumnId; x: number; width: number} | null>(null);
  useEffect(() => {
    try { localStorage.setItem("lgmod.modColumns.v1", JSON.stringify(columnPrefs)); }
    catch { /* The view remains usable when webview storage is unavailable. */ }
  }, [columnPrefs]);
  useEffect(() => {
    if (!columnsOpen) return;
    const close = (event: MouseEvent) => { if (!(event.target as Element).closest(".column-options,.columns-button")) setColumnsOpen(false); };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [columnsOpen]);
  const [query, setQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const searchInput = useRef<HTMLInputElement>(null);
  const searchButton = useRef<HTMLButtonElement>(null);
  const searchWasOpen = useRef(false);
  const [addGameOpen, setAddGameOpen] = useState(false);
  const [addingGame, setAddingGame] = useState(false);
  const [addGameMessage, setAddGameMessage] = useState("");
  const [addedGame, setAddedGame] = useState<GameSummary | null>(null);
  const addGameDialog = useRef<HTMLElement>(null);
  const [menu, setMenu] = useState<"play" | "more" | null>(null);
  const [reportOpen, setReportOpen] = useState(false);
  const [section, setSection] = useState<"library" | "settings">("library");
  const [preferences, setPreferences] = useState<DesktopPreferences | null>(null);
  const [renderer, setRenderer] = useState<DesktopPreferences["preferences"]["renderer"]>("auto");
  const [settingsMessage, setSettingsMessage] = useState("");
  const [outputSessions, setOutputSessions] = useState<RetainedSession[]>([]);
  const [outputSession, setOutputSession] = useState("");
  const [outputCategory, setOutputCategory] = useState("all");
  const [outputQuery, setOutputQuery] = useState("");
  const [outputLoading, setOutputLoading] = useState(false);
  const [outputError, setOutputError] = useState("");
  const [outputText, setOutputText] = useState<{path: string; text: string; truncated: boolean} | null>(null);
  const outputRequest = useRef(0);
  const [mappingDraft, setMappingDraft] = useState<Record<string, string>>({});
  const [mappingEditor, setMappingEditor] = useState(false);
  const [mappingValidated, setMappingValidated] = useState(true);
  const [archiveQuery, setArchiveQuery] = useState("");
  const [archiveLimit, setArchiveLimit] = useState(100);
  const archiveLock = useRef(false);

  const openSearch = useCallback(() => {
    setSection("library"); setSearchOpen(true);
    searchInput.current?.focus(); searchInput.current?.select();
  }, []);
  useEffect(() => {
    if (section !== "library") return;
    if (searchOpen) { searchInput.current?.focus(); searchInput.current?.select(); }
    else if (searchWasOpen.current) searchButton.current?.focus();
    searchWasOpen.current = searchOpen;
  }, [searchOpen, section]);
  useEffect(() => {
    const find = (event: KeyboardEvent) => {
      if ((event.ctrlKey || event.metaKey) && !event.altKey && event.key.toLowerCase() === "f") {
        event.preventDefault();
        if (!document.querySelector('[aria-modal="true"]')) openSearch();
      }
    };
    document.addEventListener("keydown", find);
    return () => document.removeEventListener("keydown", find);
  }, [openSearch]);
  useEffect(() => {
    if (!addGameOpen) return;
    const opener = document.activeElement;
    const dialog = addGameDialog.current;
    dialog?.querySelector<HTMLButtonElement>("button")?.focus();
    const keyboard = (event: KeyboardEvent) => {
      if (!dialog) return;
      if (event.key === "Escape" && dialog.getAttribute("aria-busy") !== "true") { event.preventDefault(); setAddGameOpen(false); }
      if (event.key !== "Tab") return;
      const buttons = [...dialog.querySelectorAll<HTMLButtonElement>("button:not(:disabled)")];
      const target = event.shiftKey ? buttons.at(-1) : buttons[0];
      if ((!event.shiftKey && document.activeElement === buttons.at(-1)) || (event.shiftKey && document.activeElement === buttons[0])) { event.preventDefault(); target?.focus(); }
    };
    document.addEventListener("keydown", keyboard);
    return () => { document.removeEventListener("keydown", keyboard); if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, [addGameOpen]);

  useEffect(() => {
    if (section !== "settings") return;
    void invoke<DesktopPreferences>("desktop_preferences").then(value => { setPreferences(value); setRenderer(value.preferences.renderer); }).catch(error => setSettingsMessage(String(error)));
  }, [section]);
  const loadOutputs = useCallback(async () => {
    setOutputLoading(true); setOutputError("");
    try { const value = await invoke<RetainedSession[]>("retained_outputs"); setOutputSessions(value); setOutputSession(current => value.some(item => item.id === current) ? current : value[0]?.id ?? ""); }
    catch (error) { setOutputError(String(error)); }
    finally { setOutputLoading(false); }
  }, []);
  useEffect(() => { if (tab === "outputs") void loadOutputs(); }, [tab, loadOutputs]);

  const refresh = useCallback(async () => {
    setLoading(true);
    try {
      const snapshot = await invoke<LibrarySnapshot>("library_snapshot");
      setStatus(snapshot.daemon);
      if (!snapshot.daemon.connected || !snapshot.daemon.compatible) return;
      setIntegrationAppId(snapshot.integrationAppId);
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

  useEffect(() => {
    if (!menu) return;
    const close = (event: MouseEvent) => { if (!(event.target as Element).closest("[data-menu]")) setMenu(null); };
    document.addEventListener("mousedown", close);
    return () => document.removeEventListener("mousedown", close);
  }, [menu]);

  useEffect(() => {
    const dismiss = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      setMenu(null);
      setColumnsOpen(false);
      setModDetails(null);
      setReportOpen(false);
      outputRequest.current++; setOutputText(null);
    };
    document.addEventListener("keydown", dismiss);
    return () => document.removeEventListener("keydown", dismiss);
  }, []);

  useEffect(() => {
    if (!modDetails) return;
    const opener = document.activeElement;
    document.querySelector<HTMLInputElement>(".drawer [name='mod-detail-name']")?.focus();
    return () => { if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, [modDetails?.mod.id]);

  useEffect(() => { if (modDetails) setDetailName(modDetails.mod.name); }, [modDetails?.mod.id, modDetails?.mod.name]);

  const healthy = status.connected && status.compatible;
  let sessionReport: SessionReport | null = null;
  try { sessionReport = session.reportJson ? JSON.parse(session.reportJson) as SessionReport : null; } catch { /* Report errors are surfaced by the daemon. */ }
  const settingsBlocked = settings.some((decision) => decision.state === "incompatible" || decision.state === "error");
  const launchBlocker = explainLaunchBlocker({ healthy, busy: busyAction !== null, prepared: preparation.prepared, settingsBlocked, steamConfigured });
  const sessionDisplay = sessionView(session);
  const reportDisplay = sessionReport ? reportView(sessionReport) : null;
  const reportInfo = sessionReport ? reportContext(sessionReport, session) : null;
  const game = games.find((item) => item.appId === selectedAppId) ?? games.find((item) => item.appId === integrationAppId) ?? games[0];
  const integrated = Boolean(game) && game.appId === integrationAppId;
  const statusFor = (item: GameSummary) => gameStatus({
    integrated: item.appId === integrationAppId, healthy, session, preparing: busyAction === "prepare", prepared: preparation.prepared, settingsBlocked, steamConfigured, diagnosticsFailed: reportDisplay?.tone === "error",
  });
  const enabledCount = mods.filter((item) => item.enabled).length;
  const activeTab: GameTab = integrated ? tab : "overview";

  const resetSettings = async (decision: SettingsDecision) => {
    if (!window.confirm(`Use default settings for ${decision.name}? Previous captured settings will be retained, not deleted.`)) return;
    setBusyAction("settings");
    try { await invoke("reset_owner_settings", { owner: decision.owner }); await refresh(); }
    catch (error) { setArchiveError(String(error)); } finally { setBusyAction(null); }
  };
  const openFolder = async (kind: string) => {
    try { await invoke("open_managed_folder", {kind}); } catch (error) { setArchiveError(String(error)); }
  };
  const chooseGame = async () => {
    setAddGameMessage(""); setAddingGame(true);
    try {
      const selected = await open({directory: true, multiple: false, title: "Choose the installed game folder inside steamapps/common"});
      if (!selected || Array.isArray(selected)) return;
      const added = await invoke<GameSummary>("add_game", {path: selected});
      setAddedGame(added);
      setAddGameMessage(`${added.name} is registered. No files were changed in its installation.`);
      await refresh();
    } catch (error) { setAddGameMessage(String(error)); }
    finally { setAddingGame(false); }
  };
  const savePreferences = async () => {
    setSettingsMessage(""); setBusyAction("preferences");
    try { await invoke("save_desktop_preferences", {preferences: {renderer}}); setPreferences(current => current ? {...current, preferences: {renderer}} : current); setSettingsMessage("Saved. Close and reopen LGMod to apply the renderer preference; the game and daemon are not restarted."); }
    catch (error) { setSettingsMessage(String(error)); }
    finally { setBusyAction(null); }
  };
  useEffect(() => { outputRequest.current++; setOutputText(null); }, [outputSession]);
  const inspectOutput = async (file: RetainedFile) => {
    const request = ++outputRequest.current;
    setOutputText(null); setOutputError("");
    try { const value = await invoke<{text: string; truncated: boolean}>("preview_retained_file", {sessionId: outputSession, path: file.path}); if (request === outputRequest.current) setOutputText({path: file.path, ...value}); }
    catch (error) { if (request === outputRequest.current) setOutputError(String(error)); }
  };
  const exportReport = async () => {
    try {
      const path = await save({ defaultPath: `lgmod-session-${session.id}.json`, filters: [{ name: "JSON report", extensions: ["json"] }] });
      if (path) await invoke("export_session_report", { path });
    } catch (error) { setArchiveError(String(error)); }
  };

  const loadArchive = useCallback(async (selected: string) => {
    if (archiveLock.current) return;
    archiveLock.current = true;
    setArchiveError(null);
    setInspecting(true);
    try {
      const nextPreview = await invoke<ArchivePreview>("preview_archive", { path: selected });
      setPreview(nextPreview);
      setModName(nextPreview.suggestedName);
      setMappingDraft(Object.fromEntries(nextPreview.files.map(file => [file.sourcePath, file.destination || ""])));
      setMappingValidated(true); setMappingEditor(false); setArchiveQuery(""); setArchiveLimit(100);
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      archiveLock.current = false;
      setInspecting(false);
    }
  }, []);

  const chooseArchive = useCallback(async () => {
    try {
      const selected = await open({multiple: false, directory: false, title: `Choose a ${game?.name ?? "game"} mod archive`, filters: [{name: "Mod archives", extensions: ["zip", "7z", "rar", "ZIP", "7Z", "RAR"]}]});
      if (selected && !Array.isArray(selected)) await loadArchive(selected);
    } catch (error) { setArchiveError(String(error)); }
  }, [game?.name, loadArchive]);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let stopped = false;
    let unlisten: (() => void) | undefined;
    try {
      void getCurrentWebview().onDragDropEvent(event => {
        // Linux/WebKit can report pathless hover events without a file drag.
        // Only an actual drop may initiate import; hover must never cover the UI.
        if (stopped || event.payload.type !== "drop") return;
        const allowed = section === "library" && integrated && healthy && !session.present && !busyAction && !inspecting && !preview && !addGameOpen;
        if (!allowed) { setArchiveError("Finish the current session or operation and close any import dialog before dropping a mod into its game."); return; }
        const paths = event.payload.paths;
        if (paths.length !== 1 || !/\.(zip|7z|rar)$/i.test(paths[0])) { setArchiveError("Drop one ZIP, 7z or RAR mod archive at a time."); return; }
        void loadArchive(paths[0]);
      }).then(dispose => { if (stopped) dispose(); else unlisten = dispose; }).catch(() => { /* File picker remains available without native drag events. */ });
    } catch { /* Browser preview has no native webview. */ }
    return () => { stopped = true; unlisten?.(); };
  }, [section, integrated, healthy, session.present, busyAction, inspecting, preview, addGameOpen, loadArchive]);

  const validateMappings = async () => {
    if (!preview) return;
    setInspecting(true); setArchiveError(null);
    try {
      const next = await invoke<ArchivePreview>("preview_archive", {path: preview.archivePath, mappings: Object.entries(mappingDraft).map(([sourcePath, destination]) => ({sourcePath, destination}))});
      if (next.sha256 !== preview.sha256) throw new Error("The archive changed. Close this dialog and select it again.");
      setPreview(next); setMappingValidated(true);
    } catch (error) { setArchiveError(String(error)); setMappingValidated(false); }
    finally { setInspecting(false); }
  };

  const importArchive = useCallback(async () => {
    if (!preview || !preview.canImport || !modName.trim() || !mappingValidated) return;
    setInstalling(true);
    setBusyAction("import");
    setArchiveError(null);
    try {
      let current = await invoke<OperationSummary>("start_import", {
        path: preview.archivePath,
        expectedSha256: preview.sha256,
        name: modName.trim(),
        mappings: Object.entries(mappingDraft).map(([sourcePath, destination]) => ({sourcePath, destination})),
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
  }, [modName, preview, refresh, mappingDraft, mappingValidated]);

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

  const identifySources = useCallback(async () => {
    setBusyAction("identify_sources");
    setArchiveError(null);
    try {
      let current = await invoke<OperationSummary>("identify_nexus_sources", { refresh: false });
      window.localStorage.setItem(pendingOperationKey, current.id);
      setOperation(current);
      while (current.state === "queued" || current.state === "running") {
        await new Promise(resolve => window.setTimeout(resolve, 300));
        current = await invoke<OperationSummary>("operation_status", { operationId: current.id });
        setOperation(current);
      }
      window.localStorage.removeItem(pendingOperationKey);
      if (current.state === "failed") throw new Error(current.error || current.message);
      await refresh();
      setModDetails(null);
    } catch (error) { setArchiveError(String(error)); }
    finally { setBusyAction(null); }
  }, [refresh]);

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

  const updateNexusSource = async (fileId: number) => {
    if (!modDetails || sourceBusy) return;
    const modId = modDetails.mod.id;
    setSourceBusy(modId);
    setSourceError(null);
    try {
      const nexus = await invoke<NexusSource>("select_nexus_source", { modId, fileId });
      setModDetails(current => current?.mod.id === modId ? { ...current, nexus } : current);
      const details = await invoke<ModDetails>("get_mod", { modId });
      setModDetails(current => current?.mod.id === modId ? details : current);
      await refresh();
    } catch (error) {
      setSourceError({ modId, message: String(error) });
    } finally { setSourceBusy(null); }
  };

  const openNexusMod = async (fileId: number) => {
    if (!modDetails) return;
    try { await invoke("open_nexus_mod", { modId: modDetails.mod.id, fileId }); }
    catch (error) { setSourceError({ modId: modDetails.mod.id, message: String(error) }); }
  };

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

  const playModded = useCallback(async (diagnosticLogging: boolean) => {
    setBusyAction("launch");
    setArchiveError(null);
    try {
      const next = await invoke<SessionSummary>("launch_modded", { diagnosticLogging });
      setSession(next);
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
      await refresh();
    } finally { setBusyAction(null); }
  }, [refresh]);

  const saveModName = useCallback(async () => {
    if (!modDetails || !detailName.trim()) return;
    setBusyAction(modDetails.mod.id);
    try {
      const updated = await invoke<ModSummary>("rename_mod", { modId: modDetails.mod.id, name: detailName.trim() });
      setModDetails(current => current?.mod.id === updated.id ? { ...current, mod: updated } : current);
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

  const setSteamConfirmed = (confirmed: boolean) => {
    setSteamConfigured(confirmed);
    if (confirmed) window.localStorage.setItem("lgmod.steamLaunchOptions", session.launchOptions);
    else window.localStorage.removeItem("lgmod.steamLaunchOptions");
    setShowSteamSetup(false);
  };
  const copyLaunchOptions = () => void navigator.clipboard.writeText(session.launchOptions).catch(() => setArchiveError("Automatic copy is unavailable. Select the command and copy it manually."));
  const selectGame = (appId: string) => { setSelectedAppId(appId); setModDetails(null); setMenu(null); setReportOpen(false); outputRequest.current++; setOutputText(null); };
  const openTab = (next: GameTab) => { setTab(next); setMenu(null); outputRequest.current++; setOutputText(null); };

  const operationPercent = operation?.totalUnits ? Math.min(100, Math.round(operation.completedUnits / operation.totalUnits * 100)) : 0;
  const preparing = busyAction === "prepare";
  const verified = verification?.valid && verification.generationId === preparation.generationId;
  const visibleGames = games.filter((item) => item.name.toLowerCase().includes(query.trim().toLowerCase()));
  const moddedGames = visibleGames.filter((item) => item.appId === integrationAppId);
  const detectedGames = visibleGames.filter((item) => item.appId !== integrationAppId);
  const visibleMods = sortMods(mods.filter((item) => modFilter === "enabled" ? item.enabled : modFilter === "disabled" ? !item.enabled : true), columnPrefs.sort);
  const conflictsFor = (modId: string) => conflicts.filter((conflict) => conflict.providers.some((provider) => provider.modId === modId)).length;
  const modState = (item: ModSummary) => session.present
    ? session.state === "recovery_required" ? "Recovery needed" : session.state === "preparing" ? "Preparing…" : session.state === "draining" ? "Cleaning up…" : "Mounted"
    : busyAction === item.id ? "Saving…" : item.enabled ? "Enabled" : "Disabled";
  const planSummary = preparing ? `Preparing · ${operationPercent}%` : preparation.prepared ? `${preparation.entryCount} files` : preparation.generationId ? "Out of date" : "Not prepared";

  const listItem = (item: GameSummary) => {
    const itemStatus = statusFor(item);
    const detail = item.appId === integrationAppId ? itemStatus.label : item.runtime || item.platform;
    return <GameListItem key={item.appId} game={item} active={item.appId === game?.appId} detail={detail} tone={itemStatus.tone} onSelect={() => selectGame(item.appId)} />;
  };

  const modToggle = (item: ModSummary) => (
    <button type="button" role="switch" aria-checked={item.enabled} aria-label={`${item.enabled ? "Disable" : "Enable"} ${item.name}`} className={item.enabled ? "toggle on" : "toggle"} disabled={busyAction === item.id || session.present} onClick={(event) => { event.stopPropagation(); void toggleMod(item); }} />
  );

  const playControls = () => {
    if (session.present) return (
      <button className="button large" onClick={() => void toggleActivation()} disabled={!healthy || busyAction !== null || !sessionDisplay.canDeactivate} title={sessionDisplay.hint}>
        {busyAction === "activation" ? "Cleaning up…" : session.state === "recovery_required" ? "Recover session" : sessionDisplay.canDeactivate ? "Deactivate" : sessionDisplay.label}
      </button>
    );
    const canInspect = healthy && busyAction === null && preparation.prepared;
    return (
      <div className="split" data-menu>
        <button className="button primary large" onClick={() => void playModded(false)} disabled={Boolean(launchBlocker)} title={launchBlocker}><PlayIcon />{busyAction === "launch" ? "Starting…" : "Play modded"}</button>
        <button className={`button primary large caret ${launchBlocker ? "subdued" : ""}`} aria-label="More launch options" aria-expanded={menu === "play"} disabled={!canInspect} onClick={() => setMenu(menu === "play" ? null : "play")}><CaretIcon /></button>
        {menu === "play" && <div className="menu" role="menu">
          <button role="menuitem" disabled={Boolean(launchBlocker)} onClick={() => { setMenu(null); void playModded(true); }}>Play with DLL diagnostics<small>Proton DLL-loading log for this launch only; may be large</small></button>
          <button role="menuitem" onClick={() => { setMenu(null); void toggleActivation(); }}>Inspect projection only<small>Mount the modded view without launching</small></button>
        </div>}
      </div>
    );
  };

  const moreMenu = () => (
    <div className="menu-anchor" data-menu>
      <button className="button icon large" aria-label="More game actions" aria-expanded={menu === "more"} onClick={() => setMenu(menu === "more" ? null : "more")}><MoreIcon /></button>
      {menu === "more" && <div className="menu" role="menu">
        <button role="menuitem" disabled={!healthy || mods.length === 0 || busyAction !== null || sourceBusy !== null} onClick={() => { setMenu(null); void identifySources(); }}>Identify Nexus sources<small>All installed mods in one operation; sends archive hashes, not files. No game scan.</small></button>
        <button role="menuitem" disabled={!healthy || mods.length === 0 || busyAction !== null || session.present} onClick={() => { setMenu(null); void prepareMods(); }}>Prepare again<small>Rebuild the plan; an unchanged game reuses the cached baseline</small></button>
        <button role="menuitem" disabled={!preparation.prepared || busyAction !== null} onClick={() => { setMenu(null); void verifyPlan(); }}>Verify plan<small>Re-check the plan and mod payloads</small></button>
        {session.launchOptions && <button role="menuitem" onClick={() => { setMenu(null); setShowSteamSetup(true); openTab("overview"); }}>Steam launch command</button>}
        {sessionReport && <button role="menuitem" onClick={() => { setMenu(null); setReportOpen(true); }}>Last session report</button>}
      </div>}
    </div>
  );

  const planBar = () => (
    <div className="plan-bar">
      {preparing ? <>
        <span className="spinner" /><span>{operation?.message || "Preparing projection…"}</span>
        <span className="progress"><i style={{ width: `${operationPercent}%` }} /></span>
        <span className="mono muted">{operation?.totalUnits ? `${formatBytes(operation.completedUnits)} of ${formatBytes(operation.totalUnits)}` : "Reusing the cached baseline when possible…"}</span>
        <span className="spacer" />
        <button className="button small" disabled={operation?.cancelRequested} onClick={() => void cancelCurrentOperation()}>{operation?.cancelRequested ? "Cancelling…" : "Cancel"}</button>
      </> : preparation.prepared ? <>
        <span className="ok-text">{verified ? <ShieldIcon /> : <CheckIcon />}{preparation.entryCount} mod files{verified ? " · verified" : ""}</span>
        <span className="muted">· build {preparation.gameBuildId} · {formatBytes(preparation.baselineTotalSize)} baseline cached</span>
        <span className="spacer" />
        <button className="button small ghost" disabled={busyAction !== null} onClick={() => void verifyPlan()}>{busyAction === "verify" ? "Verifying…" : "Verify plan"}</button>
      </> : <>
        <span className="warn-text"><WarnIcon />{preparation.generationId ? "Enabled mods or conflict choices changed since the last prepare" : "The launch plan hasn’t been prepared yet"}</span>
        <span className="spacer" />
        <button className="button small primary" disabled={!healthy || mods.length === 0 || busyAction !== null || session.present} onClick={() => void prepareMods()}>Prepare</button>
      </>}
    </div>
  );

  const overviewPanels = overviewVisibility({sessionPresent: session.present, importing: busyAction === "import" && !preview, hasLaunchOptions: Boolean(session.launchOptions), settingsCount: settings.length, hasReport: Boolean(sessionReport)});
  const overview = () => (
    <div className="overview">
      <div className="stack">
        {overviewPanels.session && <section className={`card session ${sessionDisplay.tone}`}>
          <div className="card-head"><i className={`tone-dot ${sessionDisplay.tone}`} /><strong>{sessionDisplay.label}</strong></div>
          <p className="muted">{sessionDisplay.hint}</p>
          {session.error && <p className="error-text">{session.error}</p>}
          <details><summary>Projection and captured files</summary><code>{session.mountRoot}</code><code>{session.outputRoot}</code></details>
        </section>}
        {overviewPanels.import && <section className="card">
          <div className="card-head"><span className="spinner" /><strong>{operation?.message || "Resuming archive import…"}</strong><span className="spacer" /><button className="button small" disabled={operation?.cancelRequested} onClick={() => void cancelCurrentOperation()}>{operation?.cancelRequested ? "Cancelling…" : "Cancel"}</button></div>
          <span className="progress"><i style={{ width: `${operationPercent}%` }} /></span>
        </section>}
        {overviewPanels.plan && <section className="card">
          <div className="card-head"><strong>Launch plan</strong></div>
          {preparing ? <><p className="muted">{operation?.message || "Preparing projection…"} · {operationPercent}%</p><span className="progress"><i style={{ width: `${operationPercent}%` }} /></span></>
            : preparation.prepared ? <p className="ok-text">{verified ? <ShieldIcon /> : <CheckIcon />}{preparation.entryCount} mod files · baseline {formatBytes(preparation.baselineTotalSize)} cached{verified ? " · verified" : ""}</p>
            : <p className="warn-text"><WarnIcon />{preparation.generationId ? "Out of date — prepare again before playing." : "Not prepared yet."}</p>}
        </section>}
        {overviewPanels.steam && <section className="card">
          <div className="card-head"><strong>Steam launch</strong>{steamConfigured && !showSteamSetup && <><span className="spacer" /><button className="button small ghost" onClick={() => setShowSteamSetup(true)}>Show</button></>}</div>
          {steamConfigured && !showSteamSetup ? <p className="ok-text"><CheckIcon />Launch options set in Steam</p> : <div className="steam-setup">
            <p className="muted">Steam → {game?.name ?? "the game"} → Properties → Launch Options. Wrap %command% and keep any existing arguments.</p>
            <div className="command"><input aria-label="Steam launch options" readOnly value={session.launchOptions} onFocus={(event) => event.target.select()} /><button className="button small ghost icon" aria-label="Copy launch command" onClick={copyLaunchOptions}><CopyIcon /></button></div>
            <div className="row">{steamConfigured ? <button className="button small ghost" onClick={() => setSteamConfirmed(false)}>I removed it</button> : <button className="button small" onClick={() => setSteamConfirmed(true)}><CheckIcon />I’ve added it</button>}{showSteamSetup && <button className="button small ghost" onClick={() => setShowSteamSetup(false)}>Hide</button>}</div>
          </div>}
        </section>}
        {overviewPanels.settings && <section className="card">
          <div className="card-head"><strong>{settingsBlocked ? "Settings need attention" : "Retained settings"}</strong></div>
          {settings.map((decision) => {
            const blocked = decision.state === "incompatible" || decision.state === "error";
            return <div className={`setting-row ${blocked ? "blocked" : ""}`} key={decision.owner || decision.name}>
              <div><strong>{decision.name}</strong><small>{blocked ? decision.reason : decision.state}</small></div>
              {(decision.state === "compatible" || decision.state === "incompatible") && <button className="button small ghost" disabled={session.present || busyAction !== null} onClick={() => void resetSettings(decision)}>Use defaults</button>}
            </div>;
          })}
        </section>}
        {overviewPanels.report && sessionReport && reportDisplay && <section className="card">
          <div className="card-head"><strong>{reportInfo?.label}</strong><span className="spacer" /><button className="button small ghost" onClick={() => setReportOpen(true)}>Report</button></div>
          <p className="report-context muted">{reportInfo?.savedAt}<br />{reportInfo?.policyLabel}</p>
          <div className="report-line"><i className={`tone-dot ${reportDisplay.tone}`} /><div><strong>{reportDisplay.title}</strong><small>{reportDisplay.detail}</small></div></div>
        </section>}
      </div>
    </div>
  );

  const shownColumns = modColumns.filter(column => columnPrefs.visible.includes(column.id));
  const modGrid = `36px ${shownColumns.map(column => column.id === "name" && !columnPrefs.fixedName ? `minmax(${columnPrefs.widths.name}px, 1fr)` : `${columnPrefs.widths[column.id]}px`).join(" ")} 32px`;
  const resizeModColumn = (id: ColumnId, width: number) => setColumnPrefs(current => ({...current, fixedName: id === "name" || current.fixedName, widths: {...current.widths, [id]: columnWidth(id, width)}}));
  const openModPage = async (id: string) => {
    try { await invoke("open_mod_nexus_page", {modId: id}); }
    catch (error) { setArchiveError(String(error)); }
  };
  const modCell = (item: ModSummary, column: ColumnId) => {
    if (column === "name") return <div className="mod-name-cell">
      {item.nexusModId > 0 ? <a className="mod-name nexus-link" href={`https://www.nexusmods.com/cyberpunk2077/mods/${item.nexusModId}`} title={`Open ${item.name} on Nexus Mods`} onClick={event => { event.preventDefault(); void openModPage(item.id); }}><strong>{item.name}</strong></a>
        : <button className="mod-name" onClick={() => void inspectMod(item.id)} aria-label={`Inspect ${item.name}`}><strong>{item.name}</strong></button>}
      {conflictsFor(item.id) > 0 && <em className="conflict-badge" title="Shares files with another mod">Shared</em>}
    </div>;
    if (column === "installed") return <span title={item.installedAt ? new Date(item.installedAt * 1000).toLocaleString() : "Installation date unavailable"}>{item.installedAt ? new Intl.DateTimeFormat(undefined, {year:"numeric",month:"short",day:"numeric"}).format(item.installedAt * 1000) : "—"}</span>;
    if (column === "files") return item.fileCount;
    if (column === "version") return item.sourceVersion || "—";
    if (column === "state") return <span className={`mod-state ${item.enabled ? "on" : ""}`}>{modState(item)}</span>;
    if (column === "source") return item.nexusModId > 0 ? "Nexus Mods" : "Manual";
    if (column === "format") return item.archiveFormat?.toUpperCase() || "—";
    if (column === "archive") return <span className="mono" title={item.archiveHash}>{item.archiveHash}</span>;
    if (column === "nexus") return item.nexusModId || "—";
    return <span className="mono" title={item.id}>{item.id}</span>;
  };

  const modsTab = () => mods.length === 0
    ? <div className="empty"><strong>No mods yet</strong><span>ZIP, 7z and RAR archives — LGMod previews every destination before import.</span></div>
    : <div className="mod-table">
      {columnsOpen && <section className="column-options" role="dialog" aria-label="Mod table columns" aria-modal="false">
        <div className="card-head"><strong>Columns</strong><span className="spacer" /><button className="button icon small ghost" aria-label="Close column settings" onClick={() => setColumnsOpen(false)}><CloseIcon /></button></div>
        {modColumns.map(column => <label key={column.id}><input type="checkbox" checked={columnPrefs.visible.includes(column.id)} disabled={column.id === "name"} onChange={event => setColumnPrefs(current => normaliseModColumns({...current, visible: event.target.checked ? [...current.visible, column.id] : current.visible.filter(id => id !== column.id)}))} />{column.label}</label>)}
        <small className="muted">Drag header dividers to resize, or focus one and use the arrow keys. Extra columns can be scrolled horizontally.</small>
        <button className="button small" onClick={() => setColumnPrefs(normaliseModColumns())}>Reset columns</button>
      </section>}
      <div className="mod-table-scroll" tabIndex={0} aria-label="Installed mod table; scroll horizontally for additional columns" onKeyDown={event => { if (event.target !== event.currentTarget || !["ArrowLeft","ArrowRight"].includes(event.key)) return; event.preventDefault(); event.currentTarget.scrollBy({left: event.key === "ArrowLeft" ? -80 : 80}); }}>
      <div role="table" aria-label="Installed mods" style={{minWidth: 108 + shownColumns.reduce((total, column) => total + columnPrefs.widths[column.id], 0)}}>
        <div className="mod-head" role="row" style={{gridTemplateColumns: modGrid}}><span role="columnheader" aria-label="Enabled" />
          {shownColumns.map(column => <div className="mod-column-head" role="columnheader" key={column.id} aria-sort={columnPrefs.sort?.column === column.id ? columnPrefs.sort.direction === "asc" ? "ascending" : "descending" : "none"}><button className="column-sort" title={`Sort by ${column.label}${column.id === "installed" && columnPrefs.sort?.column !== column.id ? ": newest first" : ""}`} onClick={() => setColumnPrefs(current => ({...current, sort: nextModSort(current.sort, column.id)}))}>{column.label}{columnPrefs.sort?.column === column.id && <span aria-hidden="true">{columnPrefs.sort.direction === "asc" ? "↑" : "↓"}</span>}</button><span className="column-resize" role="separator" aria-label={`Resize ${column.label} column`} aria-orientation="vertical" aria-valuemin={column.min} aria-valuemax={column.max} aria-valuenow={columnPrefs.widths[column.id]} tabIndex={0}
            onPointerDown={event => { if (event.button !== 0) return; event.preventDefault(); columnResize.current = {id: column.id, x: event.clientX, width: event.currentTarget.parentElement!.getBoundingClientRect().width}; event.currentTarget.setPointerCapture(event.pointerId); }}
            onPointerMove={event => { const resizing = columnResize.current; if (resizing?.id === column.id) resizeModColumn(column.id, resizing.width + event.clientX - resizing.x); }}
            onPointerUp={event => { columnResize.current = null; if (event.currentTarget.hasPointerCapture(event.pointerId)) event.currentTarget.releasePointerCapture(event.pointerId); }}
            onPointerCancel={() => { columnResize.current = null; }} onLostPointerCapture={() => { columnResize.current = null; }}
            onDoubleClick={() => resizeModColumn(column.id, column.width)}
            onKeyDown={event => { if (!["ArrowLeft","ArrowRight","Home","End"].includes(event.key)) return; event.preventDefault(); const width = event.currentTarget.parentElement!.getBoundingClientRect().width; resizeModColumn(column.id, event.key === "Home" ? column.min : event.key === "End" ? column.max : width + (event.key === "ArrowLeft" ? -1 : 1) * (event.shiftKey ? 50 : 10)); }} /></div>)}
          <span role="columnheader"><button className="button icon small ghost columns-button" aria-label="Choose mod columns" aria-expanded={columnsOpen} onClick={() => setColumnsOpen(value => !value)}><SettingsIcon /></button></span>
        </div>
        {visibleMods.map((item) => <div role="row" className={`mod-row ${item.enabled ? "" : "off"} ${modDetails?.mod.id === item.id ? "selected" : ""}`} key={item.id} style={{gridTemplateColumns: modGrid}}>
          <span role="cell">{modToggle(item)}</span>
          {shownColumns.map(column => <div role="cell" className={`mod-cell mod-cell-${column.id}`} key={column.id}>{modCell(item, column.id)}</div>)}
          <span role="cell"><button className="button icon small ghost" aria-label={`View details for ${item.name}`} title="Mod details" onClick={() => void inspectMod(item.id)}><MoreIcon /></button></span>
        </div>)}
      </div></div>
    </div>;

  const conflictsTab = () => conflicts.length === 0
    ? <div className="empty"><strong>No overlapping files</strong><span>Every enabled mod writes its own paths.</span></div>
    : <div className="conflict-list">
      <p className="muted">When mods ship the same file, the selected mod’s copy is projected. Changing a choice means preparing again.</p>
      {conflicts.map((conflict) => <div className="conflict-row" key={conflict.destination}>
        <div><strong title={conflict.destination}>{conflict.destination}</strong><small>{conflict.providers.map((provider) => provider.modName).join(" · ")}</small></div>
        <select aria-label={`File used for ${conflict.destination}`} value={conflict.winnerModId} disabled={busyAction === conflict.destination || session.present} onChange={(event) => void chooseWinner(conflict.destination, event.target.value)}>{conflict.providers.map((provider) => <option value={provider.modId} key={provider.modId}>{provider.modName}</option>)}</select>
      </div>)}
    </div>;

  const settingsPage = () => <div className="settings-page">
    <h1>Settings</h1><p className="muted">Local preferences and LGMod-managed paths. Nexus is not connected.</p>
    <section className="card"><div className="card-head"><strong>Renderer</strong></div>
      <label className="field"><span>Desktop renderer (applies on next app start)</span><select value={renderer} onChange={event => setRenderer(event.target.value as typeof renderer)} disabled={!preferences || busyAction !== null}><option value="auto">Automatic — use the reliable fallback when needed</option><option value="xwayland">XWayland compatibility mode</option><option value="native-wayland">Native Wayland (experimental)</option></select></label>
      <p className="muted">Current backend: {preferences?.effectiveBackend ?? "loading…"}. If native Wayland fails, launch with LGM_RENDERER_APPLIED=1 GDK_BACKEND=x11, then switch back here.</p>
      <button className="button primary" disabled={!preferences || renderer === preferences.preferences.renderer || busyAction !== null} onClick={() => void savePreferences()}>Save preference</button>
      {settingsMessage && <p role="status">{settingsMessage}</p>}
    </section>
    <section className="card"><div className="card-head"><strong>Storage</strong></div>
      <p className="muted">Paths are informational. Relocation needs a safe migration of the registry and saved generations; changing these silently would strand existing mods.</p>
      {preferences && ([['Data and registry', preferences.dataPath, 'data'], ['Immutable mod store', preferences.storePath, 'store'], ['Original archives', preferences.archivesPath, 'archives'], ['Captured output', preferences.outputsPath, 'outputs']] as const).map(([label, path, kind]) => <div className="path-setting" key={kind}><label className="field"><span>{label}</span><input readOnly value={path} onFocus={event => event.target.select()} /></label><button className="button small" onClick={() => void openFolder(kind)}>Open folder</button></div>)}
    </section>
    <section className="card"><div className="card-head"><strong>Game paths</strong></div><p className="muted">Detected from Steam. Manual game-path overrides are not enabled yet.</p>
      {games.map(item => <label className="field" key={item.appId}><span>{item.name} · {item.runtime}</span><input readOnly value={item.installPath} onFocus={event => event.target.select()} /></label>)}
      <details><summary>Steam discovery roots and preferences file</summary>{preferences?.steamRoots.map(path => <code key={path}>{path}</code>)}<code>{preferences?.configPath}</code></details>
    </section>
  </div>;

  const outputsTab = () => {
    const selected = outputSessions.find(item => item.id === outputSession);
    const files = selected?.files.filter(file => (outputCategory === "all" || file.category === outputCategory) && `${file.path} ${file.owner}`.toLowerCase().includes(outputQuery.toLowerCase())) ?? [];
    return <section className="outputs-page">
      <div className="output-toolbar"><label className="field"><span>Retained session (newest first)</span><select value={outputSession} onChange={event => setOutputSession(event.target.value)}>{outputSessions.map(item => <option key={item.id} value={item.id}>{new Date(item.modifiedAt * 1000).toLocaleString()} · {item.id.slice(0, 8)} · {item.sealed ? "sealed" : "unsealed"}</option>)}</select></label><button className="button small" disabled={outputLoading} onClick={() => void loadOutputs()}>{outputLoading ? "Loading…" : "Refresh output"}</button><button className="button small" onClick={() => void openFolder("outputs")}>Open capture folder</button></div>
      <p className="muted">Read-only inventory of sealed captures. Settings replay still requires owner compatibility and successful framework health. Quarantined files are never promoted from this view.</p>
      {outputError && <p className="error-text" role="alert">{outputError}</p>}
      {!selected && !outputLoading && <div className="empty"><strong>No retained sessions yet</strong><span>Captured files appear after a session finishes and is sealed.</span></div>}
      {selected && <><p className="muted">Build {selected.gameBuild || "unavailable"} · {selected.totalFileCount} captured entries{selected.error ? ` · ${selected.error}` : ""}{selected.totalFileCount > selected.files.length ? " · Inventory preview limited to 500 files; open the capture folder for the full set." : ""}</p>
        <div className="output-toolbar"><label className="field"><span>Category</span><select value={outputCategory} onChange={event => setOutputCategory(event.target.value)}><option value="all">All</option><option value="settings">Retained settings</option><option value="disposable">Generated files and logs</option><option value="quarantined">Quarantined</option></select></label><label className="field"><span>Filter by path or owner</span><input value={outputQuery} onChange={event => setOutputQuery(event.target.value)} /></label></div>
        {files.slice(0, 200).map(file => <div className="output-row" key={file.path}><button className="link-button" disabled={file.deleted || !/\.(json|ini|toml|log|txt|yaml|yml|xml|cfg|reds|lua)$/i.test(file.path)} onClick={() => void inspectOutput(file)} title={`${file.path} — text/configuration previews only; other files are available in the capture folder`}>{file.path}</button><span className={file.category === "quarantined" ? "warn-text" : "muted"}>{file.category}{file.deleted ? " · deleted" : ""}</span><span className="muted">{file.owner || "unassigned"} · {formatBytes(file.size)}</span></div>)}
        {files.length > 200 && <p className="muted">Showing 200 of {files.length}; narrow the path/category filter to inspect more.</p>}
        {selected.sealed && !files.length && <p className="muted">No captured files match this filter.</p>}
      </>}
      {settings.length > 0 && <section className="card"><div className="card-head"><strong>Current retained-setting decisions</strong></div>{settings.map(decision => <div className="setting-row" key={decision.owner || decision.name}><div><strong>{decision.name} · {decision.state}</strong><small>{decision.reason}</small></div>{["compatible", "incompatible"].includes(decision.state) && <button className="button small" disabled={session.present || busyAction !== null} onClick={() => void resetSettings(decision)}>Use defaults</button>}</div>)}</section>}
    </section>;
  };

  const page = () => {
    if (!game) return (
      <div className="empty page-empty"><Mark /><strong>{healthy ? "No supported games found" : loading ? "Starting the LGMod service…" : "The library can’t be refreshed yet"}</strong>
        <span>{healthy ? "Refresh after Steam finishes installing Cyberpunk 2077." : "Reconnect the LGMod service to check your installed games."}</span>
        <button className="button" onClick={() => void refresh()} disabled={loading}><RefreshIcon />{loading ? "Checking…" : "Refresh"}</button></div>
    );
    const current = statusFor(game);
    const compact = activeTab !== "overview";
    return <>
      <GameHero game={game} compact={compact} badge={<span className={`badge ${current.tone}`}><i className={`tone-dot ${current.tone}`} />{current.label}</span>} />
      <div className="action-bar">
        {integrated ? <>
          {playControls()}
          {(preparing || (!preparation.prepared && !session.present)) && <button className="button large attention" onClick={() => void prepareMods()} disabled={!healthy || mods.length === 0 || busyAction !== null}>{preparing ? `Preparing · ${operationPercent}%` : "Prepare"}</button>}
          {!compact && <button className="button large" onClick={() => void chooseArchive()} disabled={!healthy || inspecting || busyAction !== null || session.present}><PlusIcon />{inspecting ? "Inspecting…" : "Add mod"}</button>}
          {moreMenu()}
        </> : <span className="muted">LGMod has no integration for this game yet, so it’s left untouched.</span>}
        <dl className="game-meta"><div><dt>Runtime</dt><dd>{game.runtime || "Not detected"}</dd></div><div><dt>Build</dt><dd>{game.buildId || "—"}</dd></div>{integrated && <div><dt>Plan</dt><dd>{planSummary}</dd></div>}</dl>
      </div>
      {integrated && !session.present && launchBlocker && busyAction === null && <p className="blocker" role="status"><WarnIcon />{launchBlocker}</p>}
      {integrated && reportDisplay?.tone === "error" && <section className="diagnostic-banner" role="status" aria-label={`${session.present ? "Current" : "Last"} session diagnostics`}>
        <WarnIcon />
        <div><small>{reportInfo?.label} · diagnostics need attention</small><small>{reportInfo?.savedAt} · {reportInfo?.policyLabel}</small><strong>{reportDisplay.title}</strong><span>{reportDisplay.detail}</span><span>{reportInfo?.note}</span><span>{reportDisplay.next}</span></div>
        <button className="button small" onClick={() => setReportOpen(true)}>View report</button>
      </section>}
      {integrated && <nav className="tab-row" aria-label={`${game.name} sections`}>
        <div className="tabs" role="tablist">
          {(["overview", "mods", "conflicts", "outputs"] as const).map((key) => <button role="tab" key={key} aria-selected={activeTab === key} className={activeTab === key ? "active" : ""} onClick={() => openTab(key)}>
            {key === "overview" ? "Overview" : key === "mods" ? "Mods" : key === "outputs" ? "Output" : "Conflicts"}{key === "conflicts" && conflicts.length > 0 && <span className="tab-attention" aria-label="Conflicts need attention" />}
          </button>)}
        </div>
        {activeTab === "mods" && <>
          <span className="spacer" />
          <select className="mod-filter" aria-label="Filter mods" value={modFilter} onChange={event => setModFilter(event.target.value as ModFilter)}><option value="all">All mods</option><option value="enabled">Enabled</option><option value="disabled">Disabled</option></select>
          <button className="button small primary" onClick={() => void chooseArchive()} disabled={!healthy || inspecting || busyAction !== null || session.present}><PlusIcon />{inspecting ? "Inspecting…" : "Add mod"}</button>
        </>}
      </nav>}
      {integrated && operation?.kind === "identify_sources" && <section className="card source-operation" aria-label="Nexus identification operation" aria-live="polite">
        <div className="card-head"><strong>Identify Nexus sources</strong><span className="spacer" />{operation.state === "queued" || operation.state === "running" ? <button className="button small" disabled={operation.cancelRequested} onClick={() => void cancelCurrentOperation()}>{operation.cancelRequested ? "Cancelling…" : "Cancel"}</button> : <button className="button small ghost" aria-label="Dismiss identification result" onClick={() => setOperation(null)}><CloseIcon /></button>}</div>
        <p className={operation.state === "failed" ? "warn-text" : "muted"}>{operation.message}</p>
        {(operation.state === "queued" || operation.state === "running") && <><div className="progress" role="progressbar" aria-label="Mod archives identified" aria-valuemin={0} aria-valuemax={operation.totalUnits || 1} aria-valuenow={operation.completedUnits}><i style={{ width: `${operationPercent}%` }} /></div><small className="muted">{operation.completedUnits} of {operation.totalUnits} mod archives · no game scan</small></>}
      </section>}
      {integrated && (activeTab === "overview" ? overview() : activeTab === "outputs" ? outputsTab() : <>{activeTab === "mods" ? modsTab() : conflictsTab()}{planBar()}</>)}
    </>;
  };

  return (
    <div className={`app-shell ${section === "settings" ? "settings-view" : ""}`}>
      <nav className="rail" aria-label="Primary navigation" data-tauri-drag-region>
        <span className="rail-mark"><Mark /></span>
        <button className={`rail-item ${section === "library" ? "active" : ""}`} title="Library" aria-label="Library" aria-current={section === "library" ? "page" : undefined} onClick={() => setSection("library")}><LibraryIcon /></button>
        <button className="rail-item" disabled title="Downloads (coming soon)"><DownloadIcon /></button>
        <button className={`rail-item ${section === "settings" ? "active" : ""}`} title="Settings" aria-label="Settings" aria-current={section === "settings" ? "page" : undefined} onClick={() => { setSection("settings"); setModDetails(null); setReportOpen(false); outputRequest.current++; setOutputText(null); }}><SettingsIcon /></button>
        {section === "settings" && <span className={`service-light ${healthy ? "online" : "offline"}`} title={healthy ? `lgmd ${status.daemonVersion} · API ${status.apiVersion} · ready` : loading ? "Starting the LGMod service" : "LGMod service offline"} />}
      </nav>

      {section === "library" && <aside className="game-list">
        <div className="game-list-head" data-tauri-drag-region>
          <div className="library-search-slot">
            {searchOpen ? <div className="search library-search" role="search"><input ref={searchInput} aria-label="Search games" placeholder="Search games" value={query} onChange={(event) => setQuery(event.target.value)} onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); setQuery(""); setSearchOpen(false); } }} /><button className="button icon small ghost" aria-label="Close game search" title="Clear and close search (Esc)" onClick={() => { setQuery(""); setSearchOpen(false); }}><CloseIcon /></button></div>
              : <button ref={searchButton} className="button icon" title="Search games (Ctrl+F)" aria-label="Search games" aria-expanded="false" onClick={openSearch}><SearchIcon /></button>}
          </div>
          <button className="button icon" onClick={() => void refresh()} disabled={loading} title="Refresh library" aria-label="Refresh library"><RefreshIcon /></button>
          <button className="button icon" onClick={() => { setAddGameOpen(true); setAddedGame(null); setAddGameMessage(""); }} disabled={loading || busyAction !== null || Boolean(preview)} title="Add game" aria-label="Add game"><PlusIcon /></button>
        </div>
        <div className="game-groups" tabIndex={0} aria-label="Game library list">
          {moddedGames.length > 0 && <><div className="group-label"><span>Modded</span><span>{moddedGames.length}</span></div>{moddedGames.map(listItem)}</>}
          {detectedGames.length > 0 && <><div className="group-label"><span>Detected</span><span>{detectedGames.length}</span></div>{detectedGames.map(listItem)}</>}
          {games.length > 0 && visibleGames.length === 0 && <p className="muted no-match">No games match “{query}”.</p>}
        </div>
        <footer className="game-list-foot"><i className={`tone-dot ${healthy ? "ready" : "error"}`} />{healthy ? `lgmd ${status.daemonVersion}` : "Service offline"}<span>Local only</span></footer>
      </aside>}

      <main className="page" tabIndex={0} aria-label={section === "settings" ? "Settings" : "Game details"}>
        {status.error && (
          <div className="service-banner" role="alert">
            <i className="tone-dot error" /><div><strong>{status.compatible ? "The LGMod service needs attention" : "The LGMod service is unavailable or outdated"}</strong><small>Your saved library hasn’t been touched. If you just updated, close the game before restarting the service.</small><details><summary>Technical details</summary><small>{status.error}</small></details></div>
            <button className="button small" onClick={() => void refresh()} disabled={loading}>Reconnect</button>
          </div>
        )}
        {section === "settings" ? settingsPage() : page()}
      </main>

      {outputText && <aside className="drawer report" role="dialog" aria-modal="false" aria-labelledby="output-preview-title"><header className="drawer-head"><h2 id="output-preview-title">Captured file preview</h2><button className="button icon ghost" aria-label="Close file preview" onClick={() => { outputRequest.current++; setOutputText(null); }}><CloseIcon /></button></header><code className="source">{outputText.path}</code><p className="muted">Read-only. This preview does not replay or modify the file.</p><pre>{outputText.text || "Empty file"}</pre>{outputText.truncated && <p className="warn-text">Preview limited to the first 64 KiB.</p>}</aside>}
      {modDetails && <aside className="drawer" role="dialog" aria-modal="false" aria-labelledby="mod-details-title">
        <header className="drawer-head"><h2 id="mod-details-title">{modDetails.mod.name}</h2><button className="button icon ghost" onClick={() => setModDetails(null)} aria-label="Close"><CloseIcon /></button></header>
        <label className="field"><span>Name</span><div className="field-row"><input name="mod-detail-name" value={detailName} maxLength={120} onChange={(event) => setDetailName(event.target.value)} /><button className="button" disabled={!detailName.trim() || detailName.trim() === modDetails.mod.name || busyAction === modDetails.mod.id} onClick={() => void saveModName()}>Save</button></div></label>
        <div className="facts">
          <div><span>State</span><strong className={modDetails.mod.enabled ? "ok-text" : ""}>{modDetails.mod.enabled ? "Enabled" : "Disabled"}</strong></div>
          <div><span>Files</span><strong>{modDetails.mod.fileCount} mapped</strong></div>
          <div><span>Archive</span><strong className="mono" title={modDetails.mod.archiveHash}>{modDetails.mod.archiveHash.slice(0, 12)}</strong></div>
          <div><span>Source</span><strong title={modDetails.source?.originalPath}>{modDetails.source ? formatBytes(modDetails.source.archiveSize) : "Legacy import"}</strong></div>
        </div>
        {modDetails.source && <div><span className="label">Archive</span><code className="source">{modDetails.source.originalFilename}</code></div>}
        <section className="nexus-source" aria-labelledby="nexus-source-title" aria-busy={sourceBusy === modDetails.mod.id}>
          <div className="field-row"><h3 id="nexus-source-title">Nexus source</h3><span className="spacer" /><button className="button small" disabled={sourceBusy !== null || busyAction !== null} onClick={() => { setModDetails(null); void identifySources(); }}>Identify all mods</button></div>
          <p className="muted">Identify all installed mods from the game actions menu. Only cached mod archives are read; hashes are sent to Nexus. No game scan or loadout changes.</p>
          {sourceError?.modId === modDetails.mod.id && <p className="warn-text" role="alert">{sourceError.message}</p>}
          {modDetails.nexus && <>
            <p className="muted">Checked {new Date(modDetails.nexus.checkedAt * 1000).toLocaleString()} · Based on the archive MD5, not a safety endorsement. Rechecks within one minute reuse this result.</p>
            {modDetails.nexus.candidates.length === 0 ? <p>No matching Cyberpunk file found. This remains a manual import.</p>
              : !modDetails.nexus.selectedFileId && <p className="warn-text">{modDetails.nexus.candidates.length > 1 ? "Several files have this hash. Choose the correct source." : "No source is selected. Choose this match to confirm it."}</p>}
            {sourceCandidates(modDetails.nexus).map(candidate => <div className="nexus-candidate" key={candidate.fileId}>
              <strong>{candidate.modName}</strong><span>{candidate.version || "Version unavailable"} · Mod {candidate.modId} · File {candidate.fileId}</span>
              <small title={candidate.fileName}>{candidate.fileName}</small>
              <div className="field-row"><button className="button small" onClick={() => void openNexusMod(candidate.fileId)}>Open on Nexus</button><span className="spacer" />{modDetails.nexus?.selectedFileId === candidate.fileId ? <><span className="ok-text">Selected source</span><button className="button small" disabled={sourceBusy !== null || busyAction !== null} onClick={() => void updateNexusSource(0)}>Change source</button></> : <button className="button small" disabled={sourceBusy !== null || busyAction !== null} onClick={() => void updateNexusSource(candidate.fileId)}>Use this source</button>}</div>
            </div>)}
          </>}
        </section>
        <div><span className="label">Game destinations</span><div className="file-map">{modDetails.files.map((file) => <div key={file.destination}><span title={`${file.sourcePath} → ${file.destination}`}>{file.destination}</span><em>{file.kind}</em></div>)}</div></div>
        <footer className="drawer-foot"><button className="button small danger" disabled={busyAction === modDetails.mod.id || session.present} onClick={() => void removeMod()}>Remove mod</button><span className="spacer" /><span className="mono muted">{modDetails.mod.id}</span></footer>
      </aside>}

      {reportOpen && sessionReport && reportDisplay && <aside className="drawer report" aria-labelledby="report-title">
        <header className="drawer-head"><h2 id="report-title">{reportInfo?.label}</h2><button className="button icon ghost" onClick={() => setReportOpen(false)} aria-label="Close"><CloseIcon /></button></header>
        <div className="report-context"><span>{reportInfo?.savedAt}</span><span>{reportInfo?.policyLabel}</span><span>{reportInfo?.note}</span></div>
        <div className={`note ${reportDisplay.tone}`}><strong>{reportDisplay.title}</strong><span>{reportDisplay.detail}</span><span>{reportDisplay.next}</span></div>
        <p className="muted">Game process: {sessionReport.game_started ? "observed" : "not yet observed"} · Projection: {sessionReport.projection_visible ? "visible to the game" : "unconfirmed"} · Cleanup: {sessionReport.cleanup}</p>
        {sessionReport.redmod && <p className="muted">REDmod: {sessionReport.redmod.phase === "gameplay" ? sessionReport.redmod.cache_reused ? "validated cached deployment" : "deployment completed" : sessionReport.redmod.phase} · Order: {sessionReport.redmod.identity?.order.join(" → ") || "awaiting Steam runtime"}</p>}
        {sessionReport.frameworks.length > 0 && <div className="framework-list">{sessionReport.frameworks.map((framework) => <div key={framework.name}><i className={`tone-dot ${framework.state === "failed" ? "error" : framework.state === "unknown" ? "pending" : "ready"}`} /><strong>{framework.name}</strong><small>{framework.state === "unknown" ? "initialization unconfirmed" : framework.state}{framework.evidence ? ` · ${framework.evidence}` : ""}</small></div>)}</div>}
        {sessionReport.failures.failures.length > 0 && <details open><summary>Failed filesystem operations ({sessionReport.failures.failures.length})</summary>{sessionReport.failures.failures.map((failure) => <p key={`${failure.path}:${failure.operation}:${failure.errno}`}><code>{failure.path}</code><br />{failure.operation} · errno {failure.errno} · rule {failure.rule} · {failure.count} occurrence(s)</p>)}</details>}
        {sessionReport.failures.dropped > 0 && <p className="muted">{sessionReport.failures.dropped} additional diagnostic events omitted by the retention limit.</p>}
        {sessionReport.logs.map((log) => <details key={log.path}><summary>{log.path} {log.text ? "" : "(empty — not proof of success)"}</summary><pre>{log.text || "No log content was written."}</pre></details>)}
        <details><summary>Preview diagnostic export (review paths and logs before sharing)</summary><pre>{JSON.stringify(sessionReport, null, 2)}</pre></details>
        <footer className="drawer-foot"><span className="mono muted" title={session.reportPath}>Retained locally</span><span className="spacer" /><button className="button small" onClick={() => void exportReport()}>Save report as JSON</button></footer>
      </aside>}

      {archiveError && <div className="toast" role="alert"><WarnIcon /><div><strong>LGMod couldn’t complete that action</strong><span>{archiveError}</span></div><button className="button icon ghost small" onClick={() => setArchiveError(null)} aria-label="Dismiss"><CloseIcon /></button></div>}

      {addGameOpen && <div className="modal-backdrop">
        <section ref={addGameDialog} className="dialog" role="dialog" aria-modal="true" aria-busy={addingGame} aria-labelledby="add-game-title">
          <header className="drawer-head"><h2 id="add-game-title">Add game</h2><button className="button icon ghost" aria-label="Close add game" disabled={addingGame} onClick={() => setAddGameOpen(false)}><CloseIcon /></button></header>
          <p>Choose the installed game folder inside a Steam library’s <code>steamapps/common</code> directory.</p>
          <p className="muted">Cyberpunk 2077 is currently the only modding integration. Other Steam games can be added to your library, but LGMod cannot mod or launch them yet. Adding a game does not install it or replace an existing installation.</p>
          {addGameMessage && <p role="status">{addGameMessage}</p>}
          {addedGame && <code className="source">{addedGame.installPath}</code>}
          <footer className="drawer-foot">
            <button className="button" disabled={addingGame} onClick={() => setAddGameOpen(false)}>Close</button><span className="spacer" />
            {addedGame ? <button className="button primary" onClick={() => { setQuery(""); setSearchOpen(false); selectGame(addedGame.appId); setAddGameOpen(false); }}>Show game</button>
              : <button className="button primary" disabled={addingGame} onClick={() => void chooseGame()}>{addingGame ? "Checking…" : "Choose game folder"}</button>}
          </footer>
        </section>
      </div>}

      {preview && (
        <div className="modal-backdrop" role="presentation" onMouseDown={() => { if (!installing) setPreview(null); }}>
          <section className="dialog" role="dialog" aria-modal="true" aria-labelledby="import-title" onMouseDown={(event) => event.stopPropagation()}>
            <header className="drawer-head"><div><h2 id="import-title">Import mod</h2><small className="mono muted">{preview.archivePath.split("/").pop()}</small></div><button className="button icon ghost" onClick={() => setPreview(null)} aria-label="Close" disabled={installing}><CloseIcon /></button></header>
            <label className="field"><span>Name</span><input value={modName} maxLength={120} onChange={(event) => setModName(event.target.value)} /></label>
            <div className="facts four">
              <div><span>Format</span><strong>{preview.format.toUpperCase()}</strong></div>
              <div><span>Archive</span><strong>{formatBytes(preview.archiveSize)}</strong></div>
              <div><span>Unpacked</span><strong>{formatBytes(preview.unpackedSize)}</strong></div>
              <div><span>Recognized</span><strong>{preview.recognizedCount} / {preview.entryCount}</strong></div>
            </div>
            {preview.warnings.map((warning) => <p className="warn-text" key={warning}><WarnIcon />{warning}</p>)}
            <div className="row"><button className="button small" disabled={installing || inspecting} onClick={() => setMappingEditor(value => !value)}>{mappingEditor ? "Hide mapping editor" : "Edit destinations"}</button>{mappingEditor && <button className="button small" disabled={installing || inspecting} onClick={() => void validateMappings()}>{inspecting ? "Validating…" : "Validate destinations"}</button>}<span className={mappingValidated ? "muted" : "warn-text"}>{mappingValidated ? "Destinations validated" : "Validate edited destinations before import"}</span></div>
            {mappingEditor && <p className="muted">Use game-relative paths inside supported mod roots, such as archive/pc/mod, r6/scripts or red4ext. An empty destination excludes that file. Game executables and arbitrary folders cannot be targeted.</p>}
            <label className="field"><span>Find archive files</span><input value={archiveQuery} onChange={event => { setArchiveQuery(event.target.value); setArchiveLimit(100); }} placeholder="Path or destination" /></label>
            <div className="file-map paired">
              <div className="file-map-head"><span>Archive file</span><span>Game destination</span><em /></div>
              {preview.files.filter(file => `${file.sourcePath} ${mappingDraft[file.sourcePath] ?? file.destination}`.toLowerCase().includes(archiveQuery.toLowerCase())).slice(0, archiveLimit).map((file) => (
                <div className={file.recognized ? "" : "ignored"} key={file.sourcePath}>
                  <span title={file.sourcePath}>{file.sourcePath}</span>
                  {mappingEditor ? <input aria-label={`Destination for ${file.sourcePath}`} value={mappingDraft[file.sourcePath] ?? ""} disabled={installing || inspecting} placeholder="Excluded" onChange={event => { setMappingDraft(current => ({...current, [file.sourcePath]: event.target.value})); setMappingValidated(false); }} /> : <span title={file.destination}>{file.destination || "Ignored"}</span>}
                  <em>{file.kind}</em>
                </div>
              ))}
            </div>
            {preview.files.filter(file => `${file.sourcePath} ${mappingDraft[file.sourcePath] ?? file.destination}`.toLowerCase().includes(archiveQuery.toLowerCase())).length > archiveLimit && <button className="button small" onClick={() => setArchiveLimit(value => value + 100)}>Show another 100 files</button>}
            {installing && <div className="import-progress"><strong>{operation?.message || "Starting import…"}</strong><span>{operation?.totalUnits ? `${operationPercent}%` : "Working…"}</span><span className="progress"><i style={{ width: `${operationPercent}%` }} /></span></div>}
            <footer className="drawer-foot"><span className="mono muted" title={preview.sha256}>sha256 {preview.sha256.slice(0, 12)}…</span><span className="spacer" /><button className="button ghost" onClick={() => installing ? void cancelCurrentOperation() : setPreview(null)} disabled={inspecting || (installing && operation?.cancelRequested)}>{installing ? operation?.cancelRequested ? "Cancelling…" : "Cancel import" : "Cancel"}</button><button className="button primary" onClick={() => void importArchive()} disabled={!preview.canImport || !modName.trim() || installing || inspecting || !mappingValidated}>{installing ? "Importing…" : "Import"}</button></footer>
          </section>
        </div>
      )}
    </div>
  );
}

export default App;
