import {ModTable} from './ModTable';
import {NexusUpdateDetails, updateLabel, type NexusUpdate} from './NexusUpdateDetails';
import {GameListSkeleton,LibraryPageSkeleton,SkeletonBlock} from './LibrarySkeleton';
import { invoke } from "@tauri-apps/api/core";
import { open, save } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { launchBlocker as explainLaunchBlocker, preparationIssue, preparationValidity, sessionView, sessionReportPresentation, reportContext, gameStatus, overviewVisibility, sourceCandidates, sourceNeedsChoice } from "./presentation.mjs";
import { modColumns, normaliseModColumns, sortMods, type ColumnId } from "./mod-columns.mjs";
import { previewBatch, importBatch, type BatchEntry } from "./batch-import.mjs";
import { MinecraftLibrary } from "./MinecraftLibrary";
import { MinecraftCover } from "./MinecraftArt";
import { gameLibraryEntries } from "./game-library.mjs";
import {normaliseInstancePreferences, type MinecraftSnapshot} from "./minecraft-library.mjs";
import {AnchoredMenu, DeleteModDialog, ModContextMenu, type ModMenuTarget} from "./ModActions";
import {DuplicateNotice, MergeModDialog, ModVersionsSection, UpdateTargetPicker} from "./ModVersions";
import {defaultUpdateTarget, dismissedDuplicatesKey, duplicateKey, readDismissed, versionLabel, visibleDuplicates, confidenceLabel, type DuplicateMod, type ModMatch, type ModVersion} from "./mod-versions.mjs";
import {isGameId, type GameId} from "./game-id.mjs";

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
  gameId: GameId;
  capabilities: {import: boolean; manageMods: boolean; prepare: boolean; activate: boolean; launch: boolean; settings: boolean; conflicts: boolean; nexus: boolean; loadOrder: boolean};
  name: string;
  platform: string;
  installPath: string;
  buildId: string;
  runtime: string;
  state: string;
};

type LibrarySnapshot = {
  daemon: DaemonStatus;
  integrationGameId: GameId;
  games: GameSummary[];
  mods: ModSummary[];
  conflicts: ConflictSummary[];
  preparation: PreparationSummary;
  session: SessionSummary;
  settings: SettingsDecision[];
};
type SettingsDecision = { owner: string; name: string; state: string; reason: string };
type ModConfiguration = {id: string; name: string; createdAt: number; modCount: number; enabledCount: number};

type SessionSummary = {
  gameId: string;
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
  startupProgress?: {phase: "initializing" | "verifying" | "indexing" | "mounting"; completed: number; total: number; path: string} | null;
};

const emptySession: SessionSummary = {
  gameId: "",
  id: "", generationId: "", state: "", mountRoot: "", workerPid: 0, error: "", present: false,
  launchState: "", launchOptions: "", outputRoot: "", reportJson: "", reportPath: "",
};

type SessionReport = {
  crash?: {path: string; reason: string; written_at: number} | null;
  graceful_shutdown?: boolean;
  policy_version?: number;
  session_id: string; summary: string; game_started: boolean; projection_visible: boolean; cleanup: string;
  exit_status?: "clean" | "abnormal" | "unknown" | null;
  worker_attempts?: {state: string; detail: string; record: {intent: {attempt_id: string; role: string}; worker: {pid: number} | null; supervisor: {pid: number} | null; ready_ms: number | null; ended_ms: number | null; shutdown_reason: string | null; progress: {phase: string; path: string} | null}}[];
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
const reportSeenKey = "lgmod.sessionReportSeen.v1";
const readReportSeen = () => {
  try { const value = JSON.parse(localStorage.getItem(reportSeenKey) || "null"); return Number.isFinite(value) ? value as number : null; }
  catch { return null; }
};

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
  nexusCategory: string;
  nexusUpdate: NexusUpdate | null;
  versionCount: number;
  versionLabel: string;
};

