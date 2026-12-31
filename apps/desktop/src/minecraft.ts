import { normaliseModColumns, sortModRows, type ColumnId, type ColumnPreferences, type ModColumn, type ModSort } from "./library.ts";
import type {
  DesktopTransport,
  GameId,
  MinecraftInstance,
  MinecraftMod,
  MinecraftOrigin,
  MinecraftSnapshot,
  MinecraftWorkspaceSnapshot,
  ModrinthSource,
  ModrinthVersion,
  StoragePort,
} from "./transport.ts";

export type {
  MinecraftInstance,
  MinecraftMod,
  MinecraftOrigin,
  MinecraftSnapshot,
  MinecraftWorkspaceSnapshot,
  ModrinthSource,
  ModrinthVersion,
};

// --- Minecraft instance library preferences & filtering ---

export const minecraftLibraryPreferenceKey = "lgmod.minecraftLibrary.v1";

export type InstanceColumnId = "minecraftVersion" | "loader" | "lastPlayed" | "state" | "instanceId" | "javaOverride" | "source";
export type InstanceResizableColumnId = "name" | InstanceColumnId;
export type InstanceColumn = { id: InstanceResizableColumnId; label: string; width: number; min: number; max: number };

export type InstancePreferences = {
  root: string | null;
  pinned: string[];
  archived: string[];
  columns: InstanceColumnId[];
  lastPlayedColumnKnown: boolean;
  widths: Record<InstanceResizableColumnId, number>;
  fixedName: boolean;
  sort: { column: "name" | InstanceColumnId; direction: "asc" | "desc" };
};

// View preferences only. No mod selection, game settings or session data belongs
// here; those need the server's per-instance storage and lifecycle guarantees.
export const instanceNameColumn: InstanceColumn & { id: "name" } = { id: "name", label: "Instance", width: 240, min: 140, max: 900 };

export const instanceColumns: (InstanceColumn & { id: InstanceColumnId })[] = [
  { id: "minecraftVersion", label: "Minecraft", width: 86, min: 70, max: 260 },
  { id: "loader", label: "Loader", width: 96, min: 75, max: 260 },
  { id: "lastPlayed", label: "Last played", width: 148, min: 100, max: 360 },
  { id: "state", label: "Status", width: 102, min: 80, max: 260 },
  { id: "source", label: "Origin", width: 94, min: 75, max: 260 },
  { id: "instanceId", label: "Instance ID", width: 140, min: 100, max: 600 },
  { id: "javaOverride", label: "Java", width: 160, min: 100, max: 900 },
];

export function instanceColumnWidth(id: InstanceResizableColumnId, value: number): number {
  const column = [instanceNameColumn, ...instanceColumns].find((item) => item.id === id);
  if (!column) return 0;
  return Number.isFinite(value) ? Math.max(column.min, Math.min(column.max, Math.round(value))) : column.width;
}

const originLabels: Record<MinecraftOrigin, string> = { native: "LGMod", prism: "Prism", curseforge: "CurseForge" };

/** The application that owns the instance's own files and metadata. */
export function instanceOwner(instance: Pick<MinecraftInstance, "origin">): string {
  return originLabels[instance.origin];
}

/** Null only while the instance is being read. */
export const launcherLabel = (launcher: MinecraftWorkspaceSnapshot["launcher"]): string =>
  launcher === "prism" ? "Prism" : launcher === "direct" ? "LGMod" : "Unavailable";

/** Who will start the game and why, to read before pressing Play. */
export function launcherSummary(
  snapshot: Pick<MinecraftWorkspaceSnapshot, "canLaunch" | "launcher" | "launcherReason"> | null | undefined,
): string {
  if (!snapshot?.canLaunch || !snapshot.launcher) return "";
  const starts = `Starts with ${launcherLabel(snapshot.launcher)}`;
  return snapshot.launcherReason ? `${starts}: ${snapshot.launcherReason}` : starts;
}

export function instanceKey(instance: MinecraftInstance): string {
  // Names may repeat; different native data roots may also reuse folder IDs.
  // Discovery resolves the root before preferences are associated with it.
  // CurseForge keys predate CurseForge identities; saved pins depend on them.
  return JSON.stringify([instance.origin === "curseforge" ? "CurseForge" : instance.gameId, instance.instanceDirectory]);
}

export function instanceState(instance: MinecraftInstance): "Native" | "External" | "Needs review" {
  if (instance.warnings.length || !instance.gameDirectory) return "Needs review";
  return instance.origin === "native" ? "Native" : "External";
}

