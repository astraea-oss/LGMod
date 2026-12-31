import type { NexusUpdate } from "./NexusUpdateDetails.tsx";

export type GameId = `steam:${string}` | `minecraft:${string}` | `prism:${string}` | `curseforge:${string}`;

export type DaemonStatus = {
  connected: boolean;
  compatible: boolean;
  daemonVersion: string;
  apiVersion: number;
  state: string;
  socketPath: string;
  databasePath: string;
  error: string | null;
};

export type GameSummary = {
  gameId: GameId;
  capabilities: {
    import: boolean;
    manageMods: boolean;
    prepare: boolean;
    activate: boolean;
    launch: boolean;
    settings: boolean;
    conflicts: boolean;
    nexus: boolean;
    loadOrder: boolean;
  };
  name: string;
  platform: string;
  installPath: string;
  buildId: string;
  runtime: string;
  state: string;
};

export type SettingsDecision = { owner: string; name: string; state: string; reason: string };
export type ModConfiguration = { id: string; name: string; createdAt: number; modCount: number; enabledCount: number };

export type SessionSummary = {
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
  startupProgress?: {
    phase: "initializing" | "verifying" | "indexing" | "mounting";
    completed: number;
    total: number;
    path: string;
  } | null;
};

export type ConflictSummary = {
  destination: string;
  winnerModId: string;
  providers: { modId: string; modName: string }[];
};

