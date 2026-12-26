import type {
  ArchivePreview,
  DesktopTransport,
  DuplicateMod,
  GameId,
  GameSummary,
  MinecraftSnapshot,
  ModMatch,
  ModSummary,
  ModVersion,
  StoragePort,
} from "./transport.ts";

// --- Game identity & library entries ---

// Never infer a launcher from a display name or a bare numeric ID in the UI.
export function isGameId(value: unknown): value is GameId {
  if (typeof value !== "string") return false;
  if (/^steam:[1-9][0-9]*$/.test(value)) {
    return value.length <= 26 && BigInt(value.slice(6)) <= 18446744073709551615n;
  }
  const platform = ["minecraft:", "prism:", "curseforge:"].find((prefix) => value.startsWith(prefix));
  if (!platform) return false;
  const local = value.slice(platform.length);
  return (
    local.length > 0 &&
    new TextEncoder().encode(local).length <= 200 &&
    ![".", ".."].includes(local) &&
    !local.startsWith("-") &&
    !/[\p{Cc}/\\:]/u.test(local)
  );
}

export type GameLibraryEntry<T extends { gameId: GameId; name: string } = GameSummary> =
  | { kind: "game"; id: GameId; name: string; game: T }
  | { kind: "minecraft"; id: "family:minecraft"; name: "Minecraft" };