export function normaliseInstancePreferences(raw?: unknown): InstancePreferences {
  const value = raw && typeof raw === "object" ? (raw as Record<string, unknown>) : null;
  const keys = (input: unknown) =>
    Array.isArray(input)
      ? [...new Set(input.filter((key): key is string => typeof key === "string" && key.length < 8192))].slice(0, 4096)
      : [];
  const known = instanceColumns.map((column) => column.id);
  const columns: InstanceColumnId[] = Array.isArray(value?.columns)
    ? [...new Set((value.columns as InstanceColumnId[]).filter((column) => known.includes(column)))]
    : ["minecraftVersion", "loader", "lastPlayed", "state"];
  // Add the new column once for existing libraries; preserve later choices to hide it.
  if (!value?.lastPlayedColumnKnown && !columns.includes("lastPlayed")) columns.push("lastPlayed");
  const rawWidths = value?.widths && typeof value.widths === "object" ? (value.widths as Record<string, number>) : null;
  const rawSort = value?.sort && typeof value.sort === "object" ? (value.sort as Record<string, unknown>) : null;
  const sortColumn =
    typeof rawSort?.column === "string" && ["name", ...known].includes(rawSort.column)
      ? (rawSort.column as "name" | InstanceColumnId)
      : "name";
  return {
    root: typeof value?.root === "string" && value.root.startsWith("/") && value.root.length < 4096 ? value.root : null,
    pinned: keys(value?.pinned),
    archived: keys(value?.archived),
    columns,
    widths: Object.fromEntries(
      [instanceNameColumn, ...instanceColumns].map((column) => [
        column.id,
        instanceColumnWidth(column.id, rawWidths?.[column.id] as number),
      ]),
    ) as Record<InstanceResizableColumnId, number>,
    fixedName: value?.fixedName === true,
    lastPlayedColumnKnown: true,
    sort: { column: sortColumn, direction: rawSort?.direction === "desc" ? "desc" : "asc" },
  };
}

function playedTimestamp(value?: number): number {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 && value <= 253402300799 ? value : 0;
}