export type PreparationSummary = {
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

export type OperationSummary = {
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

export type VerificationSummary = {
  valid: boolean;
  generationId: string;
  entryCount: number;
  checks: string[];
  error: string;
};

export type ModMatch = {
  modId: string;
  modName: string;
  version: string;
  confidence: "certain" | "likely" | "possible";
  reasons: string[];
  sharedFiles: number;
  addedFiles: number;
  removedFiles: number;
};

export type DuplicateMod = { sourceModId: string; target: ModMatch };

export type ModVersion = {
  id: string;
  archiveHash: string;
  archiveFormat: string;
  importedAt: number;
  fileCount: number;
  originalFilename: string;
  archiveSize: number;
  version: string;
  versionFromFilename: boolean;
  nexusFileId: number;
  active: boolean;
};

export type ModSummary = {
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

export type NexusCandidate = {
  gameDomain: string;
  modId: number;
  fileId: number;
  modName: string;
  fileName: string;
  version: string;
};

export type NexusSource = {
  md5: string;
  checkedAt: number;
  selectedFileId: number;
  candidates: NexusCandidate[];
};

export type ModDetails = {
  mod: ModSummary;
  files: { sourcePath: string; destination: string; kind: string; contentSha256: string; size: number }[];
  source: { kind: string; originalPath: string; originalFilename: string; archiveSize: number; importedAt: number } | null;
  nexus: NexusSource | null;
  versions: ModVersion[];
};

export type LibrarySnapshot = {
  daemon: DaemonStatus;
  integrationGameId: GameId;
  games: GameSummary[];
  mods: ModSummary[];
  conflicts: ConflictSummary[];
  preparation: PreparationSummary;
  session: SessionSummary;
  settings: SettingsDecision[];
};

export type ArchiveFilePreview = {
  sourcePath: string;
  destination: string;
  kind: string;
  size: number;
  recognized: boolean;
};

export type ArchivePreview = {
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

export type RetainedFile = { path: string; category: string; owner: string; size: number; deleted: boolean };
export type RetainedSession = {
  id: string;
  modifiedAt: number;
  sealed: boolean;
  gameBuild: string;
  files: RetainedFile[];
  totalFileCount: number;
  error: string | null;
};
export type DesktopPreferences = {
  preferences: { renderer: "auto" | "xwayland" | "native-wayland" };
  configPath: string;
  dataPath: string;
  storePath: string;
  archivesPath: string;
  outputsPath: string;
  steamRoots: string[];
  effectiveBackend: string;
};

export type MinecraftOrigin = "native" | "prism" | "curseforge";

// What LGMod supports for the instance's origin; canImport and canLaunch say
// whether those actions can run right now.
export type MinecraftCapabilities = {
  canEditMetadata: boolean;
  canLaunchDirect: boolean;
  canLaunchPrism: boolean;
  canAdopt: boolean;
};

export type LoaderId = "vanilla" | "fabric" | "quilt" | "neoforge" | "forge";

export type MinecraftInstance = {
  gameId: GameId;
  origin: MinecraftOrigin;
  capabilities: MinecraftCapabilities;
  instanceId: string;
  name: string;
  instanceDirectory: string;
  gameDirectory: string;
  minecraftVersion: string;
  loader: string;
  /** Empty when the loader is not confirmed. */
  loaderId: LoaderId | "";
  loaderVersion: string;
  javaOverride: string;
  warnings: string[];
  canImport: boolean;
  canLaunch: boolean;
  lastPlayed?: number;
};

// Null and empty values are chosen automatically.
export type MinecraftRuntimeSettings = {
  javaPath: string | null;
  minMemoryMb: number | null;
  maxMemoryMb: number | null;
  jvmArguments: string[];
  window: { width: number; height: number } | null;
};

export type MinecraftVersion = { id: string; kind: string };
export type MinecraftLoaderVersion = { version: string; stable: boolean };
type InstanceMetadata = { name: string; minecraftVersion: string; loader: string; loaderVersion: string };

export type MinecraftSnapshot = {
  instancesDirectory: string;
  instances: MinecraftInstance[];
  issues: { instanceId: string; detail: string }[];
};

export type MinecraftMod = {
  legacyForge?: { kind: string; warnings: string[] };
  bundled?: boolean;
  id: string;
  name: string;
  version: string;
  loader: string;
  dependencies: { id: string; range: unknown; kind: string }[];
};

export type ModrinthVersion = {
  projectId: string;
  versionId: string;
  projectTitle: string | null;
  name: string;
  versionNumber: string;
  versionType: string;
  datePublished: string;
  gameVersions: string[];
  loaders: string[];
  fileName: string;
  metadataWarning: string | null;
};

export type ModrinthSource = {
  sha256: string;
  sha512: string;
  checkedAt: number;
  attemptedAt: number;
  version: ModrinthVersion | null;
  error: string | null;
};

export type MinecraftSession = {
  id: string;
  state: string;
  detail: string;
  visibilityConfirmed: boolean;
  worker: { pid: number } | null;
  game: { pid: number } | null;
  // Missing from sessions of older services.
  exitCode?: number | null;
  exitSignal?: number | null;
  // Paths inside the game directory.
  crashReports?: string[];
  // LGMod started Java itself, so it has the game's log.
  direct?: boolean;
};

export type MinecraftWorkspaceSnapshot = {
  // Missing only from services older than runtime settings.
  runtimeSettings?: MinecraftRuntimeSettings;
  systemMemoryMb?: number | null;
  inventory: {
    jars: { path: string; filename: string; enabled: boolean; mods: MinecraftMod[]; issues: string[] }[];
    issues: { owner: string; dependency: string; requirement: string; installed: string; severity: string; detail: string }[];
  };
  managedMods: { id: string; filename: string; kind: string; source: string; enabled: boolean; mods: MinecraftMod[]; unverified?: boolean }[];
  configurations: { id: string; name: string }[];
  modrinthSources?: Record<string, ModrinthSource>;
  prepared: boolean;
  projectionRoots: string[];
  session: MinecraftSession | null;
  // Operation that is installing and starting the instance.
  launchOperation?: string | null;
  canLaunch: boolean;
  // Who would start the game now, and what the user chose. Null is automatic.
  launcher?: MinecraftLauncher | null;
  launcherChoice?: MinecraftLauncher | null;
  launcherReason?: string;
  launchProblem?: string | null;
  // What LGMod does differently from the instance's own launcher.
  launchNotes?: string[];
  // What the instance's own launcher sets where runtimeSettings is automatic.
  launcherSettings?: MinecraftRuntimeSettings;
  adoptionOperation?: string | null;
  manualDownloads?: ManualDownload[];
  manualLinks?: { name: string; url: string }[];
};

export type MinecraftLauncher = "direct" | "prism";

/** A modpack file that only the user can download. */
export type ManualDownload = {
  id: string;
  projectId: number;
  fileId: number;
  name: string | null;
  filename: string | null;
  sha1: string | null;
  url: string;
  required: boolean;
  reason: string;
};

export type MinecraftModpack = {
  format: "modrinth" | "curseforge";
  name: string;
  version: string;
  minecraftVersion: string;
  loader: string;
  loaderVersion: string;
  fileCount: number;
  optionalFiles: string[];
  notes: string[];
};

export type CurseForgeKeyStatus = {
  storage: "" | "keyring" | "file" | "environment";
  storageConfirmationRequired: boolean;
  detail: string;
};

export type MinecraftAccount = {
  id: string;
  profileId: string;
  username: string;
  active: boolean;
  /** Unix seconds; 0 when ownership is not verified. */
  ownershipVerifiedAt: number;
  storage: "keyring" | "file";
};

export type MinecraftAccounts = {
  accounts: MinecraftAccount[];
  clientId: string;
  clientIdSource: "none" | "saved" | "environment";
  /** Why signing in is impossible; empty when it is possible. */
  clientIdProblem: string;
};

export type MinecraftSignIn = {
  id: string;
  state: "storage_confirmation_required" | "waiting" | "verifying" | "saving" | "succeeded" | "failed" | "cancelled";
  userCode: string;
  verificationUri: string;
  expiresAt: number;
  detail: string;
};

export type JavaRuntime = {
  source: "managed" | "system";
  executable: string;
  major: number;
  version: string;
  vendor: string;
  architecture: string;
  headless: boolean;
};

export type JavaSnapshot = {
  runtimes: JavaRuntime[];
  downloads: OperationSummary[];
  architecture: string;
};

export type JavaResolution = {
  requiredMajor: number;
  selection: "override" | "managed" | "system" | "download";
  runtime: JavaRuntime | null;
  warnings: string[];
};

export type DesktopCommandMap = {
  library_snapshot: { args: undefined; result: LibrarySnapshot };
  minecraft_library: { args: { instancesDirectory: string | null }; result: MinecraftSnapshot };
  delete_minecraft_instance: { args: { instancesDirectory: string; instanceId: string; instanceDirectory: string; gameId: GameId }; result: void };
  create_minecraft_instance: { args: InstanceMetadata; result: MinecraftInstance };
  update_minecraft_instance: { args: { gameId: GameId } & InstanceMetadata; result: MinecraftInstance };
  set_minecraft_runtime_settings: {
    args: { gameId: GameId; instancesDirectory: string; settings: MinecraftRuntimeSettings };
    result: void;
  };
  minecraft_versions: { args: { refresh: boolean }; result: { versions: MinecraftVersion[]; refreshError: string } };
  minecraft_loader_versions: {
    args: { loader: string; minecraftVersion: string };
    result: { available: boolean; versions: MinecraftLoaderVersion[] };
  };
  minecraft_workspace: {
    args: { gameId: GameId; instancesDirectory: string; action: string } & Record<string, unknown>;
    result: MinecraftWorkspaceSnapshot;
  };
  open_minecraft_modrinth_page: { args: { gameId: GameId; instancesDirectory: string; modId: string; version: boolean }; result: void };
  open_forge_support_page: { args: undefined; result: void };
  start_minecraft_launch: {
    args: { gameId: GameId; instancesDirectory: string; offline: boolean };
    result: { operation: OperationSummary | null; offlineReason: string };
  };
  start_minecraft_adoption: {
    args: { gameId: GameId; instancesDirectory: string; instanceDirectory: string; moveFiles: boolean };
    result: OperationSummary;
  };
  preview_minecraft_modpack: { args: { path: string }; result: MinecraftModpack };
  start_minecraft_modpack_import: { args: { path: string; name: string; skipFiles: string[] }; result: OperationSummary };
  curse_forge_key: { args: undefined; result: CurseForgeKeyStatus };
  set_curse_forge_key: { args: { key: string; allowFileStorage: boolean }; result: CurseForgeKeyStatus };
  open_minecraft_download_page: {
    args: { gameId: GameId; instancesDirectory: string; downloadId: string | null; link: number | null };
    result: void;
  };
  minecraft_log: { args: { gameId: GameId; sessionId: string; position: number | null }; result: { start: number; end: number; text: string } };
  minecraft_crash_report: { args: { gameId: GameId; sessionId: string; name: string }; result: { text: string; path: string; shortened: boolean } };
  minecraft_accounts: { args: undefined; result: MinecraftAccounts };
  set_minecraft_client_id: { args: { clientId: string }; result: MinecraftAccounts };
  set_active_minecraft_account: { args: { accountId: string }; result: MinecraftAccounts };
  remove_minecraft_account: { args: { accountId: string }; result: MinecraftAccounts };
  check_minecraft_account: { args: { accountId: string }; result: void };
  start_minecraft_sign_in: { args: { allowFileStorage: boolean }; result: MinecraftSignIn };
  minecraft_sign_in: { args: { signInId: string }; result: MinecraftSignIn };
  cancel_minecraft_sign_in: { args: { signInId: string }; result: MinecraftSignIn };
  open_minecraft_sign_in_page: { args: { signInId: string }; result: void };
  java_runtimes: { args: undefined; result: JavaSnapshot };
  resolve_java_runtime: { args: { minecraftVersion: string; javaOverride: string }; result: JavaResolution };
  download_java_runtime: { args: { major: number }; result: OperationSummary };
  discover_games: { args: undefined; result: GameSummary[] };
  add_game: { args: { path: string }; result: GameSummary };
  game_art: { args: { gameId: string; kind: string }; result: ArrayBuffer };
  desktop_preferences: { args: undefined; result: DesktopPreferences };
  save_desktop_preferences: { args: { preferences: { renderer: string } }; result: void };
  retained_outputs: { args: { gameId: GameId }; result: RetainedSession[] };
  preview_retained_file: { args: { gameId: GameId; sessionId: string; path: string }; result: { text: string; truncated: boolean } };
  export_session_report: { args: { gameId: GameId; path: string }; result: void };
  session_status: { args: { gameId: GameId }; result: SessionSummary };
  activate_mods: { args: { gameId: GameId }; result: SessionSummary };
  deactivate_mods: { args: { sessionId: string }; result: SessionSummary };
  launch_modded: { args: { gameId: GameId; diagnosticLogging: boolean }; result: SessionSummary };
  reset_owner_settings: { args: { gameId: GameId; owner: string }; result: void };
  open_managed_folder: { args: { kind: string }; result: void };
  preview_archive: {
    args: { gameId: GameId; path: string; mappings?: { sourcePath: string; destination: string }[] };
    result: ArchivePreview;
  };
  find_mod_matches: {
    args: { gameId: GameId; archiveName?: string; destinations?: string[]; modId?: string };
    result: ModMatch[];
  };
  find_duplicate_mods: { args: { gameId: GameId }; result: DuplicateMod[] };
  start_import: {
    args: {
      gameId: GameId;
      path: string;
      expectedSha256: string;
      name: string;
      mappings: { sourcePath: string; destination: string }[];
      updateModId: string | null;
    };
    result: OperationSummary;
  };
  prepare_mods: { args: { gameId: GameId }; result: OperationSummary };
  identify_nexus_sources: { args: { gameId: GameId; refresh: boolean }; result: OperationSummary };
  check_nexus_updates: { args: { gameId: GameId; refresh: boolean }; result: OperationSummary };
  operation_status: { args: { operationId: string }; result: OperationSummary };
  cancel_operation: { args: { operationId: string }; result: OperationSummary };
  get_mod: { args: { modId: string }; result: ModDetails };
  set_mod_enabled: { args: { modId: string; enabled: boolean }; result: ModSummary };
  set_all_mods_enabled: { args: { gameId: GameId; enabled: boolean }; result: void };
  rename_mod: { args: { modId: string; name: string }; result: ModSummary };
  remove_mod: { args: { modId: string }; result: ModSummary };
  set_mod_version: { args: { modId: string; versionId: string }; result: ModSummary };
  delete_mod_version: { args: { modId: string; versionId: string }; result: ModSummary };
  merge_mods: { args: { targetModId: string; sourceModId: string }; result: ModSummary };
  mod_configurations: { args: { gameId: GameId }; result: ModConfiguration[] };
  save_mod_configuration: { args: { gameId: GameId; name: string }; result: ModConfiguration };
  apply_mod_configuration: { args: { gameId: GameId; configurationId: string }; result: void };
  delete_mod_configuration: { args: { gameId: GameId; configurationId: string }; result: ModConfiguration[] };
  set_conflict_winner: { args: { gameId: GameId; destination: string; winnerModId: string }; result: ConflictSummary };
  verify_generation: { args: { gameId: GameId; generationId: string }; result: VerificationSummary };
  identify_nexus_source: { args: { modId: string; refresh: boolean }; result: NexusSource };
  select_nexus_source: { args: { modId: string; fileId: number }; result: NexusSource };
  open_nexus_mod: { args: { modId: string; fileId: number }; result: void };
  open_mod_nexus_page: { args: { modId: string }; result: void };
  open_nexus_update: { args: { modId: string }; result: void };
};

export type DesktopCommandName = keyof DesktopCommandMap;

export type StoragePort = Pick<Storage, "getItem" | "setItem" | "removeItem">;

export type DialogOpenOptions = {
  directory?: boolean;
  multiple?: boolean;
  title?: string;
  filters?: { name: string; extensions: string[] }[];
};

export type DialogSaveOptions = {
  defaultPath?: string;
  filters?: { name: string; extensions: string[] }[];
};

export type DialogConfirmOptions = {
  title?: string;
  kind?: "info" | "warning" | "error";
  okLabel?: string;
  cancelLabel?: string;
};

export type DialogPort = {
  open(options: DialogOpenOptions): Promise<string | string[] | null>;
  save(options: DialogSaveOptions): Promise<string | null>;
  confirm(message: string, options?: DialogConfirmOptions): Promise<boolean>;
};

export type ClipboardPort = { writeText(text: string): Promise<void> };

export type DesktopTransport = {
  invoke<K extends DesktopCommandName>(
    command: K,
    ...args: DesktopCommandMap[K]["args"] extends undefined ? [] : [args: DesktopCommandMap[K]["args"]]
  ): Promise<DesktopCommandMap[K]["result"]>;
  storage: StoragePort;
  sleep(ms: number): Promise<void>;
  dialogs: DialogPort;
  clipboard: ClipboardPort;
  /** Calls back with the paths of files dropped on the window, until disposed. */
  onFilesDropped(handler: (paths: string[]) => void): () => void;
};