// A family entry exists only when discovery returned a readable installation.
// Failed/unfinished scans and arbitrary folders with errors are not games.
export function gameLibraryEntries<T extends { gameId: GameId; name: string }>(
  games: T[],
  minecraft: MinecraftSnapshot | null | undefined,
): GameLibraryEntry<T>[] {
  const entries: GameLibraryEntry<T>[] = games.map((game) => ({
    kind: "game",
    id: game.gameId,
    name: game.name,
    game,
  }));
  if (minecraft?.instances.length) {
    entries.push({ kind: "minecraft", id: "family:minecraft", name: "Minecraft" });
  }
  return entries.sort(
    (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" }) || a.id.localeCompare(b.id),
  );
}

// --- Preparation, launch, session & game status presentation ---

export function preparationValidity(
  preparation: { prepared: boolean; generationId: string; state: string; gameBuildId: string },
  currentBuildId?: string,
): { prepared: boolean; state: string } {
  if (preparation.generationId && preparation.gameBuildId && currentBuildId && preparation.gameBuildId !== currentBuildId) {
    return { prepared: false, state: "build_changed" };
  }
  return { prepared: preparation.prepared, state: preparation.state };
}

export function preparationIssue(
  preparation: { generationId: string; state: string; gameBuildId: string },
  currentBuildId?: string,
): string {
  if (!preparation.generationId) return "The launch plan hasn’t been prepared yet.";
  if (preparation.state === "build_changed") {
    const versions =
      preparation.gameBuildId && currentBuildId && preparation.gameBuildId !== currentBuildId
        ? ` (${preparation.gameBuildId} → ${currentBuildId})`
        : "";
    return `Steam build changed${versions}. Prepare again for the installed version.`;
  }
  if (preparation.state === "installation_changed") return "The game installation folder changed. Prepare again.";
  return "The game installation or mod selection changed. Prepare again.";
}

export function launchBlocker({
  healthy,
  busy,
  prepared,
  settingsBlocked,
  steamConfigured,
  preparationReason,
}: {
  healthy: boolean;
  busy: boolean;
  prepared: boolean;
  settingsBlocked: boolean;
  steamConfigured: boolean;
  preparationReason?: string;
}): string {
  if (!healthy) return "Reconnect the LGMod service before launching.";
  if (busy) return "Wait for the current operation to finish.";
  if (!prepared) return preparationReason || "Prepare the current mod plan first.";
  if (settingsBlocked) return "Review incompatible settings in Overview.";
  if (!steamConfigured) return "Add the LGMod wrapper to Steam launch options, then confirm it in Overview.";
  return "";
}

export function overviewVisibility({
  sessionPresent,
  importing,
  hasLaunchOptions,
  settingsCount,
  hasReport,
}: {
  sessionPresent: boolean;
  importing: boolean;
  hasLaunchOptions: boolean;
  settingsCount: number;
  hasReport: boolean;
}) {
  return {
    session: sessionPresent,
    import: importing,
    plan: true,
    steam: !sessionPresent && hasLaunchOptions,
    settings: settingsCount > 0,
    report: hasReport,
  };
}

export function sessionView(session: { state: string; launchState: string }) {
  if (session.state === "recovery_required") {
    return {
      label: "Recovery needed",
      tone: "error",
      canDeactivate: !["running", "redmod-build"].includes(session.launchState),
      hint: "Close the game, then recover this session.",
    };
  }
  if (session.state === "preparing") {
    return {
      label: "Preparing mods",
      tone: "pending",
      canDeactivate: false,
      hint: "Do not start the game directly while setup is in progress.",
    };
  }
  if (session.state === "draining") {
    return { label: "Cleaning up", tone: "pending", canDeactivate: false, hint: "Waiting for the mod filesystem to unmount." };
  }
  if (session.launchState === "redmod-build") {
    return {
      label: "Compiling REDmod before launch",
      tone: "pending",
      canDeactivate: false,
      hint: "The game starts once compilation finishes.",
    };
  }
  if (session.launchState === "running") {
    return {
      label: "Cyberpunk is running",
      tone: "ready",
      canDeactivate: false,
      hint: "Exit the game normally to finish and retain compatible settings.",
    };
  }
  if (["requested", "claimed"].includes(session.launchState)) {
    return {
      label: "Waiting for Steam to start Cyberpunk",
      tone: "pending",
      canDeactivate: false,
      hint: "Waiting for the game to launch.",
    };
  }
  return { label: "Mods mounted (game not started)", tone: "ready", canDeactivate: true, hint: "Mods are mounted for inspection." };
}

export function gameStatus({
  integrated,
  healthy,
  session,
  preparing,
  prepared,
  settingsBlocked,
  steamConfigured,
  diagnosticsFailed = false,
}: {
  integrated: boolean;
  healthy: boolean;
  session: { present: boolean; state: string; launchState: string };
  preparing: boolean;
  prepared: boolean;
  settingsBlocked: boolean;
  steamConfigured: boolean;
  diagnosticsFailed?: boolean;
}): { label: string; tone: "ready" | "pending" | "attention" | "error" | "idle" } {
  if (!integrated) return { label: "No integration yet", tone: "idle" };
  if (!healthy) return { label: "Service offline", tone: "error" };
  if (session.present) {
    if (session.state === "recovery_required") return { label: "Recovery needed", tone: "error" };
    if (session.state === "preparing") return { label: "Preparing", tone: "pending" };
    if (session.state === "draining") return { label: "Cleaning up", tone: "pending" };
    if (session.launchState === "redmod-build") return { label: "Compiling REDmod", tone: "pending" };
    if (session.launchState === "running") {
      return { label: diagnosticsFailed ? "Running · diagnostics failed" : "Running", tone: diagnosticsFailed ? "error" : "ready" };
    }
    if (["requested", "claimed"].includes(session.launchState)) return { label: "Waiting for Steam", tone: "pending" };
    return {
      label: diagnosticsFailed ? "Mounted · diagnostics failed" : "Mods mounted",
      tone: diagnosticsFailed ? "error" : "ready",
    };
  }
  if (preparing) return { label: "Preparing", tone: "pending" };
  if (!prepared) return { label: "Needs prepare", tone: "attention" };
  if (settingsBlocked) return { label: "Settings need review", tone: "attention" };
  if (!steamConfigured) return { label: "Steam setup needed", tone: "attention" };
  if (diagnosticsFailed) return { label: "Last session needs review", tone: "error" };
  return { label: "Ready", tone: "ready" };
}

export function sourceCandidates<T extends { fileId: number }>(source: { selectedFileId: number; candidates: T[] }): T[] {
  if (!source.selectedFileId) return source.candidates;
  return source.candidates.filter((candidate) => candidate.fileId === source.selectedFileId);
}

export function sourceNeedsChoice(source: { selectedFileId: number; candidates: unknown[] } | null): boolean {
  return source != null && source.selectedFileId === 0 && source.candidates.length > 0;
}

// --- Mod columns & sorting ---

export type ColumnId =
  | "name"
  | "installed"
  | "files"
  | "version"
  | "updates"
  | "category"
  | "state"
  | "source"
  | "format"
  | "archive"
  | "nexus"
  | "id"
  | "type"
  | "filename"
  | "modId";

export type ModSort = { column: ColumnId; direction: "asc" | "desc" };
export type ColumnPreferences = {
  visible: ColumnId[];
  widths: Record<ColumnId, number>;
  fixedName: boolean;
  sort: ModSort | null;
};
export type ModColumn = { id: ColumnId; label: string; width: number; min: number; max: number };

export const modColumns: ModColumn[] = [
  { id: "name", label: "Name", width: 240, min: 140, max: 900 },
  { id: "installed", label: "Installed", width: 140, min: 100, max: 360 },
  { id: "files", label: "Files", width: 60, min: 50, max: 200 },
  { id: "version", label: "Version", width: 110, min: 70, max: 360 },
  { id: "updates", label: "Updates", width: 160, min: 130, max: 360 },
  { id: "category", label: "Category", width: 170, min: 100, max: 500 },
  { id: "state", label: "State", width: 110, min: 80, max: 260 },
  { id: "source", label: "Source", width: 110, min: 80, max: 260 },
  { id: "format", label: "Archive type", width: 100, min: 80, max: 240 },
  { id: "archive", label: "Archive hash", width: 150, min: 100, max: 600 },
  { id: "nexus", label: "Nexus mod ID", width: 110, min: 90, max: 240 },
  { id: "id", label: "LGMod ID", width: 220, min: 100, max: 600 },
];

export function columnWidth(id: ColumnId, value: number, columns: ModColumn[] = modColumns): number {
  const column = columns.find((item) => item.id === id);
  if (!column) return 0;
  return Number.isFinite(value) ? Math.round(Math.max(column.min, Math.min(column.max, value))) : column.width;
}

export function normaliseModColumns(
  value?: unknown,
  columns: ModColumn[] = modColumns,
  defaults: ColumnId[] = ["name", "installed", "files"],
): ColumnPreferences {
  const raw = value && typeof value === "object" ? (value as Record<string, unknown>) : null;
  const visible = Array.isArray(raw?.visible) ? (raw.visible as ColumnId[]) : defaults;
  const selected = [...new Set(visible.filter((id) => columns.some((column) => column.id === id)))];
  if (!selected.includes("name")) selected.unshift("name");
  const rawSort = raw?.sort && typeof raw.sort === "object" ? (raw.sort as Record<string, unknown>) : null;
  const sort: ModSort | null =
    rawSort &&
    typeof rawSort.column === "string" &&
    selected.includes(rawSort.column as ColumnId) &&
    (rawSort.direction === "asc" || rawSort.direction === "desc")
      ? { column: rawSort.column as ColumnId, direction: rawSort.direction }
      : null;
  const rawWidths = raw?.widths && typeof raw.widths === "object" ? (raw.widths as Record<string, number>) : null;
  return {
    sort,
    fixedName: raw?.fixedName === true,
    visible: selected,
    widths: Object.fromEntries(
      columns.map((column) => [column.id, columnWidth(column.id, rawWidths?.[column.id] as number, columns)]),
    ) as Record<ColumnId, number>,
  };
}

export function reorderModColumns(
  preferences: ColumnPreferences,
  from: ColumnId,
  target: ColumnId,
  after = false,
  columns: ModColumn[] = modColumns,
  defaults?: ColumnId[],
): ColumnPreferences {
  const current = normaliseModColumns(preferences, columns, defaults);
  if (from === target || !current.visible.includes(from) || !current.visible.includes(target)) return current;
  const visible = current.visible.filter((id) => id !== from);
  visible.splice(visible.indexOf(target) + (after ? 1 : 0), 0, from);
  return { ...current, visible };
}

export function nextModSort(current: ModSort | null, column: ColumnId): ModSort {
  return {
    column,
    direction:
      current?.column === column
        ? current.direction === "asc"
          ? "desc"
          : "asc"
        : ["installed", "files", "nexus", "state"].includes(column)
          ? "desc"
          : "asc",
  };
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

export function sortModRows<T>(items: T[], sort: ModSort | null, value: (item: T) => string | number | null): T[] {
  if (!sort) return items;
  return items
    .map((item, index) => ({ item, index }))
    .sort((left, right) => {
      const a = value(left.item);
      const b = value(right.item);
      // Unknown dates/versions/identities always remain at the bottom.
      if (a == null || b == null) return a == null && b == null ? left.index - right.index : a == null ? 1 : -1;
      const result = typeof a === "number" && typeof b === "number" ? a - b : collator.compare(String(a), String(b));
      return (sort.direction === "desc" ? -result : result) || left.index - right.index;
    })
    .map((entry) => entry.item);
}

const updateRank: Record<string, number> = { update_available: 0, needs_review: 1, current: 2 };

export function sortMods<
  T extends {
    id: string;
    name: string;
    installedAt: number;
    fileCount: number;
    sourceVersion: string;
    versionLabel?: string;
    enabled: boolean;
    nexusModId: number;
    nexusCategory?: string;
    nexusUpdate?: { state: string } | null;
    archiveFormat: string;
    archiveHash: string;
  },
>(items: T[], sort: ModSort | null): T[] {
  if (!sort) return items;
  const value = (item: T): string | number | null => {
    switch (sort.column) {
      case "name":
        return item.name;
      case "installed":
        return item.installedAt > 0 ? item.installedAt : null;
      case "files":
        return item.fileCount;
      case "version":
        return item.sourceVersion || item.versionLabel || null;
      case "updates":
        return item.nexusUpdate?.state ? (updateRank[item.nexusUpdate.state] ?? null) : null;
      case "category":
        return item.nexusCategory || null;
      case "state":
        return item.enabled ? 1 : 0;
      case "source":
        return item.nexusModId > 0 ? "Nexus Mods" : "Manual";
      case "format":
        return item.archiveFormat || null;
      case "archive":
        return item.archiveHash || null;
      case "nexus":
        return item.nexusModId > 0 ? item.nexusModId : null;
      default:
        return item.id;
    }
  };
  return sortModRows(items, sort, value);
}

// --- Mod versions & duplicate matching ---

const confidenceLabels: Record<string, string> = {
  certain: "Matches the found update",
  likely: "Likely update",
  possible: "Possible match",
};

export function confidenceLabel(confidence: string): string {
  return confidenceLabels[confidence] ?? "Possible match";
}

// Preselect "add as new version" only when one installed mod is clearly meant:
// a found update, or a single likely match. Anything else stays a separate mod.
export function defaultUpdateTarget(matches: ModMatch[] | null | undefined): string {
  const [top, next] = matches ?? [];
  if (!top) return "";
  if (top.confidence === "certain") return top.modId;
  if (top.confidence === "likely" && !["certain", "likely"].includes(next?.confidence ?? "")) return top.modId;
  return "";
}

export function fileChangeSummary(match: ModMatch): string {
  const parts = [`${match.sharedFiles} same ${match.sharedFiles === 1 ? "file" : "files"}`];
  if (match.addedFiles) parts.push(`${match.addedFiles} new`);
  if (match.removedFiles) parts.push(`${match.removedFiles} no longer included`);
  return parts.join(" · ");
}

export function versionLabel(mod: { sourceVersion: string; versionLabel?: string }): string {
  return mod.sourceVersion || mod.versionLabel || "";
}

// Labels read from a download name are hints until Nexus confirms the file.
export function versionTitle(version: ModVersion): string {
  return version.version || version.originalFilename || `Imported ${new Date(version.importedAt * 1000).toLocaleDateString()}`;
}

export const dismissedDuplicatesKey = "lgmod.dismissedDuplicates.v1";

export function duplicateKey(pair: DuplicateMod): string {
  return `${pair.sourceModId}:${pair.target.modId}`;
}

export function visibleDuplicates(pairs: DuplicateMod[], mods: { id: string }[], dismissed: string[]): DuplicateMod[] {
  const ids = new Set(mods.map((mod) => mod.id));
  const hidden = new Set(dismissed);
  return pairs.filter((pair) => ids.has(pair.sourceModId) && ids.has(pair.target.modId) && !hidden.has(duplicateKey(pair)));
}

export function readDismissed(storage: Pick<StoragePort, "getItem">): string[] {
  try {
    const value = JSON.parse(storage.getItem(dismissedDuplicatesKey) ?? "[]");
    return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string").slice(-500) : [];
  } catch {
    return [];
  }
}

export function dismissDuplicateInStorage(storage: Pick<StoragePort, "setItem">, current: string[], pair: DuplicateMod): string[] {
  const key = duplicateKey(pair);
  const next = [...current.filter((item) => item !== key), key].slice(-500);
  storage.setItem(dismissedDuplicatesKey, JSON.stringify(next));
  return next;
}

// Orders merge targets: daemon suggestions first, then every other mod by name.
export function mergeTargets(
  source: { id: string },
  mods: { id: string; name: string }[],
  suggestions: ModMatch[],
  query = "",
): { id: string; name: string; match: ModMatch | null }[] {
  const term = query.trim().toLowerCase();
  const suggested = new Map(suggestions.map((match) => [match.modId, match]));
  const others = mods
    .filter((mod) => mod.id !== source.id && !suggested.has(mod.id))
    .sort((left, right) => left.name.localeCompare(right.name, undefined, { sensitivity: "base", numeric: true }));
  return [
    ...suggestions
      .filter((match) => match.modId !== source.id)
      .map((match) => ({ id: match.modId, name: match.modName, match })),
    ...others.map((mod) => ({ id: mod.id, name: mod.name, match: null })),
  ].filter((item) => !term || item.name.toLowerCase().includes(term));
}

// --- Batch archive import ---

export const maxBatchArchives = 100;

export type BatchPreview = ArchivePreview;
export type BatchEntry = {
  path: string;
  preview?: BatchPreview;
  status: "ready" | "duplicate" | "error" | "importing" | "imported";
  selected: boolean;
  message: string;
  updateMatches?: ModMatch[];
  updateModId?: string;
};

// Archive hashes, never names, determine exact duplicates. A different version
// or repacked archive must remain a separate, explicitly reviewed candidate.
export async function previewBatch(
  paths: string[],
  installed: { archiveHash: string; name: string }[],
  inspect: (path: string) => Promise<BatchPreview>,
  onEntry: (entry: BatchEntry) => void,
  stopped: () => boolean = () => false,
): Promise<BatchEntry[]> {
  if (!paths.length || paths.length > maxBatchArchives) {
    throw new Error(`Choose between 1 and ${maxBatchArchives} archives.`);
  }
  const seen = new Map(installed.map((mod) => [mod.archiveHash, `Already installed: ${mod.name}`]));
  const entries: BatchEntry[] = [];
  for (const path of [...new Set(paths)]) {
    if (stopped()) break;
    let entry: BatchEntry;
    try {
      if (!/\.(zip|7z|rar)$/i.test(path)) throw new Error("Not a ZIP, 7z or RAR archive");
      const preview = await inspect(path);
      const duplicate = seen.get(preview.sha256);
      entry = {
        path,
        preview,
        status: duplicate ? "duplicate" : preview.canImport ? "ready" : "error",
        selected: !duplicate && preview.canImport,
        message:
          duplicate ||
          (preview.canImport
            ? "New archive — ready to import"
            : "No supported destinations; import individually to edit mappings"),
      };
      seen.set(preview.sha256, duplicate || `Repeated archive in this batch: ${path.split(/[\\/]/).pop()}`);
    } catch (error) {
      entry = { path, status: "error", selected: false, message: String(error) };
    }
    entries.push(entry);
    onEntry(entry);
  }
  return entries;
}

export async function importBatch(
  entries: BatchEntry[],
  importOne: (entry: BatchEntry) => Promise<string | void>,
  onEntry: (entry: BatchEntry) => void,
  stopped: () => boolean = () => false,
): Promise<void> {
  for (const entry of entries) {
    if (stopped()) break;
    if (entry.status !== "ready" || !entry.selected) continue;
    onEntry({ ...entry, status: "importing", message: "Importing…" });
    try {
      const message = await importOne(entry);
      onEntry({
        ...entry,
        status: "imported",
        selected: false,
        message: typeof message === "string" && message ? message : "Imported",
      });
    } catch (error) {
      onEntry({ ...entry, status: "error", selected: false, message: String(error) });
    }
  }
}

// --- Transport-backed Mod Library workflows ---

export async function findUpdateMatches(
  transport: DesktopTransport,
  gameId: GameId,
  archivePath: string,
  files: { destination: string; recognized: boolean }[],
): Promise<ModMatch[]> {
  try {
    return await transport.invoke("find_mod_matches", {
      gameId,
      archiveName: archivePath.split(/[\\/]/).pop() ?? archivePath,
      destinations: files.filter((file) => file.recognized && file.destination).map((file) => file.destination),
    });
  } catch {
    return [];
  }
}

// Inspect only cached provenance for unselected sources. This never hashes
// archives, contacts Nexus, or infers a source from a mod's display name.
export async function loadSourceReviews(
  transport: DesktopTransport,
  mods: ModSummary[],
): Promise<ModSummary[]> {
  const results = await Promise.all(
    mods
      .filter((item) => !item.nexusModId)
      .map(async (item) => {
        const details = await transport.invoke("get_mod", { modId: item.id });
        return sourceNeedsChoice(details.nexus) ? item : null;
      }),
  );
  return results.filter((item): item is ModSummary => item !== null);
}

export async function discoverInstalledGames(transport: DesktopTransport): Promise<GameSummary[]> {
  const detected = await transport.invoke("discover_games");
  if (detected.some((game) => !isGameId(game.gameId))) {
    throw new Error("The scan returned an invalid game identity.");
  }
  return detected;
}

export async function loadValidatedLibrarySnapshot(transport: DesktopTransport) {
  const snapshot = await transport.invoke("library_snapshot");
  if (!snapshot.daemon.connected || !snapshot.daemon.compatible) return snapshot;
  if (!isGameId(snapshot.integrationGameId) || snapshot.games.some((game) => !isGameId(game.gameId))) {
    throw new Error("The service returned an invalid game identity.");
  }
  const currentBuildId = snapshot.games.find((item) => item.gameId === snapshot.integrationGameId)?.buildId;
  return {
    ...snapshot,
    preparation: {
      ...snapshot.preparation,
      ...preparationValidity(snapshot.preparation, currentBuildId),
    },
  };
}
