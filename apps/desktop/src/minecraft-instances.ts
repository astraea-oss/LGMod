import type {
  DesktopTransport,
  GameId,
  LoaderId,
  MinecraftInstance,
  MinecraftLoaderVersion,
  MinecraftRuntimeSettings,
  MinecraftVersion,
  MinecraftWorkspaceSnapshot,
} from "./transport.ts";
import type { Workspace } from "./minecraft.ts";

// --- Creating and editing native instances ---

/** An empty loader still has to be chosen. */
export type InstanceDraft = { name: string; minecraftVersion: string; loader: LoaderId | ""; loaderVersion: string };

export const loaderChoices: { id: LoaderId; label: string }[] = [
  { id: "vanilla", label: "Vanilla" },
  { id: "fabric", label: "Fabric" },
  { id: "quilt", label: "Quilt" },
  { id: "neoforge", label: "NeoForge" },
  { id: "forge", label: "Forge" },
];
export const loaderName = (id: LoaderId): string => loaderChoices.find((choice) => choice.id === id)!.label;

export const emptyInstanceDraft: InstanceDraft = { name: "", minecraftVersion: "", loader: "vanilla", loaderVersion: "" };

export function instanceDraft(instance: MinecraftInstance): InstanceDraft {
  return {
    name: instance.name,
    minecraftVersion: instance.minecraftVersion,
    loader: instance.loaderId,
    loaderVersion: instance.loaderVersion,
  };
}

/** Why the draft cannot be saved yet, or null. The daemon validates it again. */
export function instanceDraftProblem(draft: InstanceDraft): string | null {
  if (!draft.name.trim()) return "Enter a name.";
  if (!draft.minecraftVersion.trim()) return "Choose a Minecraft version.";
  if (!draft.loader) return "Choose a mod loader.";
  if (draft.loader !== "vanilla" && !draft.loaderVersion.trim()) return `Choose a ${loaderName(draft.loader)} version.`;
  return null;
}

function instanceMetadata(draft: InstanceDraft) {
  const problem = instanceDraftProblem(draft);
  if (problem) throw new Error(problem);
  return {
    name: draft.name.trim(),
    minecraftVersion: draft.minecraftVersion.trim(),
    loader: draft.loader,
    loaderVersion: draft.loader === "vanilla" ? "" : draft.loaderVersion.trim(),
  };
}

export async function createMinecraftInstance(transport: DesktopTransport, draft: InstanceDraft): Promise<MinecraftInstance> {
  return transport.invoke("create_minecraft_instance", instanceMetadata(draft));
}

export async function updateMinecraftInstance(
  transport: DesktopTransport,
  gameId: GameId,
  draft: InstanceDraft,
): Promise<MinecraftInstance> {
  return transport.invoke("update_minecraft_instance", { gameId, ...instanceMetadata(draft) });
}

export function loadMinecraftVersions(
  transport: DesktopTransport,
  refresh = false,
): Promise<{ versions: MinecraftVersion[]; refreshError: string }> {
  return transport.invoke("minecraft_versions", { refresh });
}

/** Version ids for the picker. The current one stays selectable even when it is filtered out. */
export function selectableVersions(versions: MinecraftVersion[], includeAll: boolean, current = ""): string[] {
  const ids = versions.filter((version) => includeAll || version.kind === "release").map((version) => version.id);
  return current && !ids.includes(current) ? [current, ...ids] : ids;
}

/** Null when there is no live list for this loader and the version is typed by hand. */
export async function loadLoaderVersions(
  transport: DesktopTransport,
  loader: LoaderId | "",
  minecraftVersion: string,
): Promise<MinecraftLoaderVersion[] | null> {
  if (!loader || loader === "vanilla" || !minecraftVersion) return null;
  const list = await transport.invoke("minecraft_loader_versions", { loader, minecraftVersion });
  return list.available ? list.versions : null;
}

/** Forge asks launchers that download it automatically to show this. */
export const forgeSupportPage = "https://www.patreon.com/LexManos/";
export function openForgeSupportPage(transport: DesktopTransport): Promise<void> {
  return transport.invoke("open_forge_support_page");
}

// --- Runtime settings for instances of every origin ---