type ModDetails = {
  mod: ModSummary;
  files: { sourcePath: string; destination: string; kind: string; contentSha256: string; size: number }[];
  source: { kind: string; originalPath: string; originalFilename: string; archiveSize: number; importedAt: number } | null;
  nexus: NexusSource | null;
  versions: ModVersion[];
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
type ModFilter = "all" | "enabled" | "disabled" | "updates" | "update_review";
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
function loadArt(gameId: string, kind: ArtKind) {
  const key = `${gameId}:${kind}`;
  let entry = artCache.get(key);
  if (!entry) {
    entry = invoke<ArrayBuffer>("game_art", { gameId, kind })
      .then((bytes) => URL.createObjectURL(new Blob([bytes])))
      .catch(() => null);
    artCache.set(key, entry);
  }
  return entry;
}

function useGameArt(gameId: string | undefined, kind: ArtKind) {
  const [url, setUrl] = useState<string | null>(null);
  useEffect(() => {
    setUrl(null);
    if (!gameId) return;
    let live = true;
    void loadArt(gameId, kind).then((value) => { if (live) setUrl(value); });
    return () => { live = false; };
  }, [gameId, kind]);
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
  const header = useGameArt(game.gameId, "header");
  return (
    <button className={`game-item ${active ? "active" : ""} ${tone === "idle" ? "unsupported" : ""}`} onClick={onSelect}>
      <span className="game-thumb">{header ? <img src={header} alt="" /> : <span>{game.name.slice(0, 1)}</span>}</span>
      <span className="game-item-text"><strong>{game.name}</strong><small><i className={`tone-dot ${tone}`} />{detail}</small></span>
    </button>
  );
}

function GameHero({ game, compact, badge }: { game: GameSummary; compact: boolean; badge: ReactNode }) {
  const hero = useGameArt(game.gameId, "hero");
  const logo = useGameArt(game.gameId, "logo");
  return (
    <header className={`hero ${compact ? "compact" : ""}`} style={hero ? { backgroundImage: `url(${hero})` } : undefined} data-tauri-drag-region>
      {logo ? <img className="hero-logo" src={logo} alt={game.name} /> : <h1 className="hero-title">{game.name}</h1>}
      {badge}
    </header>
  );
}

function App() {
  const [status, setStatus] = useState(emptyStatus);
  const [integrationGameId, setIntegrationGameId] = useState<GameId | "">("");
  const [games, setGames] = useState<GameSummary[]>([]);
  const [minecraftSnapshot, setMinecraftSnapshot] = useState<MinecraftSnapshot | null>(null);
  const [minecraftLoading, setMinecraftLoading] = useState(true);
  const [minecraftError, setMinecraftError] = useState("");
  const minecraftRequest = useRef(0);
  const [mods, setMods] = useState<ModSummary[]>([]);
  const [conflicts, setConflicts] = useState<ConflictSummary[]>([]);
  const [preparation, setPreparation] = useState<PreparationSummary>(emptyPreparation);
  const [session, setSession] = useState<SessionSummary>(emptySession);
  const [settings, setSettings] = useState<SettingsDecision[]>([]);
  const [steamConfigured, setSteamConfigured] = useState(false);
  const [showSteamSetup, setShowSteamSetup] = useState(false);
  const [loading, setLoading] = useState(true);
  const [libraryReady, setLibraryReady] = useState(false);
  const libraryRequest = useRef(0);
  const [preview, setPreview] = useState<ArchivePreview | null>(null);
  const [batch, setBatch] = useState<BatchEntry[] | null>(null);
  const batchStopped = useRef(false);
  const batchDialog = useRef<HTMLElement>(null);
  const [batchLimits, setBatchLimits] = useState<Record<string, number>>({});
  const batchOpen = batch !== null;
  useEffect(() => {
    if (!batchOpen) return;
    const opener = document.activeElement;
    const dialog = batchDialog.current;
    dialog?.focus();
    const keyboard = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault(); event.stopPropagation();
        if (dialog?.getAttribute("aria-busy") !== "true") setBatch(null);
      }
      if (event.key !== "Tab" || !dialog) return;
      const controls = [...dialog.querySelectorAll<HTMLElement>('button:not(:disabled), input:not(:disabled), summary')];
      const first = controls[0], last = controls.at(-1);
      if (!dialog.contains(document.activeElement) || document.activeElement === dialog || (event.shiftKey && document.activeElement === first) || (!event.shiftKey && document.activeElement === last)) {
        event.preventDefault(); (event.shiftKey ? last : first)?.focus();
      }
    };
    document.addEventListener("keydown", keyboard, true);
    return () => { document.removeEventListener("keydown", keyboard, true); if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, [batchOpen]);
  const [archiveError, setArchiveError] = useState<string | null>(null);
  const [inspecting, setInspecting] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [modName, setModName] = useState("");
  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [operation, setOperation] = useState<OperationSummary | null>(null);
  const [verification, setVerification] = useState<VerificationSummary | null>(null);
  const [modDetails, setModDetails] = useState<ModDetails | null>(null);
  const [modMenu, setModMenu] = useState<ModMenuTarget | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<ModSummary | null>(null);
  const [updateMatches, setUpdateMatches] = useState<ModMatch[]>([]);
  const [updateTarget, setUpdateTarget] = useState("");
  const [matchesLoading, setMatchesLoading] = useState(false);
  const [mergeSource, setMergeSource] = useState<ModSummary | null>(null);
  const [mergeSuggestions, setMergeSuggestions] = useState<ModMatch[]>([]);
  const [mergeLoading, setMergeLoading] = useState(false);
  const [mergeError, setMergeError] = useState("");
  const [duplicates, setDuplicates] = useState<DuplicateMod[]>([]);
  const [duplicateBusy, setDuplicateBusy] = useState<string | null>(null);
  const [dismissedDuplicates, setDismissedDuplicates] = useState<string[]>(() => readDismissed(window.localStorage));
  const [versionBusy, setVersionBusy] = useState<string | null>(null);
  const [versionsFocusId, setVersionsFocusId] = useState<string | null>(null);
  const [deleteError, setDeleteError] = useState("");
  const closeModMenu = useCallback(() => setModMenu(null), []);
  const closeMerge = useCallback(() => setMergeSource(null), []);
  const cancelDelete = useCallback(() => setDeleteTarget(null), []);
  const [detailName, setDetailName] = useState("");
  const [sourceBusy, setSourceBusy] = useState<string | null>(null);
  const [sourceError, setSourceError] = useState<{ modId: string; message: string } | null>(null);
  const [sourceReviews, setSourceReviews] = useState<ModSummary[]>([]);
  const [sourceReviewsLoading, setSourceReviewsLoading] = useState(false);
  const [sourceReviewsError, setSourceReviewsError] = useState("");
  const [sourceReviewsRefresh, setSourceReviewsRefresh] = useState(0);
  const [sourceReviewId, setSourceReviewId] = useState<string | null>(null);
  const nexusSourceSection = useRef<HTMLElement>(null);
  const modDetailsRequest = useRef(0);
  const [selectedGameId, setSelectedGameId] = useState<GameId | "family:minecraft" | null>(null);
  const actionGameId = selectedGameId ?? integrationGameId;
  const [tab, setTab] = useState<GameTab>("overview");
  const [modFilter, setModFilter] = useState<ModFilter>("all");
  const [modSearch, setModSearch] = useState("");
  const modSearchInput = useRef<HTMLInputElement>(null);
  const [columnPrefs, setColumnPrefs] = useState(() => {
    try { return normaliseModColumns(JSON.parse(localStorage.getItem("lgmod.modColumns.v1") || "null")); }
    catch { return normaliseModColumns(); }
  });
  const [configurationsOpen, setConfigurationsOpen] = useState(false);
  const [configurations, setConfigurations] = useState<ModConfiguration[]>([]);
  const [configurationId, setConfigurationId] = useState("");
  const [configurationName, setConfigurationName] = useState("");
  const [configurationNotice, setConfigurationNotice] = useState("");
  const [configurationConfirm, setConfigurationConfirm] = useState<"restore" | "delete" | null>(null);
  const [configurationsLoading, setConfigurationsLoading] = useState(false);
  const [configurationError, setConfigurationError] = useState("");
  useEffect(() => {
    if (!configurationsOpen) return;
    let stopped = false;
    setConfigurationsLoading(true); setConfigurationError("");
    void invoke<ModConfiguration[]>("mod_configurations", {gameId: actionGameId}).then(items => {
      if (stopped) return;
      setConfigurations(items);
      setConfigurationId(current => items.some(item => item.id === current) ? current : items[0]?.id ?? "");
    }).catch(error => { if (!stopped) setConfigurationError(String(error)); })
      .finally(() => { if (!stopped) setConfigurationsLoading(false); });
    return () => { stopped = true; };
  }, [configurationsOpen, actionGameId]);
  useEffect(() => {
    try { localStorage.setItem("lgmod.modColumns.v1", JSON.stringify(columnPrefs)); }
    catch { /* The view remains usable when webview storage is unavailable. */ }
  }, [columnPrefs]);
  const [query, setQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const searchInput = useRef<HTMLInputElement>(null);
  const searchButton = useRef<HTMLButtonElement>(null);
  const searchWasOpen = useRef(false);
  const [addGameOpen, setAddGameOpen] = useState(false);
  const [addingGame, setAddingGame] = useState(false);
  const [addGameMessage, setAddGameMessage] = useState("");
  const [detectedGames, setDetectedGames] = useState<GameSummary[]>([]);
  const [detectingGames, setDetectingGames] = useState(false);
  const [gameDetectionError, setGameDetectionError] = useState("");
  const [detectedGameQuery, setDetectedGameQuery] = useState("");
  const [selectedDetectedGame, setSelectedDetectedGame] = useState<string | null>(null);
  const gameDetectionRequest = useRef(0);
  const addGameDialog = useRef<HTMLElement>(null);
  const [menu, setMenu] = useState<"play" | "more" | null>(null);
  const playMenuAnchor = useRef<HTMLDivElement>(null), moreMenuAnchor = useRef<HTMLButtonElement>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  const [reportOpen, setReportOpen] = useState(false);
  const [reportSeenAt, setReportSeenAt] = useState<number | null>(readReportSeen);
  const openedReportSavedAt = reportOpen ? session.reportSavedAt : undefined;
  useEffect(() => {
    if (!Number.isFinite(openedReportSavedAt)) return;
    const savedAt = openedReportSavedAt as number;
    setReportSeenAt(current => current !== null && current >= savedAt ? current : savedAt);
    try { localStorage.setItem(reportSeenKey, JSON.stringify(savedAt)); }
    catch { /* Seen state stays in memory when webview storage is unavailable. */ }
  }, [openedReportSavedAt]);
  const [section, setSection] = useState<"library" | "settings">("library");
  useEffect(() => { setModMenu(null); setDeleteTarget(null); }, [actionGameId, section, tab]);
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
        if (section === "library" && selectedGameId === "family:minecraft") return;
        event.preventDefault();
        if (!document.querySelector('[aria-modal="true"]')) openSearch();
      }
    };
    document.addEventListener("keydown", find);
    return () => document.removeEventListener("keydown", find);
  }, [openSearch, section, selectedGameId]);
  useEffect(() => {
    if (!addGameOpen) return;
    const opener = document.activeElement;
    const dialog = addGameDialog.current;
    dialog?.querySelector<HTMLInputElement>("input")?.focus();
    const keyboard = (event: KeyboardEvent) => {
      if (!dialog) return;
      if (event.key === "Escape" && dialog.getAttribute("aria-busy") !== "true") { event.preventDefault(); setAddGameOpen(false); }
      if (event.key !== "Tab") return;
      const buttons = [...dialog.querySelectorAll<HTMLElement>("button:not(:disabled), input:not(:disabled)")];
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
    try { const value = await invoke<RetainedSession[]>("retained_outputs", {gameId: actionGameId}); setOutputSessions(value); setOutputSession(current => value.some(item => item.id === current) ? current : value[0]?.id ?? ""); }
    catch (error) { setOutputError(String(error)); }
    finally { setOutputLoading(false); }
  }, [actionGameId]);
  useEffect(() => { if (tab === "outputs" && selectedGameId !== "family:minecraft") void loadOutputs(); }, [tab, selectedGameId, loadOutputs]);

  const refreshMinecraft = useCallback(async (root?: string | null) => {
    const request = ++minecraftRequest.current;
    setMinecraftLoading(true); setMinecraftError("");
    try {
      if (root === undefined) {
        try { root = normaliseInstancePreferences(JSON.parse(localStorage.getItem("lgmod.minecraftLibrary.v1") || "null")).root; }
        catch { root = null; }
      }
      const snapshot = await invoke<MinecraftSnapshot>("minecraft_library", {instancesDirectory: root});
      if (request !== minecraftRequest.current) return null;
      setMinecraftSnapshot(snapshot);
      if (!snapshot.instances.length && !snapshot.externalInstallations?.length) setSelectedGameId(current => current === "family:minecraft" ? null : current);
      return snapshot;
    } catch (error) {
      if (request === minecraftRequest.current) {setMinecraftSnapshot(null); setMinecraftError(String(error));}
      return null;
    } finally { if (request === minecraftRequest.current) setMinecraftLoading(false); }
  }, []);

  const refresh = useCallback(async () => {
    const request = ++libraryRequest.current;
    setLoading(true);
    try {
      const snapshot = await invoke<LibrarySnapshot>("library_snapshot");
      if (request !== libraryRequest.current) return;
      setStatus(snapshot.daemon);
      if (!snapshot.daemon.connected || !snapshot.daemon.compatible) {setMinecraftSnapshot(null); setMinecraftLoading(false); return;}
      if (!isGameId(snapshot.integrationGameId) || snapshot.games.some(game => !isGameId(game.gameId))) throw new Error("The service returned an invalid game identity.");
      setIntegrationGameId(snapshot.integrationGameId);
      setGames(snapshot.games);
      setMods(snapshot.mods);
      setModDetails(current => current ? {...current, mod: snapshot.mods.find(item => item.id === current.mod.id) ?? current.mod} : null);
      setConflicts(snapshot.conflicts);
      // Also guard snapshots from an older, still-running compatible daemon.
      setPreparation({...snapshot.preparation,...preparationValidity(snapshot.preparation,snapshot.games.find(item=>item.gameId===snapshot.integrationGameId)?.buildId)});
      setSession(snapshot.session);
      setSettings(snapshot.settings);
      setSteamConfigured(window.localStorage.getItem("lgmod.steamLaunchOptions") === snapshot.session.launchOptions);
      await refreshMinecraft();
      if (request === libraryRequest.current) setLibraryReady(true);
    } catch (error) {
      if (request !== libraryRequest.current) return;
      setStatus({ ...emptyStatus, state: "offline", error: String(error) });
      setMinecraftSnapshot(null); setMinecraftLoading(false);
    } finally {
      if (request === libraryRequest.current) setLoading(false);
    }
  }, [refreshMinecraft]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // Separately imported copies of one mod; recomputed whenever the list changes.
  useEffect(() => {
    if (!status.connected || !status.compatible || !integrationGameId || mods.length < 2) { setDuplicates([]); return; }
    let stale = false;
    invoke<DuplicateMod[]>("find_duplicate_mods", {gameId: integrationGameId})
      .then(pairs => { if (!stale) setDuplicates(pairs); })
      .catch(() => { if (!stale) setDuplicates([]); });
    return () => { stale = true; };
  }, [mods, status.connected, status.compatible, integrationGameId]);

  useEffect(() => {
    const starting = busyAction === "launch" || busyAction === "activation";
    if (!session.present && !starting) return;
    let stopped = false;
    const timer = window.setInterval(() => {
      void invoke<SessionSummary>("session_status", {gameId: integrationGameId}).then((next) => {
        if (stopped) return;
        if (next.gameId !== integrationGameId) {setArchiveError("The session response belongs to another game.");return;}
        setSession(next);
        if (!next.present && !starting) void refresh();
      }).catch((error) => { if (!stopped && !starting) setArchiveError(String(error)); });
    }, 500);
    return () => { stopped = true; window.clearInterval(timer); };
  }, [session.present, busyAction, refresh, integrationGameId]);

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
      modDetailsRequest.current++;
      setMenu(null);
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

  useEffect(() => {
    if (modDetails && sourceReviewId === modDetails.mod.id) {
      nexusSourceSection.current?.scrollIntoView({block: "nearest"});
      nexusSourceSection.current?.focus({preventScroll: true});
    }
  }, [modDetails?.mod.id, modDetails?.nexus?.selectedFileId, sourceReviewId]);

  useEffect(() => { if (modDetails) setDetailName(modDetails.mod.name); }, [modDetails?.mod.id, modDetails?.mod.name]);

  useEffect(() => {
    if (!modDetails || versionsFocusId !== modDetails.mod.id) return;
    const section = document.querySelector<HTMLElement>(".drawer .mod-versions");
    section?.scrollIntoView({block: "start"});
    section?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus({preventScroll: true});
    setVersionsFocusId(null);
  }, [modDetails?.mod.id, versionsFocusId]);

  const healthy = status.connected && status.compatible;
  const startupLoading = loading && !libraryReady;
  let sessionReport: SessionReport | null = null;
  try { sessionReport = session.reportJson ? JSON.parse(session.reportJson) as SessionReport : null; } catch { /* Report errors are surfaced by the daemon. */ }
  const settingsBlocked = settings.some((decision) => decision.state === "incompatible" || decision.state === "error");
  const preparationReason = preparationIssue(preparation, games.find(item => item.gameId === integrationGameId)?.buildId);
  const launchBlocker = explainLaunchBlocker({ healthy, busy: busyAction !== null, prepared: preparation.prepared, settingsBlocked, steamConfigured, preparationReason });
  const sessionDisplay = sessionView(session);
  const reportPresentation = sessionReport ? sessionReportPresentation(sessionReport, session, {seenSavedAt: reportSeenAt}) : null;
  const reportDisplay = reportPresentation?.summary ?? null, reportAlert = reportPresentation?.alert ?? null;
  const reportInfo = sessionReport ? reportContext(sessionReport, session) : null;
  const game = games.find((item) => item.gameId === selectedGameId) ?? games.find((item) => item.gameId === integrationGameId) ?? games[0];
  const minecraftSelected = selectedGameId === "family:minecraft";
  const integrated = !minecraftSelected && Boolean(game) && game.gameId === integrationGameId && game.capabilities.manageMods;
  useEffect(() => {
    let stopped = false;
    setSourceReviews([]); setSourceReviewsError("");
    if (!healthy || !integrated) { setSourceReviewsLoading(false); return; }
    setSourceReviewsLoading(true);
    // Inspect only cached provenance for unselected sources. This never hashes
    // archives, contacts Nexus, or infers a source from a mod's display name.
    void Promise.all(mods.filter(item => !item.nexusModId).map(async item => {
      const details = await invoke<ModDetails>("get_mod", {modId: item.id});
      return sourceNeedsChoice(details.nexus) ? item : null;
    })).then(items => {
      if (!stopped) setSourceReviews(items.filter((item): item is ModSummary => item !== null));
    }).catch(error => { if (!stopped) setSourceReviewsError(String(error)); })
      .finally(() => { if (!stopped) setSourceReviewsLoading(false); });
    return () => { stopped = true; };
  }, [healthy, integrated, mods, sourceReviewsRefresh]);
  const statusFor = (item: GameSummary) => gameStatus({
    integrated: item.gameId === integrationGameId, healthy, session, preparing: busyAction === "prepare", prepared: preparation.prepared, settingsBlocked, steamConfigured, diagnosticsFailed: reportDisplay?.tone === "error",
  });
  const enabledCount = mods.filter((item) => item.enabled).length;
  const activeTab: GameTab = integrated ? tab : "overview";

  const resetSettings = async (decision: SettingsDecision) => {
    if (!window.confirm(`Use default settings for ${decision.name}?`)) return;
    setBusyAction("settings");
    try { await invoke("reset_owner_settings", {gameId: actionGameId, owner: decision.owner }); await refresh(); }
    catch (error) { setArchiveError(String(error)); } finally { setBusyAction(null); }
  };
  const openFolder = async (kind: string) => {
    try { await invoke("open_managed_folder", {kind}); } catch (error) { setArchiveError(String(error)); }
  };
  const scanInstalledGames = async () => {
    const request = ++gameDetectionRequest.current;
    setDetectingGames(true); setGameDetectionError(""); setSelectedDetectedGame(null);
    const [detected] = await Promise.allSettled([
      invoke<GameSummary[]>("discover_games"),
      refreshMinecraft(),
    ]);
    if (request !== gameDetectionRequest.current) return;
    if (detected.status === "fulfilled") {
      if (detected.value.some(game => !isGameId(game.gameId))) {setDetectedGames([]); setGameDetectionError("The scan returned an invalid game identity.");}
      else setDetectedGames(detected.value);
    } else {setDetectedGames([]); setGameDetectionError(String(detected.reason));}
    setDetectingGames(false);
  };
  const showAddGame = () => {
    setAddGameOpen(true); setAddGameMessage(""); setDetectedGames([]); setDetectedGameQuery("");
    void scanInstalledGames();
  };
  const registerGame = async (path: string) => {
    const added = await invoke<GameSummary>("add_game", {path});
    await refresh();
    setQuery(""); setSearchOpen(false); selectGame(added.gameId); setAddGameOpen(false);
  };
  const addDetectedGame = async () => {
    const candidate = detectedGames.find(game => game.gameId === selectedDetectedGame);
    if (!candidate) return;
    setAddGameMessage(""); setAddingGame(true);
    try { await registerGame(candidate.installPath); }
    catch (error) {setAddGameMessage(String(error));}
    finally {setAddingGame(false);}
  };
  const chooseGame = async () => {
    setAddGameMessage(""); setAddingGame(true);
    try {
      const selected = await open({directory: true, multiple: false, title: "Select game folder"});
      if (typeof selected === "string") await registerGame(selected);
    } catch (error) {setAddGameMessage(String(error));}
    finally {setAddingGame(false);}
  };
  const savePreferences = async () => {
    setSettingsMessage(""); setBusyAction("preferences");
    try { await invoke("save_desktop_preferences", {preferences: {renderer}}); setPreferences(current => current ? {...current, preferences: {renderer}} : current); setSettingsMessage("Saved. Restart LGMod to apply."); }
    catch (error) { setSettingsMessage(String(error)); }
    finally { setBusyAction(null); }
  };
  useEffect(() => { outputRequest.current++; setOutputText(null); }, [outputSession]);
  const inspectOutput = async (file: RetainedFile) => {
    const request = ++outputRequest.current;
    setOutputText(null); setOutputError("");
    try { const value = await invoke<{text: string; truncated: boolean}>("preview_retained_file", {gameId: actionGameId,sessionId: outputSession, path: file.path}); if (request === outputRequest.current) setOutputText({path: file.path, ...value}); }
    catch (error) { if (request === outputRequest.current) setOutputError(String(error)); }
  };
  const exportReport = async () => {
    try {
      const path = await save({ defaultPath: `lgmod-session-${session.id}.json`, filters: [{ name: "JSON report", extensions: ["json"] }] });
      if (path) await invoke("export_session_report", {gameId: actionGameId, path });
    } catch (error) { setArchiveError(String(error)); }
  };

  // Offline suggestion only; an unavailable service just means no suggestion.
  const findUpdateMatches = useCallback(async (archivePath: string, files: {destination: string; recognized: boolean}[]) => {
    try {
      return await invoke<ModMatch[]>("find_mod_matches", {gameId: actionGameId, archiveName: archivePath.split(/[\\/]/).pop() ?? archivePath,
        destinations: files.filter(file => file.recognized && file.destination).map(file => file.destination)});
    } catch { return []; }
  }, [actionGameId]);

  const loadArchive = useCallback(async (selected: string) => {
    if (archiveLock.current) return;
    archiveLock.current = true;
    setArchiveError(null);
    setInspecting(true);
    try {
      const nextPreview = await invoke<ArchivePreview>("preview_archive", {gameId: actionGameId, path: selected });
      const snapshot = await invoke<LibrarySnapshot>("library_snapshot");
      const duplicate = snapshot.mods.find(item => item.archiveHash === nextPreview.sha256);
      if (duplicate) {
        setBatch([{path: selected, preview: nextPreview, status: "duplicate", selected: false, message: `Already installed: ${duplicate.name}`}]);
        return;
      }
      setUpdateMatches([]); setUpdateTarget(""); setMatchesLoading(true);
      setPreview(nextPreview);
      setModName(nextPreview.suggestedName);
      setMappingDraft(Object.fromEntries(nextPreview.files.map(file => [file.sourcePath, file.destination || ""])));
      setMappingValidated(true); setMappingEditor(false); setArchiveQuery(""); setArchiveLimit(100);
      const matches = await findUpdateMatches(selected, nextPreview.files);
      setUpdateMatches(matches); setUpdateTarget(defaultUpdateTarget(matches)); setMatchesLoading(false);
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      archiveLock.current = false;
      setInspecting(false); setMatchesLoading(false);
    }
  }, [actionGameId, findUpdateMatches]);

  const loadArchives = useCallback(async (paths: string[]) => {
    if (archiveLock.current) return;
    if (paths.length === 1) { await loadArchive(paths[0]); return; }
    archiveLock.current = true;
    batchStopped.current = false;
    setBatch([]); setBatchLimits({}); setInspecting(true); setArchiveError(null);
    try {
      // Get fresh registry hashes rather than relying on a stale visible list.
      const snapshot = await invoke<LibrarySnapshot>("library_snapshot");
      if (!snapshot.daemon.connected || !snapshot.daemon.compatible) throw new Error("LGMod service is unavailable");
      const entries = await previewBatch(paths, snapshot.mods, path => invoke<ArchivePreview>("preview_archive", {gameId: actionGameId,path}),
        entry => setBatch(current => current ? [...current, entry] : current), () => batchStopped.current);
      for (const entry of entries) {
        if (batchStopped.current) break;
        if (entry.status !== "ready" || !entry.preview) continue;
        const matches = await findUpdateMatches(entry.path, entry.preview.files);
        if (matches.length) setBatch(current => current?.map(item => item.path === entry.path ? {...item, updateMatches: matches, updateModId: defaultUpdateTarget(matches)} : item) ?? null);
      }
    } catch (error) { setArchiveError(String(error)); }
    finally { archiveLock.current = false; setInspecting(false); }
  }, [loadArchive, actionGameId, findUpdateMatches]);

  const chooseArchive = useCallback(async () => {
    try {
      const selected = await open({multiple: true, directory: false, title: `Choose ${game?.name ?? "game"} mod archives`, filters: [{name: "Mod archives", extensions: ["zip", "7z", "rar", "ZIP", "7Z", "RAR"]}]});
      if (selected) await loadArchives(Array.isArray(selected) ? selected : [selected]);
    } catch (error) { setArchiveError(String(error)); }
  }, [game?.name, loadArchives]);

  useEffect(() => {
    if (!("__TAURI_INTERNALS__" in window)) return;
    let stopped = false;
    let unlisten: (() => void) | undefined;
    try {
      void getCurrentWebview().onDragDropEvent(event => {
        // Linux/WebKit can report pathless hover events without a file drag.
        // Only an actual drop may initiate import; hover must never cover the UI.
        if (stopped || event.payload.type !== "drop") return;
        const allowed = section === "library" && integrated && healthy && !session.present && !busyAction && !inspecting && !preview && !batch && !addGameOpen;
        if (!allowed) { setArchiveError("Finish the current session or operation and close any import dialog before dropping a mod into its game."); return; }
        const paths = event.payload.paths;
        if (!paths.length) return;
        void loadArchives(paths);
      }).then(dispose => { if (stopped) dispose(); else unlisten = dispose; }).catch(() => { /* File picker remains available without native drag events. */ });
    } catch { /* Browser preview has no native webview. */ }
    return () => { stopped = true; unlisten?.(); };
  }, [section, integrated, healthy, session.present, busyAction, inspecting, preview, batch, addGameOpen, loadArchives]);

  const validateMappings = async () => {
    if (!preview) return;
    setInspecting(true); setArchiveError(null);
    try {
      const next = await invoke<ArchivePreview>("preview_archive", {gameId: actionGameId,path: preview.archivePath, mappings: Object.entries(mappingDraft).map(([sourcePath, destination]) => ({sourcePath, destination}))});
      if (next.sha256 !== preview.sha256) throw new Error("The archive changed. Close this dialog and select it again.");
      setPreview(next); setMappingValidated(true);
      const matches = await findUpdateMatches(next.archivePath, next.files);
      setUpdateMatches(matches);
      setUpdateTarget(current => matches.some(match => match.modId === current) ? current : defaultUpdateTarget(matches));
    } catch (error) { setArchiveError(String(error)); setMappingValidated(false); }
    finally { setInspecting(false); }
  };

  const importArchive = useCallback(async () => {
    if (!preview || !preview.canImport || !modName.trim() || !mappingValidated) return;
    setInstalling(true);
    setBusyAction("import");
    setArchiveError(null);
    try {
      let current = await invoke<OperationSummary>("start_import", {gameId: actionGameId,
        path: preview.archivePath,
        expectedSha256: preview.sha256,
        name: modName.trim(),
        mappings: Object.entries(mappingDraft).map(([sourcePath, destination]) => ({sourcePath, destination})),
        updateModId: updateTarget || null,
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
      // Show the version list so the switch is visible and reversible.
      if (updateTarget) { setVersionsFocusId(updateTarget); void inspectMod(updateTarget); }
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setInstalling(false);
      setBusyAction(null);
    }
  }, [modName, preview, refresh, mappingDraft, mappingValidated, actionGameId, updateTarget]);

  const importSelectedArchives = async () => {
    if (!batch || installing || inspecting || session.present || busyAction) return;
    if (window.localStorage.getItem(pendingOperationKey)) {
      setArchiveError("An import may still be running. Restart LGMod to reconnect before importing more archives.");
      return;
    }
    batchStopped.current = false;
    setInstalling(true); setBusyAction("import"); setArchiveError(null);
    try {
      await importBatch(batch, async entry => {
        try {
        const item = entry.preview!;
        let current = await invoke<OperationSummary>("start_import", {gameId: actionGameId,path: entry.path, expectedSha256: item.sha256, name: item.suggestedName, mappings: [], updateModId: entry.updateModId || null});
        window.localStorage.setItem(pendingOperationKey, current.id);
        setOperation(current);
        while (current.state === "queued" || current.state === "running") {
          await new Promise(resolve => window.setTimeout(resolve, 300));
          current = await invoke<OperationSummary>("operation_status", {operationId: current.id});
          setOperation(current);
        }
        window.localStorage.removeItem(pendingOperationKey);
        if (current.state !== "succeeded") throw new Error(current.error || current.message || `Import ${current.state}`);
        return current.message;
        } catch (error) {
          // Do not submit another import when the current operation's outcome
          // is unknown, or keep cascading after a daemon failure.
          batchStopped.current = true;
          throw error;
        }
      }, entry => setBatch(current => current?.map(item => item.path === entry.path ? entry : item) ?? null), () => batchStopped.current);
    } finally {
      setInstalling(false); setBusyAction(null);
      await refresh();
    }
  };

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

  const changeConfiguration = async (action: "save" | "restore" | "delete" | "toggle-all") => {
    if (!healthy || busyAction || session.present || operation?.state === "queued" || operation?.state === "running") return;
    setBusyAction("configuration"); setConfigurationError(""); setConfigurationNotice("");
    const selected = configurations.find(item => item.id === configurationId);
    try {
      if (action === "save") {
        const saved = await invoke<ModConfiguration>("save_mod_configuration", {gameId: actionGameId,name: configurationName});
        setConfigurations(current => [saved, ...current]); setConfigurationId(saved.id); setConfigurationName("");
        setConfigurationNotice(`Saved “${saved.name}”: ${saved.enabledCount} enabled, ${saved.modCount - saved.enabledCount} disabled.`);
      } else if (action === "restore") {
        await invoke("apply_mod_configuration", {gameId: actionGameId,configurationId});
        setConfigurationNotice(`Restored “${selected?.name}”. Mods added since it was saved are disabled.`);
        await refresh();
      } else if (action === "delete") {
        const items = await invoke<ModConfiguration[]>("delete_mod_configuration", {gameId: actionGameId,configurationId});
        setConfigurations(items); setConfigurationId(items[0]?.id ?? "");
        setConfigurationNotice(`Deleted “${selected?.name}”.`);
      } else {
        const enabled = !mods.every(item => item.enabled);
        await invoke("set_all_mods_enabled", {gameId: actionGameId,enabled});
        setConfigurationNotice(`${enabled ? "Enabled" : "Disabled"} all installed mods.`);
        await refresh();
      }
    } catch (error) { setConfigurationError(String(error)); }
    finally { setConfigurationConfirm(null); setBusyAction(null); }
  };

  const chooseWinner = useCallback(async (destination: string, winnerModId: string) => {
    setBusyAction(destination);
    setArchiveError(null);
    try {
      await invoke<ConflictSummary>("set_conflict_winner", {gameId: actionGameId, destination, winnerModId });
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
    } finally {
      setBusyAction(null);
    }
  }, [refresh, actionGameId]);

  const prepareMods = useCallback(async () => {
    setBusyAction("prepare");
    setArchiveError(null);
    try {
      let current = await invoke<OperationSummary>("prepare_mods", {gameId: actionGameId});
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
  }, [refresh, actionGameId]);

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
      let current = await invoke<OperationSummary>("identify_nexus_sources", {gameId: actionGameId, refresh: false });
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
  }, [refresh, actionGameId]);

  const checkNexusUpdates = useCallback(async () => {
    setBusyAction("check_nexus_updates");
    setArchiveError(null);
    try {
      let current = await invoke<OperationSummary>("check_nexus_updates", {gameId: actionGameId, refresh: true});
      window.localStorage.setItem(pendingOperationKey, current.id);
      setOperation(current);
      while (current.state === "queued" || current.state === "running") {
        await new Promise(resolve => window.setTimeout(resolve, 300));
        current = await invoke<OperationSummary>("operation_status", {operationId: current.id});
        setOperation(current);
      }
      window.localStorage.removeItem(pendingOperationKey);
      await refresh();
      if (current.state === "failed") throw new Error(current.error || current.message);
    } catch (error) { setArchiveError(String(error)); }
    finally { setBusyAction(null); }
  }, [refresh, actionGameId]);

  const inspectMod = useCallback(async (modId: string, reviewSource = false) => {
    const request = ++modDetailsRequest.current;
    setSourceReviewId(reviewSource ? modId : null);
    setArchiveError(null);
    try {
      const details = await invoke<ModDetails>("get_mod", { modId });
      if (request !== modDetailsRequest.current) return;
      setModDetails(details);
      setDetailName(details.mod.name);
    } catch (error) {
      if (request === modDetailsRequest.current) setArchiveError(String(error));
    }
  }, []);

  const identifyCurrentSource = async () => {
    if (!modDetails || sourceBusy || busyAction) return;
    const modId = modDetails.mod.id;
    setSourceBusy(modId); setSourceError(null);
    try {
      const nexus = await invoke<NexusSource>("identify_nexus_source", {modId, refresh: true});
      setModDetails(current => current?.mod.id === modId ? {...current, nexus} : current);
      const details = await invoke<ModDetails>("get_mod", {modId});
      setModDetails(current => current?.mod.id === modId ? details : current);
      await refresh();
    } catch (error) { setSourceError({modId, message: String(error)}); }
    finally { setSourceBusy(null); }
  };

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
      const report = await invoke<VerificationSummary>("verify_generation", {gameId: actionGameId, generationId: preparation.generationId });
      setVerification(report);
      if (!report.valid) {setArchiveError(report.error);await refresh();}
    } catch (error) {
      setArchiveError(String(error));
      await refresh();
    } finally {
      setBusyAction(null);
    }
  }, [preparation.generationId, actionGameId, refresh]);

  const toggleActivation = useCallback(async () => {
    setBusyAction("activation");
    setArchiveError(null);
    try {
      if (session.present) {
        await invoke<SessionSummary>("deactivate_mods", { sessionId: session.id });
      } else {
        await invoke<SessionSummary>("activate_mods", {gameId: actionGameId});
      }
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
      await refresh();
    } finally {
      setBusyAction(null);
    }
  }, [refresh, session.id, session.present, actionGameId]);

  const playModded = useCallback(async (diagnosticLogging: boolean) => {
    setBusyAction("launch");
    setArchiveError(null);
    try {
      const next = await invoke<SessionSummary>("launch_modded", {gameId: actionGameId, diagnosticLogging });
      setSession(next);
      await refresh();
    } catch (error) {
      setArchiveError(String(error));
      await refresh();
    } finally { setBusyAction(null); }
  }, [refresh, actionGameId]);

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

  const modMutationLocked = !healthy || session.present || busyAction !== null || sourceBusy !== null || operation?.state === "queued" || operation?.state === "running";
  const reviewingSource = Boolean(modDetails && sourceReviewId === modDetails.mod.id);
  const requestDeleteMod = (item: ModSummary) => { if (!modMutationLocked) { setDeleteError(""); setDeleteTarget(item); } };
  const removeMod = async () => {
    if (!deleteTarget || modMutationLocked) return;
    const id = deleteTarget.id;
    setBusyAction(`delete:${id}`);
    setDeleteError("");
    try {
      await invoke<ModSummary>("remove_mod", { modId: id });
      setMods(current => current.filter(item => item.id !== id));
      setModDetails(current => current?.mod.id === id ? null : current);
      setDeleteTarget(null);
      await refresh();
    } catch (error) {
      setDeleteError(String(error));
    } finally {
      setBusyAction(null);
    }
  };

  const showVersions = (modId: string) => { setVersionsFocusId(modId); void inspectMod(modId); };
  const changeVersion = async (action: "use" | "delete", version: ModVersion) => {
    if (!modDetails || modMutationLocked) return;
    const modId = modDetails.mod.id;
    setBusyAction(`version:${modId}`); setVersionBusy(version.id); setArchiveError(null);
    try {
      await invoke<ModSummary>(action === "use" ? "set_mod_version" : "delete_mod_version", {modId, versionId: version.id});
      const details = await invoke<ModDetails>("get_mod", {modId});
      setModDetails(current => current?.mod.id === modId ? details : current);
      await refresh();
    } catch (error) { setArchiveError(String(error)); }
    finally { setBusyAction(null); setVersionBusy(null); }
  };
  const openMerge = async (item: ModSummary) => {
    if (modMutationLocked) return;
    setMergeSource(item); setMergeError(""); setMergeSuggestions([]); setMergeLoading(true);
    try { setMergeSuggestions(await invoke<ModMatch[]>("find_mod_matches", {gameId: integrationGameId, modId: item.id})); }
    catch { /* Choosing a mod manually still works. */ }
    finally { setMergeLoading(false); }
  };
  const mergeMods = async (targetId: string, sourceId: string) => {
    await invoke<ModSummary>("merge_mods", {targetModId: targetId, sourceModId: sourceId});
    setModDetails(current => current && [sourceId, targetId].includes(current.mod.id) ? null : current);
    await refresh();
    showVersions(targetId);
  };
  const confirmMerge = async (targetId: string) => {
    if (!mergeSource || modMutationLocked) return;
    setBusyAction(`merge:${mergeSource.id}`); setMergeError("");
    try { await mergeMods(targetId, mergeSource.id); setMergeSource(null); }
    catch (error) { setMergeError(String(error)); }
    finally { setBusyAction(null); }
  };
  const mergeDuplicate = async (pair: DuplicateMod) => {
    if (modMutationLocked) return;
    const key = duplicateKey(pair);
    setBusyAction(`merge:${pair.sourceModId}`); setDuplicateBusy(key); setArchiveError(null);
    try { await mergeMods(pair.target.modId, pair.sourceModId); }
    catch (error) { setArchiveError(String(error)); }
    finally { setBusyAction(null); setDuplicateBusy(null); }
  };
  const dismissDuplicate = (pair: DuplicateMod) => setDismissedDuplicates(current => {
    const next = [...current.filter(key => key !== duplicateKey(pair)), duplicateKey(pair)].slice(-500);
    window.localStorage.setItem(dismissedDuplicatesKey, JSON.stringify(next));
    return next;
  });

  const setSteamConfirmed = (confirmed: boolean) => {
    setSteamConfigured(confirmed);
    if (confirmed) window.localStorage.setItem("lgmod.steamLaunchOptions", session.launchOptions);
    else window.localStorage.removeItem("lgmod.steamLaunchOptions");
    setShowSteamSetup(false);
  };
  const copyLaunchOptions = () => void navigator.clipboard.writeText(session.launchOptions).catch(() => setArchiveError("Automatic copy is unavailable. Select the command and copy it manually."));
  const selectGame = (gameId: GameId | "family:minecraft") => { modDetailsRequest.current++; setSelectedGameId(gameId); setModDetails(null); setMenu(null); setReportOpen(false); setConfigurationsOpen(false); setArchiveError(null); outputRequest.current++; setOutputText(null); };
  const openTab = (next: GameTab) => { setTab(next); setMenu(null); outputRequest.current++; setOutputText(null); };

  const operationPercent = operation?.totalUnits ? Math.min(100, Math.round(operation.completedUnits / operation.totalUnits * 100)) : 0;
  const preparing = busyAction === "prepare";
  const verified = verification?.valid && verification.generationId === preparation.generationId;
  const libraryEntries = gameLibraryEntries(games, minecraftSnapshot);
  const visibleGames = libraryEntries.filter(item => item.name.toLowerCase().includes(query.trim().toLowerCase()));
  const gamesToAdd = detectedGames.filter(candidate => !games.some(game => game.gameId === candidate.gameId));
  const matchingGamesToAdd = gamesToAdd.filter(game => game.name.toLowerCase().includes(detectedGameQuery.trim().toLowerCase()));
  const modSearchTerm = modSearch.trim().toLowerCase();
  const visibleMods = sortMods(mods.filter((item) =>
    (modFilter === "enabled" ? item.enabled : modFilter === "disabled" ? !item.enabled
      : modFilter === "updates" ? item.nexusUpdate?.state === "update_available"
      : modFilter === "update_review" ? item.nexusUpdate?.state === "needs_review" : true)
    && item.name.toLowerCase().includes(modSearchTerm)), columnPrefs.sort);
  const conflictsFor = (modId: string) => conflicts.filter((conflict) => conflict.providers.some((provider) => provider.modId === modId)).length;
  const modState = (item: ModSummary) => session.present
    ? session.state === "recovery_required" ? "Recovery needed" : session.state === "preparing" ? "Preparing…" : session.state === "draining" ? "Cleaning up…" : "Mounted"
    : busyAction === item.id ? "Saving…" : item.enabled ? "Enabled" : "Disabled";
  const planSummary = preparing ? `Preparing · ${operationPercent}%` : preparation.prepared ? `${preparation.entryCount} files` : preparation.generationId ? "Out of date" : "Not prepared";

  const listItem = (item: GameSummary) => {
    const itemStatus = statusFor(item);
    const detail = item.gameId === integrationGameId ? itemStatus.label : item.runtime || item.platform;
    return <GameListItem key={item.gameId} game={item} active={!minecraftSelected && item.gameId === game?.gameId} detail={detail} tone={itemStatus.tone} onSelect={() => selectGame(item.gameId)} />;
  };

  const configurationLocked = !healthy || session.present || busyAction !== null || configurationsLoading || operation?.state === "queued" || operation?.state === "running";
  const playControls = () => {
    if (session.present) return (
      <button className="button large" onClick={() => void toggleActivation()} disabled={!healthy || busyAction !== null || !sessionDisplay.canDeactivate} data-tooltip={sessionDisplay.hint}>
        {busyAction === "activation" ? "Cleaning up…" : session.state === "recovery_required" ? "Recover session" : sessionDisplay.canDeactivate ? "Deactivate" : sessionDisplay.label}
      </button>
    );
    const canInspect = healthy && busyAction === null && preparation.prepared;
    return (
      <div className="split" data-menu ref={playMenuAnchor}>
        <button className="button primary large" onClick={() => void playModded(false)} disabled={Boolean(launchBlocker)} data-tooltip={launchBlocker}><PlayIcon />{busyAction === "launch" ? "Starting…" : enabledCount === 0 ? "Play unmodded" : "Play modded"}</button>
        <button className={`button primary large caret ${launchBlocker ? "subdued" : ""}`} aria-label="More launch options" aria-expanded={menu === "play"} disabled={!canInspect} onClick={() => setMenu(menu === "play" ? null : "play")}><CaretIcon /></button>
        {menu === "play" && <AnchoredMenu anchor={playMenuAnchor} onClose={closeMenu}>
          <button role="menuitem" disabled={Boolean(launchBlocker)} onClick={() => { setMenu(null); void playModded(true); }}>Play with shutdown diagnostics<small>Collect extra crash and shutdown logs for one launch. Logs may be large.</small></button>
          <button role="menuitem" onClick={() => { setMenu(null); void toggleActivation(); }}>Inspect projection only<small>Mount the modded view without launching</small></button>
        </AnchoredMenu>}
      </div>
    );
  };

  const moreMenu = () => (
    <div className="menu-anchor" data-menu>
      <button ref={moreMenuAnchor} className="button icon large" aria-label="More game actions" aria-expanded={menu === "more"} onClick={() => setMenu(menu === "more" ? null : "more")}><MoreIcon /></button>
      {menu === "more" && <AnchoredMenu anchor={moreMenuAnchor} onClose={closeMenu}>
        <button role="menuitem" disabled={!healthy || mods.length === 0 || busyAction !== null || sourceBusy !== null} onClick={() => { setMenu(null); void identifySources(); }}>Identify Nexus sources<small>Match installed mods to their Nexus files</small></button>
        <button role="menuitem" disabled={!healthy || mods.length === 0 || busyAction !== null || sourceBusy !== null} onClick={() => { setMenu(null); void checkNexusUpdates(); }}>Check for updates<small>Look for newer versions of identified mods on Nexus</small></button>
        <button role="menuitem" disabled={!healthy || mods.length === 0 || busyAction !== null || session.present} onClick={() => { setMenu(null); void prepareMods(); }}>Prepare again<small>Rebuild the launch plan</small></button>
        <button role="menuitem" disabled={!preparation.prepared || busyAction !== null} onClick={() => { setMenu(null); void verifyPlan(); }}>Verify plan<small>Re-check the plan and mod payloads</small></button>
        {session.launchOptions && <button role="menuitem" onClick={() => { setMenu(null); setShowSteamSetup(true); openTab("overview"); }}>Steam launch command</button>}
        {sessionReport && <button role="menuitem" onClick={() => { setMenu(null); setReportOpen(true); }}>Last session report</button>}
      </AnchoredMenu>}
    </div>
  );

  const planBar = () => (
    <div className="plan-bar">
      {preparing ? <>
        <span className="spinner" /><span>{operation?.message || "Preparing projection…"}</span>
        <span className="progress"><i style={{ width: `${operationPercent}%` }} /></span>
        <span className="mono muted">{operation?.totalUnits ? `${formatBytes(operation.completedUnits)} of ${formatBytes(operation.totalUnits)}` : "Preparing…"}</span>
        <span className="spacer" />
        <button className="button small" disabled={operation?.cancelRequested} onClick={() => void cancelCurrentOperation()}>{operation?.cancelRequested ? "Cancelling…" : "Cancel"}</button>
      </> : preparation.prepared ? <>
        <span className="ok-text">{verified ? <ShieldIcon /> : <CheckIcon />}{preparation.entryCount} mod files{verified ? " · verified" : ""}</span>
        <span className="muted">· build {preparation.gameBuildId}</span>
        <span className="spacer" />
        <button className="button small ghost" disabled={busyAction !== null} onClick={() => void verifyPlan()}>{busyAction === "verify" ? "Verifying…" : "Verify plan"}</button>
      </> : <>
        <span className="warn-text"><WarnIcon />{preparationReason}</span>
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
            : preparation.prepared ? <p className="ok-text">{verified ? <ShieldIcon /> : <CheckIcon />}{preparation.entryCount} mod files{verified ? " · verified" : ""}</p>
            : <p className="warn-text"><WarnIcon />{preparationReason}</p>}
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
          <p className="report-context muted">{reportInfo?.savedAt}</p>
          <div className="report-line"><i className={`tone-dot ${reportDisplay.tone}`} /><div><strong>{reportDisplay.title}</strong><small>{reportDisplay.detail}</small></div></div>
        </section>}
      </div>
    </div>
  );

  const openModPage = async (id: string) => {
    try { await invoke("open_mod_nexus_page", {modId: id}); }
    catch (error) { setArchiveError(String(error)); }
  };
  const modCell = (item: ModSummary, column: ColumnId) => {
    if (column === "name") return <div className="mod-name-cell">
      {item.nexusModId > 0 ? <a className="mod-name nexus-link" href={`https://www.nexusmods.com/cyberpunk2077/mods/${item.nexusModId}`} data-tooltip={`Open ${item.name} on Nexus Mods`} draggable={false} onClick={event => { event.preventDefault(); void openModPage(item.id); }} onAuxClick={event => { event.preventDefault(); if (event.button === 1) void openModPage(item.id); }}><strong>{item.name}</strong></a>
        : <button className="mod-name" onClick={() => void inspectMod(item.id)} aria-label={`Inspect ${item.name}`}><strong>{item.name}</strong></button>}
      {conflictsFor(item.id) > 0 && <em className="conflict-badge" data-tooltip="Shares files with another mod">Shared</em>}
      {sourceReviews.some(review => review.id === item.id) && <button className="button small ghost source-review-button" aria-label={`Review Nexus source for ${item.name}`} onClick={() => void inspectMod(item.id, true)}>Review source</button>}
      {item.nexusUpdate?.state === "update_available" && !columnPrefs.visible.includes("version") && <button className="button small ghost nexus-update-badge" aria-label={`Review update for ${item.name}`} onClick={() => void inspectMod(item.id)}>Update available</button>}
      {item.versionCount > 1 && !columnPrefs.visible.includes("version") && <button className="version-count" aria-label={`${item.versionCount} versions of ${item.name}`} data-tooltip="Switch versions in mod details" onClick={() => showVersions(item.id)}>{item.versionCount} versions</button>}
    </div>;
    if (column === "installed") return <span data-tooltip={item.installedAt ? new Date(item.installedAt * 1000).toLocaleString() : "Installation date unavailable"}>{item.installedAt ? new Intl.DateTimeFormat(undefined, {year:"numeric",month:"short",day:"numeric"}).format(item.installedAt * 1000) : "—"}</span>;
    if (column === "files") return item.fileCount;
    if (column === "version") {
      const versions = item.versionCount > 1 && <button className="version-count" aria-label={`${item.versionCount} versions of ${item.name}`} data-tooltip={`${item.versionCount} versions installed. Switch in mod details.`} onClick={() => showVersions(item.id)}>{item.versionCount}</button>;
      const label = versionLabel(item);
      if (item.nexusUpdate?.state !== "update_available") return <span className="version-cell"><span className={`version-current${!item.sourceVersion && label ? " unconfirmed" : ""}`} data-tooltip={!item.sourceVersion && label ? "Read from the download name. Identify the Nexus source to confirm it." : undefined}>{label || "—"}</span>{versions}</span>;
      const installed = label || item.nexusUpdate.installedVersion;
      const latest = item.nexusUpdate.latest?.version || "New version";
      return <span className="version-cell"><button className="version-update" aria-label={`Review update for ${item.name}: ${installed || "installed version"} to ${latest}`} onClick={() => void inspectMod(item.id)}>{installed && <span className="version-old">{installed}</span>}<span className="version-arrow" aria-hidden="true">→</span><span className="version-new">{latest}</span></button>{versions}</span>;
    }
    if (column === "updates") return <button className={`button small ghost ${item.nexusUpdate?.state === "update_available" ? "warn-text" : ""}`} onClick={() => void inspectMod(item.id)} data-tooltip={item.nexusUpdate ? `${item.nexusUpdate.reason} Checked ${new Date(item.nexusUpdate.checkedAt * 1000).toLocaleString()}` : "Check identified mods for updates"}>{updateLabel(item.nexusUpdate)}</button>;
    if (column === "category") return item.nexusCategory || "—";
    if (column === "state") return <span className={`mod-state ${item.enabled ? "on" : ""}`}>{modState(item)}</span>;
    if (column === "source") return item.nexusModId > 0 ? "Nexus Mods" : "Manual";
    if (column === "format") return item.archiveFormat?.toUpperCase() || "—";
    if (column === "archive") return <span className="mono" data-tooltip={item.archiveHash}>{item.archiveHash}</span>;
    if (column === "nexus") return item.nexusModId || "—";
    return <span className="mono" data-tooltip={item.id}>{item.id}</span>;
  };

  const modsTab = () => mods.length === 0
    ? <div className="empty"><strong>No mods yet</strong><span>Add a ZIP, 7z or RAR archive.</span></div>
    : <div className="mod-table">
      <div className="configuration-toolbar"><button className="button small ghost" aria-expanded={configurationsOpen} aria-controls="mod-configurations" onClick={() => { setConfigurationsOpen(value => !value); setConfigurationConfirm(null); }}>Configurations</button><small className="muted">{enabledCount} of {mods.length} enabled</small>
        <div className="search mod-search"><SearchIcon /><input ref={modSearchInput} aria-label="Search installed mods" placeholder="Search mods…" value={modSearch} onChange={event => setModSearch(event.target.value)} onKeyDown={event => { if (event.key === "Escape" && modSearch) { event.preventDefault(); event.stopPropagation(); setModSearch(""); } }} />{modSearch && <button type="button" className="button icon small ghost" aria-label="Clear mod search" onClick={() => { setModSearch(""); modSearchInput.current?.focus(); }}><CloseIcon /></button>}</div>
      </div>
      {configurationsOpen && <section id="mod-configurations" className="configuration-panel" aria-label="Saved mod configurations">
        <strong>Saved mod configurations</strong>
        <p className="muted">Save enabled/disabled mods and file-conflict choices before testing. This does not back up in-game settings or saves.</p>
        <form className="configuration-controls" onSubmit={event => {event.preventDefault(); void changeConfiguration("save");}}>
          <input aria-label="New configuration name" placeholder="Configuration name, e.g. Main playthrough" maxLength={80} value={configurationName} onChange={event => setConfigurationName(event.target.value)} disabled={busyAction !== null} />
          <button className="button small" type="submit" disabled={!configurationName.trim() || configurationLocked}>Save current</button>
        </form>
        <div className="configuration-controls">
          <select aria-label="Saved configuration" value={configurationId} disabled={configurationsLoading || busyAction !== null} onChange={event => {setConfigurationId(event.target.value); setConfigurationConfirm(null);}}>
            {!configurations.length && <option value="">{configurationsLoading ? "Loading…" : "No saved configurations"}</option>}
            {configurations.map(item => <option key={item.id} value={item.id}>{item.name} · {item.enabledCount}/{item.modCount} enabled</option>)}
          </select>
          <button className="button small" disabled={!configurationId || configurationLocked} onClick={() => setConfigurationConfirm("restore")}>Restore</button>
          <button className="button small ghost" disabled={!configurationId || configurationLocked} onClick={() => setConfigurationConfirm("delete")}>Delete</button>
        </div>
        {configurationConfirm && <div className="configuration-confirm" role="group" aria-label={configurationConfirm === "restore" ? "Confirm restore" : "Confirm deletion"}>
          <p>{configurationConfirm === "restore" ? `Restore “${configurations.find(item => item.id === configurationId)?.name}”? This replaces current enabled states and conflict choices. Mods added later will be disabled.` : "Delete this saved configuration?"}</p>
          <div className="row"><button className="button small" disabled={configurationLocked} onClick={() => void changeConfiguration(configurationConfirm)}>{configurationConfirm === "restore" ? "Restore configuration" : "Delete configuration"}</button><button className="button small ghost" disabled={busyAction !== null} onClick={() => setConfigurationConfirm(null)}>Cancel</button></div>
        </div>}
      </section>}
      {configurationNotice && <p className="configuration-feedback muted" role="status">{configurationNotice}</p>}
      {configurationError && <p className="configuration-feedback warn-text" role="alert">{configurationError}</p>}
      <DuplicateNotice pairs={visibleDuplicates(duplicates, mods, dismissedDuplicates)} names={Object.fromEntries(mods.map(item => [item.id, item.name]))} locked={modMutationLocked} busyKey={duplicateBusy} onMerge={pair => void mergeDuplicate(pair)} onDismiss={dismissDuplicate} />
      <ModTable rows={visibleMods} totalCount={mods.length} enabledCount={enabledCount} locked={!healthy || session.present || busyAction !== null || operation?.state === "queued" || operation?.state === "running"}
        columns={modColumns} defaultColumns={['name','installed','files']} columnPrefs={columnPrefs} setColumnPrefs={setColumnPrefs} renderCell={modCell} rowClassName={item => item.nexusUpdate?.state === "update_available" ? "has-update" : ""}
        onToggle={item=>void toggleMod(item)} onToggleAll={()=>void changeConfiguration('toggle-all')} onMenu={(_item,target)=>setModMenu(target)} selectedId={modMenu?.modId||modDetails?.mod.id} menuId={modMenu?.modId}/>

    </div>;

  const conflictsTab = () => conflicts.length === 0
    ? <div className="empty"><strong>No overlapping files</strong><span>No enabled mods include the same file.</span></div>
    : <div className="conflict-list">
      <p className="muted">When mods include the same file, the selected mod’s copy is used. Prepare again after changing a choice.</p>
      {conflicts.map((conflict) => <div className="conflict-row" key={conflict.destination}>
        <div><strong data-tooltip={conflict.destination}>{conflict.destination}</strong><small>{conflict.providers.map((provider) => provider.modName).join(" · ")}</small></div>
        <select aria-label={`File used for ${conflict.destination}`} value={conflict.winnerModId} disabled={busyAction === conflict.destination || session.present} onChange={(event) => void chooseWinner(conflict.destination, event.target.value)}>{conflict.providers.map((provider) => <option value={provider.modId} key={provider.modId}>{provider.modName}</option>)}</select>
      </div>)}
    </div>;

  const settingsPage = () => <div className="settings-page">
    <h1>Settings</h1>
    <section className="card"><div className="card-head"><strong>Renderer</strong></div>
      <label className="field"><span>Desktop renderer (applies on next app start)</span><select value={renderer} onChange={event => setRenderer(event.target.value as typeof renderer)} disabled={!preferences || busyAction !== null}><option value="auto">Automatic — use the reliable fallback when needed</option><option value="xwayland">XWayland compatibility mode</option><option value="native-wayland">Native Wayland (experimental)</option></select></label>
      <p className="muted">Current backend: {preferences?.effectiveBackend ?? "loading…"}. If native Wayland fails, launch with LGM_RENDERER_APPLIED=1 GDK_BACKEND=x11, then switch back here.</p>
      <button className="button primary" disabled={!preferences || renderer === preferences.preferences.renderer || busyAction !== null} onClick={() => void savePreferences()}>Save preference</button>
      {settingsMessage && <p role="status">{settingsMessage}</p>}
    </section>
    <section className="card"><div className="card-head"><strong>Storage</strong></div>
      {preferences && ([['Data and registry', preferences.dataPath, 'data'], ['Immutable mod store', preferences.storePath, 'store'], ['Original archives', preferences.archivesPath, 'archives'], ['Captured output', preferences.outputsPath, 'outputs']] as const).map(([label, path, kind]) => <div className="path-setting" key={kind}><label className="field"><span>{label}</span><input readOnly value={path} onFocus={event => event.target.select()} /></label><button className="button small" onClick={() => void openFolder(kind)}>Open folder</button></div>)}
    </section>
    <section className="card"><div className="card-head"><strong>Game paths</strong></div><p className="muted">Detected from Steam.</p>
      {games.map(item => <label className="field" key={item.gameId}><span>{item.name} · {item.runtime}</span><input readOnly value={item.installPath} onFocus={event => event.target.select()} /></label>)}
      <details><summary>Steam discovery roots and preferences file</summary>{preferences?.steamRoots.map(path => <code key={path}>{path}</code>)}<code>{preferences?.configPath}</code></details>
    </section>
  </div>;

  const outputsTab = () => {
    const selected = outputSessions.find(item => item.id === outputSession);
    const files = selected?.files.filter(file => (outputCategory === "all" || file.category === outputCategory) && `${file.path} ${file.owner}`.toLowerCase().includes(outputQuery.toLowerCase())) ?? [];
    return <section className="outputs-page">
      <div className="output-toolbar"><label className="field"><span>Retained session (newest first)</span><select value={outputSession} onChange={event => setOutputSession(event.target.value)}>{outputSessions.map(item => <option key={item.id} value={item.id}>{new Date(item.modifiedAt * 1000).toLocaleString()} · {item.id.slice(0, 8)} · {item.sealed ? "sealed" : "unsealed"}</option>)}</select></label><button className="button small" disabled={outputLoading} onClick={() => void loadOutputs()}>{outputLoading ? "Loading…" : "Refresh output"}</button><button className="button small" onClick={() => void openFolder("outputs")}>Open capture folder</button></div>
      {outputError && <p className="error-text" role="alert">{outputError}</p>}
      {!selected && !outputLoading && <div className="empty"><strong>No retained sessions yet</strong><span>Captured files appear after a session finishes and is sealed.</span></div>}
      {selected && <><p className="muted">Build {selected.gameBuild || "unavailable"} · {selected.totalFileCount} captured entries{selected.error ? ` · ${selected.error}` : ""}{selected.totalFileCount > selected.files.length ? " · Inventory preview limited to 500 files; open the capture folder for the full set." : ""}</p>
        <div className="output-toolbar"><label className="field"><span>Category</span><select value={outputCategory} onChange={event => setOutputCategory(event.target.value)}><option value="all">All</option><option value="settings">Retained settings</option><option value="disposable">Generated files and logs</option><option value="quarantined">Quarantined</option></select></label><label className="field"><span>Filter by path or owner</span><input value={outputQuery} onChange={event => setOutputQuery(event.target.value)} /></label></div>
        {files.slice(0, 200).map(file => <div className="output-row" key={file.path}><button className="link-button" disabled={file.deleted || !/\.(json|ini|toml|log|txt|yaml|yml|xml|cfg|reds|lua)$/i.test(file.path)} onClick={() => void inspectOutput(file)} data-tooltip={`${file.path} — open the capture folder to view non-text files`}>{file.path}</button><span className={file.category === "quarantined" ? "warn-text" : "muted"}>{file.category}{file.deleted ? " · deleted" : ""}</span><span className="muted">{file.owner || "unassigned"} · {formatBytes(file.size)}</span></div>)}
        {files.length > 200 && <p className="muted">Showing 200 of {files.length}; narrow the path/category filter to inspect more.</p>}
        {selected.sealed && !files.length && <p className="muted">No captured files match this filter.</p>}
      </>}
      {settings.length > 0 && <section className="card"><div className="card-head"><strong>Current retained-setting decisions</strong></div>{settings.map(decision => <div className="setting-row" key={decision.owner || decision.name}><div><strong>{decision.name} · {decision.state}</strong><small>{decision.reason}</small></div>{["compatible", "incompatible"].includes(decision.state) && <button className="button small" disabled={session.present || busyAction !== null} onClick={() => void resetSettings(decision)}>Use defaults</button>}</div>)}</section>}
    </section>;
  };

  const page = () => {
    if (startupLoading) return <LibraryPageSkeleton compact={tab !== "overview"}/>;
    if (minecraftSelected) return <MinecraftLibrary snapshot={minecraftSnapshot} loading={minecraftLoading} error={minecraftError} onRefresh={refreshMinecraft} />;
    if (!game) return (
      <div className="empty page-empty"><Mark /><strong>{loading ? "Loading game library…" : healthy ? libraryEntries.length ? "Select a game" : "No games found" : "The library can’t be refreshed yet"}</strong>
        <span>{loading ? "Checking installed games and Prism instances." : healthy ? "Choose a game from the library, or add an installed game." : "Reconnect the LGMod service to check your installed games."}</span>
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
          {reportAlert && <button className={`button large icon report-alert ${reportAlert.tone} ${reportAlert.seen ? "seen" : ""}`} data-tooltip={reportAlert.headline} aria-label={reportAlert.accessibleLabel} onClick={() => setReportOpen(true)}><WarnIcon /><span className="report-alert-count" aria-hidden="true">{reportAlert.count}</span></button>}
        </> : <span className="muted">LGMod doesn’t support this game yet.</span>}
        <dl className="game-meta"><div><dt>Runtime</dt><dd>{game.runtime || "Not detected"}</dd></div><div><dt>Build</dt><dd>{game.buildId || "—"}</dd></div>{integrated && <div><dt>Plan</dt><dd>{planSummary}</dd></div>}</dl>
      </div>
      {integrated && !session.present && launchBlocker && busyAction === null && <p className="blocker" role="status"><WarnIcon />{launchBlocker}</p>}
      {integrated && session.present && session.state === "preparing" && <section className="card" role="status" aria-live="polite" aria-label="Mod filesystem startup">
        <div className="card-head"><span className="spinner" /><strong>{session.startupProgress?.phase === "verifying" ? "Verifying mod files" : session.startupProgress?.phase === "indexing" ? "Indexing the game view" : session.startupProgress?.phase === "mounting" ? "Mounting the mod filesystem" : "Preparing mod filesystem"}</strong></div>
        {session.startupProgress?.phase === "verifying" && <><p className="muted">{formatBytes(session.startupProgress.completed)} / {formatBytes(session.startupProgress.total)} · Mod Files</p><progress max={Math.max(1, session.startupProgress.total)} value={session.startupProgress.completed} /></>}
        {session.startupProgress?.phase === "indexing" && <p className="muted">{session.startupProgress.completed.toLocaleString()} files indexed</p>}
        {session.startupProgress?.path && <small className="muted" style={{overflowWrap: "anywhere"}}>{session.startupProgress.path}</small>}
      </section>}
      {integrated && <nav className="tab-row" aria-label={`${game.name} sections`}>
        <div className="tabs" role="tablist">
          {(["overview", "mods", "conflicts", "outputs"] as const).map((key) => <button role="tab" key={key} aria-selected={activeTab === key} className={activeTab === key ? "active" : ""} onClick={() => openTab(key)}>
            {key === "overview" ? "Overview" : key === "mods" ? "Mods" : key === "outputs" ? "Output" : "Conflicts"}{key === "conflicts" && conflicts.length > 0 && <span className="tab-attention" aria-label="Conflicts need attention" />}
          </button>)}
        </div>
        {activeTab === "mods" && <>
          <span className="spacer" />
          <select className="mod-filter" aria-label="Filter mods" value={modFilter} onChange={event => setModFilter(event.target.value as ModFilter)}><option value="all">All mods</option><option value="enabled">Enabled</option><option value="disabled">Disabled</option><option value="updates">Updates available ({mods.filter(item => item.nexusUpdate?.state === "update_available").length})</option><option value="update_review">Updates need review</option></select>
          <button className="button small" onClick={() => void checkNexusUpdates()} disabled={!healthy || mods.length === 0 || busyAction !== null || sourceBusy !== null}>{busyAction === "check_nexus_updates" ? "Checking…" : "Check updates"}</button>
          <button className="button small primary" onClick={() => void chooseArchive()} disabled={!healthy || inspecting || busyAction !== null || session.present}><PlusIcon />{inspecting ? "Inspecting…" : "Add mod"}</button>
        </>}
      </nav>}
      {integrated && operation && (["identify_sources", "check_nexus_updates"].includes(operation.kind) || (operation.kind === "import" && operation.state === "succeeded")) && <section className="card source-operation" aria-label="Nexus operation" aria-live="polite">
        <div className="card-head"><strong>{operation.kind === "import" ? "Import mod" : operation.kind === "check_nexus_updates" ? "Check Nexus updates" : "Identify Nexus sources"}</strong><span className="spacer" />{operation.state === "queued" || operation.state === "running" ? <button className="button small" disabled={operation.cancelRequested} onClick={() => void cancelCurrentOperation()}>{operation.cancelRequested ? "Cancelling…" : "Cancel"}</button> : <button className="button small ghost" aria-label="Dismiss Nexus result" onClick={() => setOperation(null)}><CloseIcon /></button>}</div>
        <p className={operation.state === "failed" ? "warn-text" : "muted"}>{operation.message}</p>
        {["identify_sources", "import"].includes(operation.kind) && operation.state !== "queued" && operation.state !== "running" && <div className="source-review-actions">
          {sourceReviewsError ? <><span className="warn-text" role="alert">Couldn’t load source choices: {sourceReviewsError}</span><button className="button small" onClick={() => setSourceReviewsRefresh(value => value + 1)}>Retry source choices</button></>
            : sourceReviewsLoading ? <span className="muted">Loading source choices…</span>
            : sourceReviews.length > 0 ? <button className="button small attention" onClick={() => void inspectMod(sourceReviews[0].id, true)}>Review source choices ({sourceReviews.length})</button>
            : <span className="muted">No source choices waiting.</span>}
        </div>}
        {(operation.state === "queued" || operation.state === "running") && <><div className="progress" role="progressbar" aria-label={operation.kind === "check_nexus_updates" ? "Mods checked" : "Mod archives identified"} aria-valuemin={0} aria-valuemax={operation.totalUnits || 1} aria-valuenow={operation.completedUnits}><i style={{ width: `${operationPercent}%` }} /></div><small className="muted">{operation.completedUnits} of {operation.totalUnits} {operation.kind === "check_nexus_updates" ? "mods" : "mod archives"}</small></>}
      </section>}
      {integrated && (activeTab === "overview" ? overview() : activeTab === "outputs" ? outputsTab() : <>{activeTab === "mods" ? modsTab() : conflictsTab()}{planBar()}</>)}
    </>;
  };

  return (
    <div className={`app-shell ${section === "settings" ? "settings-view" : ""}`}>
      <nav className="rail" aria-label="Primary navigation" data-tauri-drag-region>
        <span className="rail-mark"><Mark /></span>
        <button className={`rail-item ${section === "library" ? "active" : ""}`} data-tooltip="Library" aria-label="Library" aria-current={section === "library" ? "page" : undefined} onClick={() => setSection("library")}><LibraryIcon /></button>
        <button className="rail-item" disabled aria-label="Downloads (coming soon)" data-tooltip="Downloads (coming soon)"><DownloadIcon /></button>
        <button className={`rail-item ${section === "settings" ? "active" : ""}`} data-tooltip="Settings" aria-label="Settings" aria-current={section === "settings" ? "page" : undefined} onClick={() => { setSection("settings"); setModDetails(null); setReportOpen(false); outputRequest.current++; setOutputText(null); }}><SettingsIcon /></button>
        {section === "settings" && <span className={`service-light ${healthy ? "online" : "offline"}`} data-tooltip={healthy ? `lgmd ${status.daemonVersion} · API ${status.apiVersion} · ready` : loading ? "Starting the LGMod service" : "LGMod service offline"} />}
      </nav>

      {section === "library" && <aside className="game-list">
        <div className="game-list-head" data-tauri-drag-region>
          <div className="library-search-slot">
            {searchOpen ? <div className="search library-search" role="search"><input ref={searchInput} aria-label="Search games" placeholder="Search games" value={query} onChange={(event) => setQuery(event.target.value)} onKeyDown={event => { if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); setQuery(""); setSearchOpen(false); } }} /><button className="button icon small ghost" aria-label="Close game search" data-tooltip="Clear and close search (Esc)" onClick={() => { setQuery(""); setSearchOpen(false); }}><CloseIcon /></button></div>
              : <button ref={searchButton} className="button icon" data-tooltip="Search games (Ctrl+F)" aria-label="Search games" aria-expanded="false" onClick={openSearch}><SearchIcon /></button>}
          </div>
          <button className="button icon" onClick={() => void refresh()} disabled={loading} data-tooltip="Refresh library" aria-label="Refresh library"><RefreshIcon /></button>
          <button className="button icon" onClick={showAddGame} disabled={loading || busyAction !== null || Boolean(preview)} data-tooltip="Add game" aria-label="Add game"><PlusIcon /></button>
        </div>
        <h2 className="game-list-title">Games</h2>
        <div className="game-groups" tabIndex={0} aria-label="Game library list" aria-busy={startupLoading}>
          {startupLoading ? <GameListSkeleton/> : visibleGames.map(entry => entry.kind === "minecraft"
            ? <button key={entry.id} className={`game-item ${minecraftSelected ? "active" : ""}`} onClick={() => selectGame("family:minecraft")}><span className="game-thumb"><MinecraftCover /></span><span className="game-item-text"><strong>{entry.name}</strong><small>Instances</small></span></button>
            : listItem(entry.game))}
          {!loading && visibleGames.length === 0 && <p className="muted no-match">{query ? `No games match “${query}”.` : "No games found."}</p>}
          {!startupLoading && minecraftError && <div className="no-match"><p className="muted" role="status">Minecraft discovery failed.</p><button className="button small" disabled={minecraftLoading} onClick={() => void refreshMinecraft()}>Retry</button><details><summary>Details</summary><small>{minecraftError}</small></details></div>}
        </div>
        <footer className="game-list-foot">{startupLoading ? <div aria-hidden="true"><SkeletonBlock width={68} height={8}/></div> : <><i className={`tone-dot ${healthy ? "ready" : "error"}`} />{healthy ? `lgmd ${status.daemonVersion}` : "Service offline"}</>}<span>Local only</span></footer>
      </aside>}

      <main className="page" tabIndex={0} aria-label={section === "settings" ? "Settings" : "Game details"} aria-busy={section === "library" && startupLoading}>
        {!startupLoading && status.error && (
          <div className="service-banner" role="alert">
            <i className="tone-dot error" /><div><strong>{status.compatible ? "The LGMod service needs attention" : "The LGMod service is unavailable or outdated"}</strong><small>If you just updated, close the game before restarting the service.</small><details><summary>Technical details</summary><small>{status.error}</small></details></div>
            <button className="button small" onClick={() => void refresh()} disabled={loading}>Reconnect</button>
          </div>
        )}
        {section === "settings" ? settingsPage() : page()}
      </main>

      {outputText && <aside className="drawer report" role="dialog" aria-modal="false" aria-labelledby="output-preview-title"><header className="drawer-head"><h2 id="output-preview-title">Captured file preview</h2><button className="button icon ghost" aria-label="Close file preview" onClick={() => { outputRequest.current++; setOutputText(null); }}><CloseIcon /></button></header><code className="source">{outputText.path}</code><pre>{outputText.text || "Empty file"}</pre>{outputText.truncated && <p className="warn-text">Preview limited to the first 64 KiB.</p>}</aside>}
      {modMenu && (() => { const item = mods.find(mod => mod.id === modMenu.modId); return item ? <ModContextMenu mod={item} target={modMenu} locked={modMutationLocked} onClose={closeModMenu} onInspect={() => void inspectMod(item.id)} onReviewSource={() => void inspectMod(item.id, true)} onToggle={() => void toggleMod(item)} onDelete={() => requestDeleteMod(item)}
        versionActions={[...(item.versionCount > 1 ? [{label: `Switch version (${item.versionCount})…`, onClick: () => showVersions(item.id)}] : []), {label: "Merge as a version of…", disabled: modMutationLocked || mods.length < 2, onClick: () => void openMerge(item)}]} /> : null; })()}
      {mergeSource && <MergeModDialog source={mergeSource} mods={mods} suggestions={mergeSuggestions} loading={mergeLoading} busy={busyAction === `merge:${mergeSource.id}`} error={mergeError} onCancel={closeMerge} onConfirm={targetId => void confirmMerge(targetId)} />}
      {deleteTarget && <DeleteModDialog name={deleteTarget.name} busy={busyAction === `delete:${deleteTarget.id}`} locked={modMutationLocked} error={deleteError} onCancel={cancelDelete} onConfirm={() => void removeMod()} />}
      {modDetails && <aside className="drawer" role="dialog" aria-modal="false" aria-labelledby="mod-details-title">
        <header className="drawer-head"><h2 id="mod-details-title">{modDetails.mod.name}</h2><button className="button icon ghost" onClick={() => { modDetailsRequest.current++; setModDetails(null); }} aria-label="Close"><CloseIcon /></button></header>
        {!reviewingSource && <>
        <label className="field"><span>Name</span><div className="field-row"><input name="mod-detail-name" value={detailName} maxLength={120} onChange={(event) => setDetailName(event.target.value)} /><button className="button" disabled={!detailName.trim() || detailName.trim() === modDetails.mod.name || busyAction === modDetails.mod.id} onClick={() => void saveModName()}>Save</button></div></label>
        <div className="facts">
          <div><span>State</span><strong className={modDetails.mod.enabled ? "ok-text" : ""}>{modDetails.mod.enabled ? "Enabled" : "Disabled"}</strong></div>
          <div><span>Files</span><strong>{modDetails.mod.fileCount} mapped</strong></div>
          <div><span>Archive</span><strong className="mono" data-tooltip={modDetails.mod.archiveHash}>{modDetails.mod.archiveHash.slice(0, 12)}</strong></div>
          <div><span>Source</span><strong data-tooltip={modDetails.source?.originalPath}>{modDetails.source ? formatBytes(modDetails.source.archiveSize) : "Legacy import"}</strong></div>
        </div>
        {modDetails.source && <div><span className="label">Archive</span><code className="source">{modDetails.source.originalFilename}</code></div>}
        <ModVersionsSection versions={modDetails.versions} locked={modMutationLocked} busyVersionId={versionBusy}
          onUse={version => void changeVersion("use", version)} onDelete={version => void changeVersion("delete", version)} onMerge={() => void openMerge(modDetails.mod)} />
        </>}
        <NexusUpdateDetails update={modDetails.mod.nexusUpdate} hasSource={Boolean(modDetails.nexus?.selectedFileId)} busy={busyAction === "check_nexus_updates"} locked={!healthy || busyAction !== null || sourceBusy !== null}
          onCheck={() => void checkNexusUpdates()} onIdentify={() => void identifyCurrentSource()} onOpen={() => {void invoke("open_nexus_update", {modId: modDetails.mod.id}).catch(error => setArchiveError(String(error)));}} />
        <section ref={nexusSourceSection} tabIndex={-1} className="nexus-source" aria-labelledby="nexus-source-title" aria-busy={sourceBusy === modDetails.mod.id}>
          <div className="field-row"><h3 id="nexus-source-title">Nexus source</h3><span className="spacer" /><button className="button small" disabled={sourceBusy !== null || busyAction !== null} onClick={() => void identifyCurrentSource()}>{sourceBusy === modDetails.mod.id ? "Checking…" : modDetails.nexus ? "Recheck source" : "Identify this mod"}</button></div>
          <p className="muted">Choose the Nexus file that matches your installed archive. Only the archive hash is sent to Nexus.</p>
          {reviewingSource && <div className="source-review-actions">
            <span className="muted" role="status">{sourceReviewsError ? "Source review queue unavailable." : sourceReviewsLoading ? "Updating source choices…" : sourceReviews.length ? `${sourceReviews.length} ${sourceReviews.length === 1 ? "mod needs" : "mods need"} a source choice.` : "No source choices waiting."}</span>
            {sourceReviews.find(item => item.id !== modDetails.mod.id) && <button className="button small" disabled={sourceBusy !== null} onClick={() => { const next = sourceReviews.find(item => item.id !== modDetails.mod.id); if (next) void inspectMod(next.id, true); }}>Next mod needing review</button>}
          </div>}
          {sourceError?.modId === modDetails.mod.id && <p className="warn-text" role="alert">{sourceError.message}</p>}
          {modDetails.nexus && <>
            <p className="muted">Checked {new Date(modDetails.nexus.checkedAt * 1000).toLocaleString()}</p>
            {modDetails.nexus.candidates.length === 0 ? <p>No matching file found on Nexus.</p>
              : !modDetails.nexus.selectedFileId && <p className="warn-text">{modDetails.nexus.candidates.length > 1 ? "Several files have this hash. Choose the correct source." : "No source is selected. Choose this match to confirm it."}</p>}
            {sourceCandidates(modDetails.nexus).map(candidate => <div className="nexus-candidate" key={candidate.fileId}>
              <strong>{candidate.modName}</strong><span>{candidate.version || "Version unavailable"} · Mod {candidate.modId} · File {candidate.fileId}</span>
              <small data-tooltip={candidate.fileName}>{candidate.fileName}</small>
              <div className="field-row"><button className="button small" onClick={() => void openNexusMod(candidate.fileId)}>Open on Nexus</button><span className="spacer" />{modDetails.nexus?.selectedFileId === candidate.fileId ? <><span className="ok-text">Selected source</span><button className="button small" disabled={sourceBusy !== null || busyAction !== null} onClick={() => void updateNexusSource(0)}>Change source</button></> : <button className="button small" disabled={sourceBusy !== null || busyAction !== null} onClick={() => void updateNexusSource(candidate.fileId)}>Use this source</button>}</div>
            </div>)}
          </>}
        </section>
        {reviewingSource ? <footer className="drawer-foot"><button className="button small ghost" onClick={() => setSourceReviewId(null)}>View mod details</button></footer> : <>
        <div><span className="label">Game destinations</span><div className="file-map">{modDetails.files.map((file) => <div key={file.destination}><span data-tooltip={`${file.sourcePath} → ${file.destination}`}>{file.destination}</span><em>{file.kind}</em></div>)}</div></div>
        <footer className="drawer-foot"><button className="button small danger" disabled={modMutationLocked} onClick={() => requestDeleteMod(modDetails.mod)}>Delete mod</button><span className="spacer" /><span className="mono muted">{modDetails.mod.id}</span></footer>
        </>}
      </aside>}

      {reportOpen && sessionReport && reportDisplay && <aside className="drawer report" aria-labelledby="report-title">
        <header className="drawer-head"><h2 id="report-title">{reportInfo?.label}</h2><button className="button icon ghost" onClick={() => setReportOpen(false)} aria-label="Close"><CloseIcon /></button></header>
        <div className="report-context"><span>{reportInfo?.savedAt}</span><span>{reportInfo?.policyLabel}</span><span>{reportInfo?.note}</span></div>
        <div className={`note ${reportDisplay.tone}`}><strong>{reportDisplay.title}</strong><span>{reportDisplay.detail}</span><span>{reportDisplay.next}</span></div>
        <p className="muted">Game process: {sessionReport.game_started ? "observed" : "not yet observed"} · Projection: {sessionReport.projection_visible ? "visible to the game" : "unconfirmed"} · Cleanup: {sessionReport.cleanup}</p>
        {sessionReport.redmod && <p className="muted">REDmod: {sessionReport.redmod.phase === "gameplay" ? sessionReport.redmod.cache_reused ? "validated cached deployment" : "deployment completed" : sessionReport.redmod.phase} · Order: {sessionReport.redmod.identity?.order.join(" → ") || "awaiting Steam runtime"}</p>}
        {sessionReport.frameworks.length > 0 && <div className="framework-list">{sessionReport.frameworks.map((framework) => <div key={framework.name}><i className={`tone-dot ${framework.state === "failed" ? "error" : framework.state === "unknown" ? "pending" : framework.state === "loaded_with_errors" ? "attention" : "ready"}`} /><strong>{framework.name}</strong><small>{framework.state === "unknown" ? "not confirmed" : framework.state === "loaded_with_errors" ? "loaded with errors" : framework.state}{framework.evidence ? ` · ${framework.evidence}` : ""}</small></div>)}</div>}
        {!!sessionReport.worker_attempts?.length && <details open><summary>Filesystem worker lifetimes</summary>{sessionReport.worker_attempts.map(attempt => <section key={attempt.record.intent.attempt_id}>
          <strong>{attempt.record.intent.role} · {attempt.state.replaceAll("_", " ")}</strong><p>{attempt.detail}</p>
          <small className="muted">Worker PID {attempt.record.worker?.pid ?? "not recorded"} · Supervisor PID {attempt.record.supervisor?.pid ?? "not recorded"}{attempt.record.progress ? ` · Last startup phase: ${attempt.record.progress.phase}` : ""}</small>
          {attempt.record.shutdown_reason && <p className="muted">Requested shutdown: {attempt.record.shutdown_reason}</p>}
        </section>)}</details>}
        {sessionReport.failures.failures.length > 0 && <details open><summary>Failed filesystem operations ({sessionReport.failures.failures.length})</summary>{sessionReport.failures.failures.map((failure) => <p key={`${failure.path}:${failure.operation}:${failure.errno}`}><code>{failure.path}</code><br />{failure.operation} · errno {failure.errno} · rule {failure.rule} · {failure.count} occurrence(s)</p>)}</details>}
        {sessionReport.failures.dropped > 0 && <p className="muted">{sessionReport.failures.dropped} additional diagnostic events omitted by the retention limit.</p>}
        {sessionReport.logs.map((log) => <details key={log.path}><summary>{log.path} {log.text ? "" : "(empty)"}</summary><pre>{log.text || "No log content was written."}</pre></details>)}
        <details><summary>Preview diagnostic export (review paths and logs before sharing)</summary><pre>{JSON.stringify(sessionReport, null, 2)}</pre></details>
        <footer className="drawer-foot"><span className="mono muted" data-tooltip={session.reportPath}>Retained locally</span><span className="spacer" /><button className="button small" onClick={() => void exportReport()}>Save report as JSON</button></footer>
      </aside>}

      {archiveError && <div className="toast" role="alert"><WarnIcon /><div><strong>LGMod couldn’t complete that action</strong><span>{archiveError}</span></div><button className="button icon ghost small" onClick={() => setArchiveError(null)} aria-label="Dismiss"><CloseIcon /></button></div>}

      {addGameOpen && <div className="modal-backdrop">
        <section ref={addGameDialog} className="dialog add-game-dialog" role="dialog" aria-modal="true" aria-busy={addingGame} aria-labelledby="add-game-title">
          <header className="drawer-head"><h2 id="add-game-title">Add game</h2><button className="button icon ghost" aria-label="Close add game" disabled={addingGame} onClick={() => setAddGameOpen(false)}><CloseIcon /></button></header>
          <div className="add-game-search"><label className="search"><SearchIcon /><input aria-label="Search installed games" placeholder="Search installed games" value={detectedGameQuery} disabled={addingGame} onChange={event => setDetectedGameQuery(event.target.value)} /></label><button className="button" disabled={detectingGames || addingGame} onClick={() => void scanInstalledGames()}>{detectingGames ? "Scanning…" : "Scan again"}</button></div>
          <div className="detected-games" role="group" aria-label="Installed games" aria-busy={detectingGames}>
            <div className="detected-games-head" aria-hidden="true"><span>Game</span><span>Source</span><span /></div>
            {detectingGames ? <p className="muted" role="status">Looking for installed games…</p>
              : gameDetectionError ? <div className="warn-text" role="alert"><p>Couldn’t scan installed games.</p><details><summary>Details</summary>{gameDetectionError}</details></div>
              : matchingGamesToAdd.length ? matchingGamesToAdd.map(candidate => <button key={candidate.gameId} className={`detected-game ${selectedDetectedGame === candidate.gameId ? "selected" : ""}`} aria-pressed={selectedDetectedGame === candidate.gameId} disabled={addingGame} onClick={() => setSelectedDetectedGame(candidate.gameId)}><strong>{candidate.name}</strong><span className="detected-game-source">{candidate.platform === "steam" ? "Steam" : candidate.platform}</span><span className="detected-game-check">{selectedDetectedGame === candidate.gameId && <CheckIcon />}</span></button>)
              : <p className="muted" role="status">{gamesToAdd.length ? "No games match your search." : detectedGames.length ? "All detected games are already in your library." : "No installed games found."}</p>}
          </div>
          {addGameMessage && <p className="warn-text" role="alert">{addGameMessage}</p>}
          <footer className="drawer-foot">
            <button className="button" disabled={addingGame} onClick={() => void chooseGame()}>Browse for game…</button><span className="spacer" />
            <button className="button" disabled={addingGame} onClick={() => setAddGameOpen(false)}>Cancel</button>
            <button className="button primary" disabled={addingGame || detectingGames || !matchingGamesToAdd.some(game => game.gameId === selectedDetectedGame)} onClick={() => void addDetectedGame()}>{addingGame ? "Adding…" : "Add game"}</button>
          </footer>
        </section>
      </div>}

      {batch && <div className="modal-backdrop" role="presentation">
        <section ref={batchDialog} tabIndex={-1} className="dialog batch-dialog" role="dialog" aria-modal="true" aria-labelledby="batch-title" aria-busy={inspecting || installing}>
          <header className="drawer-head"><div><h2 id="batch-title">Import mods</h2><small className="muted">{inspecting ? "Checking archives…" : `${batch.filter(item => item.status === "imported").length} imported · ${batch.filter(item => item.status === "duplicate").length} exact duplicates skipped · ${batch.filter(item => item.status === "error").length} errors`}</small></div><button className="button icon ghost" disabled={inspecting || installing} aria-label="Close batch import" onClick={() => setBatch(null)}><CloseIcon /></button></header>
          <p className="muted">Mods you already have are skipped. Nothing is installed until you confirm.</p>
          <p className="muted">After import, LGMod sends archive hashes to Nexus to identify their sources. Imports still work offline.</p>
          <div className="batch-entries">
            {batch.map(entry => <article className="batch-entry" key={entry.path}>
              <label className="batch-choice"><input type="checkbox" checked={entry.selected} disabled={entry.status !== "ready" || installing || inspecting} onChange={event => setBatch(current => current?.map(item => item.path === entry.path ? {...item, selected: event.target.checked} : item) ?? null)} /><span data-tooltip={entry.path}>{entry.path.split(/[\\/]/).pop()}</span></label>
              <p className={entry.status === "error" ? "warn-text" : "muted"}>{entry.message}</p>
              {entry.updateMatches?.length && ["ready", "importing", "imported"].includes(entry.status) ? <label className="field batch-update-choice"><span>Import as</span>
                <select value={entry.updateModId ?? ""} disabled={entry.status !== "ready" || installing || inspecting} onChange={event => setBatch(current => current?.map(item => item.path === entry.path ? {...item, updateModId: event.target.value} : item) ?? null)}>
                  {entry.updateMatches.slice(0, 3).map(match => <option key={match.modId} value={match.modId}>New version of {match.modName} · {confidenceLabel(match.confidence)}</option>)}
                  <option value="">A separate mod</option>
                </select></label> : null}
              {entry.preview && entry.status !== "duplicate" && <details><summary>Review destinations · {entry.preview.recognizedCount} / {entry.preview.entryCount} files</summary>
                {entry.preview.warnings.map((warning, index) => <p className="warn-text" key={index}>{warning}</p>)}
                <div className="file-map paired"><div className="file-map-head"><span>Archive file</span><span>Game destination</span><em /></div>{entry.preview.files.slice(0, batchLimits[entry.path] ?? 100).map(file => <div key={file.sourcePath} className={file.recognized ? "" : "ignored"}><span data-tooltip={file.sourcePath}>{file.sourcePath}</span><span data-tooltip={file.destination}>{file.destination || "Excluded"}</span><em /></div>)}</div>
                {entry.preview.files.length > (batchLimits[entry.path] ?? 100) && <button className="button small ghost" onClick={() => setBatchLimits(current => ({...current, [entry.path]: (current[entry.path] ?? 100) + 100}))}>Show more destinations</button>}
              </details>}
            </article>)}
          </div>
          <p className="muted">To customize destinations, import that archive on its own.</p>
          {installing && operation && <p role="status">{operation.message}</p>}
          <footer className="drawer-foot"><button className="button ghost" onClick={() => { if (installing || inspecting) batchStopped.current = true; else setBatch(null); }}>{installing ? "Stop after current import" : inspecting ? "Stop checking after this archive" : "Close"}</button><span className="spacer" /><button className="button primary" disabled={inspecting || installing || !batch.some(item => item.selected && item.status === "ready")} onClick={() => void importSelectedArchives()}>Import selected ({batch.filter(item => item.selected && item.status === "ready").length})</button></footer>
        </section>
      </div>}

      {preview && (
        <div className="modal-backdrop" role="presentation" onMouseDown={() => { if (!installing) setPreview(null); }}>
          <section className="dialog" role="dialog" aria-modal="true" aria-labelledby="import-title" onMouseDown={(event) => event.stopPropagation()}>
            <header className="drawer-head"><div><h2 id="import-title">{updateTarget ? "Import update" : "Import mod"}</h2><small className="mono muted">{preview.archivePath.split("/").pop()}</small></div><button className="button icon ghost" onClick={() => setPreview(null)} aria-label="Close" disabled={installing}><CloseIcon /></button></header>
            <p className="muted">After import, LGMod sends the archive hash to Nexus to identify its source. Import still works offline.</p>
            <UpdateTargetPicker matches={updateMatches} value={updateTarget} loading={matchesLoading} disabled={installing} onChange={setUpdateTarget} />
            {updateTarget ? <div className="field"><span>Name</span><strong>{mods.find(item => item.id === updateTarget)?.name ?? updateMatches.find(item => item.modId === updateTarget)?.modName}</strong></div>
              : <label className="field"><span>Name</span><input value={modName} maxLength={120} onChange={(event) => setModName(event.target.value)} /></label>}
            <div className="facts four">
              <div><span>Format</span><strong>{preview.format.toUpperCase()}</strong></div>
              <div><span>Archive</span><strong>{formatBytes(preview.archiveSize)}</strong></div>
              <div><span>Unpacked</span><strong>{formatBytes(preview.unpackedSize)}</strong></div>
              <div><span>Recognized</span><strong>{preview.recognizedCount} / {preview.entryCount}</strong></div>
            </div>
            {preview.warnings.map((warning) => <p className="warn-text" key={warning}><WarnIcon />{warning}</p>)}
            <div className="row"><button className="button small" disabled={installing || inspecting} onClick={() => setMappingEditor(value => !value)}>{mappingEditor ? "Hide mapping editor" : "Edit destinations"}</button>{mappingEditor && <button className="button small" disabled={installing || inspecting} onClick={() => void validateMappings()}>{inspecting ? "Validating…" : "Validate destinations"}</button>}<span className={mappingValidated ? "muted" : "warn-text"}>{mappingValidated ? "Destinations validated" : "Validate edited destinations before import"}</span></div>
            {mappingEditor && <p className="muted">Use game-relative paths inside supported mod roots, such as archive/pc/mod, r6/scripts or red4ext. Leave a destination empty to skip that file.</p>}
            <label className="field"><span>Find archive files</span><input value={archiveQuery} onChange={event => { setArchiveQuery(event.target.value); setArchiveLimit(100); }} placeholder="Path or destination" /></label>
            <div className="file-map paired">
              <div className="file-map-head"><span>Archive file</span><span>Game destination</span><em /></div>
              {preview.files.filter(file => `${file.sourcePath} ${mappingDraft[file.sourcePath] ?? file.destination}`.toLowerCase().includes(archiveQuery.toLowerCase())).slice(0, archiveLimit).map((file) => (
                <div className={file.recognized ? "" : "ignored"} key={file.sourcePath}>
                  <span data-tooltip={file.sourcePath}>{file.sourcePath}</span>
                  {mappingEditor ? <input aria-label={`Destination for ${file.sourcePath}`} value={mappingDraft[file.sourcePath] ?? ""} disabled={installing || inspecting} placeholder="Excluded" onChange={event => { setMappingDraft(current => ({...current, [file.sourcePath]: event.target.value})); setMappingValidated(false); }} /> : <span data-tooltip={file.destination}>{file.destination || "Ignored"}</span>}
                  <em>{file.kind}</em>
                </div>
              ))}
            </div>
            {preview.files.filter(file => `${file.sourcePath} ${mappingDraft[file.sourcePath] ?? file.destination}`.toLowerCase().includes(archiveQuery.toLowerCase())).length > archiveLimit && <button className="button small" onClick={() => setArchiveLimit(value => value + 100)}>Show another 100 files</button>}
            {installing && <div className="import-progress"><strong>{operation?.message || "Starting import…"}</strong><span>{operation?.totalUnits ? `${operationPercent}%` : "Working…"}</span><span className="progress"><i style={{ width: `${operationPercent}%` }} /></span></div>}
            <footer className="drawer-foot"><span className="mono muted" data-tooltip={preview.sha256}>sha256 {preview.sha256.slice(0, 12)}…</span><span className="spacer" /><button className="button ghost" onClick={() => installing ? void cancelCurrentOperation() : setPreview(null)} disabled={inspecting || (installing && operation?.cancelRequested)}>{installing ? operation?.cancelRequested ? "Cancelling…" : "Cancel import" : "Cancel"}</button><button className="button primary" onClick={() => void importArchive()} disabled={!preview.canImport || !modName.trim() || installing || inspecting || matchesLoading || !mappingValidated}>{installing ? "Importing…" : updateTarget ? "Add as new version" : "Import"}</button></footer>
          </section>
        </div>
      )}
    </div>
  );
}

export default App;