export function lastPlayedLabel(value?: number, precise = false): string {
  const timestamp = playedTimestamp(value);
  if (!timestamp) return precise ? "No play history recorded" : "—";
  return new Date(timestamp * 1000).toLocaleString(
    undefined,
    precise
      ? { dateStyle: "full", timeStyle: "short" }
      : { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" },
  );
}

export function selectInstances(
  instances: MinecraftInstance[],
  preferences: InstancePreferences,
  { query = "", filter = "all", loader = "all", group = "none" }: { query?: string; filter?: string; loader?: string; group?: string } = {},
): MinecraftInstance[] {
  const text = query.trim().toLocaleLowerCase();
  const pinned = new Set(preferences.pinned);
  const archived = new Set(preferences.archived);
  const value = (instance: MinecraftInstance) => {
    if (preferences.sort.column === "state") return instanceState(instance);
    if (preferences.sort.column === "source") return instanceOwner(instance);
    return instance[preferences.sort.column];
  };
  const compare = (a: MinecraftInstance, b: MinecraftInstance) => {
    if (preferences.sort.column === "lastPlayed") {
      const left = playedTimestamp(a.lastPlayed);
      const right = playedTimestamp(b.lastPlayed);
      // Unknown history stays at the bottom in either direction.
      return Number(!left) - Number(!right) || (left - right) * (preferences.sort.direction === "desc" ? -1 : 1);
    }
    return (
      String(value(a) || "").localeCompare(String(value(b) || ""), undefined, { numeric: true, sensitivity: "base" }) *
      (preferences.sort.direction === "desc" ? -1 : 1)
    );
  };
  return instances
    .filter((instance) => (filter === "archived" ? archived.has(instanceKey(instance)) : !archived.has(instanceKey(instance))))
    .filter((instance) => filter !== "pinned" || pinned.has(instanceKey(instance)))
    .filter((instance) => filter !== "review" || instanceState(instance) === "Needs review")
    .filter((instance) => loader === "all" || instance.loader === loader)
    .filter((instance) =>
      [instance.name, instance.instanceId, instance.minecraftVersion, instance.loader, instanceOwner(instance)]
        .join(" ")
        .toLocaleLowerCase()
        .includes(text),
    )
    .sort(
      (a, b) =>
        (group === "loader" ? a.loader.localeCompare(b.loader) : 0) ||
        Number(pinned.has(instanceKey(b))) - Number(pinned.has(instanceKey(a))) ||
        compare(a, b) ||
        instanceKey(a).localeCompare(instanceKey(b)),
    );
}

// --- Minecraft workspace mod rows & sorting ---

export type MinecraftModRow = {
  id: string;
  name: string;
  filename: string;
  version: string;
  type: string;
  source: string;
  owner: string;
  sourceStatus: string;
  modrinth: ModrinthSource | null;
  /** The user picked this file for a modpack that does not say what it contains. */
  unverified: boolean;
  modId: string;
  enabled: boolean;
  kind: string;
  managed: boolean;
  mods: MinecraftMod[];
  issues: string[];
};

export const minecraftModColumns: ModColumn[] = [
  { id: "name", label: "Name", width: 240, min: 140, max: 900 },
  { id: "version", label: "Version", width: 140, min: 70, max: 360 },
  { id: "type", label: "Type", width: 110, min: 80, max: 260 },
  { id: "source", label: "Source", width: 110, min: 80, max: 260 },
  { id: "state", label: "State", width: 110, min: 80, max: 260 },
  { id: "filename", label: "Filename", width: 220, min: 100, max: 600 },
  { id: "modId", label: "Mod ID", width: 180, min: 100, max: 600 },
];

export const defaultMinecraftModColumns: ColumnId[] = ["name", "version", "type", "source"];

export const normaliseMinecraftModColumns = (value?: unknown): ColumnPreferences =>
  normaliseModColumns(value, minecraftModColumns, defaultMinecraftModColumns);

const loaders: Record<string, string> = { neo_forge: "NeoForge", forge: "Forge", fabric: "Fabric", quilt: "Quilt" };
const sourceLabels: Record<string, string> = {
  identified: "Modrinth",
  unavailable: "Unavailable",
  unmatched: "Unidentified",
  unchecked: "Not checked",
};

export function minecraftModRows(
  snapshot: MinecraftWorkspaceSnapshot | null | undefined,
  instanceOwnerLabel = "",
): MinecraftModRow[] {
  const imports = new Map((snapshot?.managedMods || []).map((mod) => [mod.source, mod]));
  const rows = [
    ...(snapshot?.inventory.jars || []).map((jar) => ({
      ...jar,
      id: imports.get(jar.path)?.id || `external:${jar.filename}`,
      kind: "mods",
      managed: imports.has(jar.path),
    })),
    ...(snapshot?.managedMods || [])
      .filter((mod) => mod.kind !== "mods")
      .map((mod) => ({ ...mod, managed: true, issues: [] as string[] })),
  ];
  return rows.map((row) => {
    const primary = row.mods.find((mod) => !mod.bundled) || row.mods[0];
    const legacy = primary?.legacyForge;
    const hook = legacy?.kind === "coremod" || legacy?.kind === "tweaker";
    const issues = [...new Set([...(row.issues || []), ...row.mods.flatMap((mod) => mod.legacyForge?.warnings || [])])];
    const modrinth = snapshot?.modrinthSources?.[row.id] || null;
    const sourceStatus = modrinth?.version
      ? "identified"
      : modrinth?.error
        ? "unavailable"
        : modrinth?.checkedAt
          ? "unmatched"
          : "unchecked";
    const source = row.kind !== "mods" ? "Local file" : sourceLabels[sourceStatus];
    return {
      ...row,
      issues,
      name: primary?.name || row.filename,
      version: primary?.version === "unresolved" ? "" : primary?.version || "",
      type:
        row.kind === "mods"
          ? hook
            ? legacy.kind === "tweaker"
              ? "Forge tweaker"
              : "Forge core plugin"
            : (primary?.loader ? loaders[primary.loader] : undefined) || "Unclassified"
          : row.kind === "resourcepacks"
            ? "Resource pack"
            : "Shader pack",
      source,
      owner: row.managed ? "LGMod" : instanceOwnerLabel,
      sourceStatus,
      modrinth,
      unverified: imports.get("path" in row ? row.path : row.source)?.unverified === true,
      modId: row.mods
        .filter((mod) => (!mod.bundled || mod === primary) && !["coremod", "tweaker"].includes(mod.legacyForge?.kind ?? ""))
        .map((mod) => mod.id)
        .join(", "),
    };
  });
}

export function selectMinecraftMods(
  rows: MinecraftModRow[],
  sort: ModSort | null,
  { query = "", filter = "all" }: { query?: string; filter?: string } = {},
): MinecraftModRow[] {
  const search = query.trim().toLocaleLowerCase();
  const selected = rows.filter(
    (row) =>
      (filter === "enabled"
        ? row.enabled
        : filter === "disabled"
          ? !row.enabled
          : filter === "unidentified"
            ? row.kind === "mods" && row.sourceStatus !== "identified"
            : true) &&
      [
        row.name,
        row.filename,
        row.modrinth?.version?.projectTitle,
        row.modrinth?.version?.versionNumber,
        ...row.mods.flatMap((mod) => [mod.name, mod.id]),
      ]
        .join(" ")
        .toLocaleLowerCase()
        .includes(search),
  );
  return sortModRows(selected, sort, (row) => {
    if (!sort) return null;
    if (sort.column === "state") return Number(row.enabled);
    const val = (row as Record<string, unknown>)[sort.column];
    return typeof val === "number" ? val : typeof val === "string" && val ? val : null;
  });
}

// --- Storage & transport-backed Minecraft workflows ---

export function readInstancePreferences(storage: Pick<StoragePort, "getItem">): InstancePreferences {
  try {
    return normaliseInstancePreferences(JSON.parse(storage.getItem(minecraftLibraryPreferenceKey) || "null"));
  } catch {
    return normaliseInstancePreferences();
  }
}

export function saveInstancePreferences(storage: Pick<StoragePort, "setItem">, preferences: InstancePreferences): void {
  try {
    storage.setItem(minecraftLibraryPreferenceKey, JSON.stringify(preferences));
  } catch {
    /* Storage failure must not prevent read-only browsing. */
  }
}

export function loadMinecraftLibrary(transport: DesktopTransport, root?: string | null): Promise<MinecraftSnapshot> {
  const instancesDirectory = root === undefined ? readInstancePreferences(transport.storage).root : root;
  return transport.invoke("minecraft_library", { instancesDirectory });
}

export async function deleteMinecraftInstance(
  transport: DesktopTransport,
  instancesDirectory: string,
  instance: MinecraftInstance,
  onConfirmed?: () => void,
): Promise<boolean> {
  const elsewhere = instance.origin === "native" ? "" : ` It will also disappear from ${instanceOwner(instance)}.`;
  const confirmed = await transport.dialogs.confirm(
    `Move “${instance.name}” to Trash?\n\nIts entire folder, including worlds, mods and settings, will be moved to the system Trash.${elsewhere} You can restore the folder from Trash.\n\n${instance.instanceDirectory}`,
    { title: "Delete Minecraft instance", kind: "warning", okLabel: "Move to Trash", cancelLabel: "Cancel" },
  );
  if (!confirmed) return false;
  onConfirmed?.();
  await transport.invoke("delete_minecraft_instance", {
    instancesDirectory,
    instanceId: instance.instanceId,
    instanceDirectory: instance.instanceDirectory,
    gameId: instance.gameId,
  });
  return true;
}

/** An instance's workspace: its identity and the folder of external instances. */
export type Workspace = { gameId: GameId; instancesDirectory: string };

export function runMinecraftWorkspaceAction(
  transport: DesktopTransport,
  workspace: Workspace,
  action: string,
  extra: Record<string, unknown> = {},
): Promise<MinecraftWorkspaceSnapshot> {
  return transport.invoke("minecraft_workspace", { ...workspace, action, ...extra });
}

export function summariseSourceIdentification(result: MinecraftWorkspaceSnapshot, modId = ""): string {
  const identified = minecraftModRows(result).filter((row) => row.kind === "mods" && (!modId || row.id === modId));
  const matched = identified.filter((row) => row.sourceStatus === "identified" && !row.modrinth?.error).length;
  const unavailable = identified.filter((row) => row.sourceStatus === "unavailable" || row.modrinth?.error).length;
  const unmatched = identified.filter((row) => row.sourceStatus === "unmatched").length;
  const uncheckedNote = identified.some((row) => row.sourceStatus === "unchecked")
    ? ", some files changed or have not been checked"
    : "";
  return `${matched} identified, ${unmatched} unidentified, ${unavailable} unavailable${uncheckedNote}.`;
}

export function openMinecraftModrinthPage(
  transport: DesktopTransport,
  workspace: Workspace,
  modId: string,
  version: boolean,
): Promise<void> {
  return transport.invoke("open_minecraft_modrinth_page", { ...workspace, modId, version });
}