/** One argument per word; quotes keep spaces together. Backslashes are literal. */
export function parseJvmArguments(text: string): string[] {
  const result: string[] = [];
  let current: string | null = null;
  let quote = "";
  for (const character of text) {
    if (quote) {
      if (character === quote) quote = "";
      else current += character;
    } else if (character === '"' || character === "'") {
      quote = character;
      current ??= "";
    } else if (/\s/.test(character)) {
      if (current !== null) result.push(current);
      current = null;
    } else {
      current = (current ?? "") + character;
    }
  }
  if (quote) throw new Error("A quote in the JVM arguments is not closed.");
  if (current !== null) result.push(current);
  return result;
}

export function formatJvmArguments(values: string[]): string {
  return values
    .map((value) => {
      if (value && !/[\s"']/.test(value)) return value;
      if (!value.includes('"')) return `"${value}"`;
      return `'${value.replaceAll("'", `'"'"'`)}'`;
    })
    .join("\n");
}

export type RuntimeDraft = {
  javaPath: string;
  minMemoryMb: number | null;
  maxMemoryMb: number | null;
  jvmArguments: string;
  width: string;
  height: string;
};

export function runtimeDraft(settings: MinecraftRuntimeSettings): RuntimeDraft {
  return {
    javaPath: settings.javaPath ?? "",
    minMemoryMb: settings.minMemoryMb,
    maxMemoryMb: settings.maxMemoryMb,
    jvmArguments: formatJvmArguments(settings.jvmArguments),
    width: settings.window ? String(settings.window.width) : "",
    height: settings.window ? String(settings.window.height) : "",
  };
}

/** Throws a message for the user when the form cannot be saved. */
export function runtimeSettingsFrom(draft: RuntimeDraft): MinecraftRuntimeSettings {
  const javaPath = draft.javaPath.trim();
  if (javaPath && !javaPath.startsWith("/")) throw new Error("Java must be an absolute path.");
  if (draft.minMemoryMb && draft.maxMemoryMb && draft.minMemoryMb > draft.maxMemoryMb) {
    throw new Error("Minimum memory is larger than the maximum.");
  }
  const [width, height] = [draft.width.trim(), draft.height.trim()];
  if ((width || height) && ![width, height].every((value) => /^[1-9][0-9]*$/.test(value))) {
    throw new Error("Enter the window width and height in whole pixels, or leave both empty.");
  }
  return {
    javaPath: javaPath || null,
    minMemoryMb: draft.minMemoryMb,
    maxMemoryMb: draft.maxMemoryMb,
    jvmArguments: parseJvmArguments(draft.jvmArguments),
    window: width ? { width: Number(width), height: Number(height) } : null,
  };
}

/** What another launcher sets, for display. Empty when it leaves everything open. */
export function runtimeSettingsSummary(settings: MinecraftRuntimeSettings): string {
  return [
    settings.javaPath,
    settings.minMemoryMb && `at least ${settings.minMemoryMb} MB of memory`,
    settings.maxMemoryMb && `at most ${settings.maxMemoryMb} MB of memory`,
    settings.jvmArguments.length && `${settings.jvmArguments.length} JVM arguments`,
    settings.window && `a ${settings.window.width}×${settings.window.height} window`,
  ].filter(Boolean).join(", ");
}

/** Slider bounds in megabytes. A saved value outside the usual range stays reachable. */
export function memoryRange(systemMemoryMb: number | null, saved: number | null): { min: number; max: number; step: number } {
  const step = 256;
  const installed = Math.max(1024, Math.floor((systemMemoryMb ?? 16384) / step) * step);
  return {
    min: saved !== null && saved < 512 ? step : 512,
    max: Math.max(installed, Math.ceil((saved ?? 0) / step) * step),
    step,
  };
}

export async function saveRuntimeSettings(
  transport: DesktopTransport,
  workspace: Workspace,
  settings: MinecraftRuntimeSettings,
): Promise<void> {
  await transport.invoke("set_minecraft_runtime_settings", { ...workspace, settings });
}

/** LGMod picks the Java of every instance that it starts itself. */
export function javaLabel(instance: Pick<MinecraftInstance, "javaOverride">, launcher?: MinecraftWorkspaceSnapshot["launcher"]): string {
  return instance.javaOverride || (launcher === "prism" ? "Managed by Prism" : "Automatic");
}
