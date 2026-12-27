import { instanceOwner, runMinecraftWorkspaceAction } from "./minecraft.ts";
import { assertOperationNotFailed, watchOperation, type OperationCallbacks } from "./operations.ts";
import type {
  CurseForgeKeyStatus,
  DesktopTransport,
  GameId,
  ManualDownload,
  MinecraftInstance,
  MinecraftWorkspaceSnapshot,
  OperationSummary,
} from "./transport.ts";

type Workspace = { gameId: GameId; instancesDirectory: string };

/** The new instance, or null when the work was cancelled. */
async function newInstance(
  transport: DesktopTransport,
  started: OperationSummary,
  callbacks: OperationCallbacks,
): Promise<{ gameId: GameId; message: string } | null> {
  const final = await watchOperation(transport, started, callbacks);
  if (!final || final.state !== "succeeded") {
    if (final) assertOperationNotFailed(final);
    return null;
  }
  return { gameId: final.resultId as GameId, message: final.message };
}

// --- Adopting instances of other launchers ---

export async function adoptMinecraftInstance(
  transport: DesktopTransport,
  instance: MinecraftInstance,
  instancesDirectory: string,
  moveFiles: boolean,
  callbacks: OperationCallbacks = {},
): Promise<{ gameId: GameId; message: string } | null> {
  const started = await transport.invoke("start_minecraft_adoption", {
    gameId: instance.gameId,
    instancesDirectory,
    // What the user saw; the daemon refuses a stale choice.
    instanceDirectory: instance.instanceDirectory,
    moveFiles,
  });
  return newInstance(transport, started, callbacks);
}

export function adoptionChoices(instance: Pick<MinecraftInstance, "origin">): { move: boolean; label: string; detail: string }[] {
  const owner = instanceOwner(instance);
  return [
    { move: false, label: "Copy", detail: `${owner} keeps its instance. Both have their own worlds and settings from then on.` },
    { move: true, label: "Move", detail: `The instance disappears from ${owner}. Its worlds, settings and mods are kept.` },
  ];
}

// --- Importing modpacks ---

export const modpackFilter = { name: "Modpack", extensions: ["mrpack", "zip"] };
export const isModpack = (path: string): boolean => /\.(mrpack|zip)$/i.test(path);

export async function importMinecraftModpack(
  transport: DesktopTransport,
  request: { path: string; name: string; skipFiles: string[] },
  callbacks: OperationCallbacks = {},
): Promise<{ gameId: GameId; message: string } | null> {
  const started = await transport.invoke("start_minecraft_modpack_import", { ...request, name: request.name.trim() });
  return newInstance(transport, started, callbacks);
}

// --- Files the user has to download ---

export function manualDownloadLabel(download: ManualDownload): string {
  const file = download.filename ?? `File ${download.fileId}`;
  return download.name ? `${download.name} · ${file}` : download.filename ?? `Project ${download.projectId} · file ${download.fileId}`;
}

/** Adds each file on its own, so that one wrong file does not stop the others. */
export async function addManualDownloads(
  transport: DesktopTransport,
  { gameId, instancesDirectory }: Workspace,
  paths: string[],
  downloadId = "",
): Promise<{ snapshot: MinecraftWorkspaceSnapshot | null; added: number; problems: string[] }> {
  let snapshot: MinecraftWorkspaceSnapshot | null = null;
  let added = 0;
  const problems: string[] = [];
  for (const path of paths) {
    try {
      snapshot = await runMinecraftWorkspaceAction(transport, gameId, instancesDirectory, "add_download", { path, modId: downloadId });
      added++;
    } catch (failure) {
      problems.push(String(failure));
    }
  }
  return { snapshot, added, problems };
}

export function openManualDownload(
  transport: DesktopTransport,
  workspace: Workspace,
  target: { downloadId: string } | { link: number },
): Promise<void> {
  return transport.invoke("open_minecraft_download_page", {
    ...workspace,
    downloadId: "downloadId" in target ? target.downloadId : null,
    link: "link" in target ? target.link : null,
  });
}

// --- CurseForge API key ---

export function curseForgeKeyLabel(status: CurseForgeKeyStatus): string {
  if (status.storage === "keyring") return "A key is saved in your desktop keyring.";
  if (status.storage === "file") return "A key is saved in an unencrypted file that only your user can read.";
  if (status.storage === "environment") return "The key is set by LGMOD_CURSEFORGE_API_KEY.";
  return "No key is saved.";
}

/** Null when the user does not want the key in a file. An empty key removes it. */
export async function saveCurseForgeKey(transport: DesktopTransport, key: string): Promise<CurseForgeKeyStatus | null> {
  const saved = await transport.invoke("set_curse_forge_key", { key: key.trim(), allowFileStorage: false });
  if (!saved.storageConfirmationRequired) return saved;
  const agreed = await transport.dialogs.confirm(
    `${saved.detail}\n\nLGMod can keep the key in a file instead. The file is not encrypted: any program running as your user could read it.`,
    { title: "Store the key without a keyring?", kind: "warning", okLabel: "Store in an unencrypted file", cancelLabel: "Cancel" },
  );
  if (!agreed) return null;
  return transport.invoke("set_curse_forge_key", { key: key.trim(), allowFileStorage: true });
}
