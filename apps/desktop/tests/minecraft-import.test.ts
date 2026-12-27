import test from "node:test";
import assert from "node:assert/strict";
import {
  addManualDownloads,
  adoptMinecraftInstance,
  adoptionChoices,
  curseForgeKeyLabel,
  importMinecraftModpack,
  isModpack,
  manualDownloadLabel,
  openManualDownload,
  saveCurseForgeKey,
} from "../src/minecraft-import.ts";
import { runtimeSettingsSummary } from "../src/minecraft-instances.ts";
import type { ManualDownload, MinecraftInstance, MinecraftWorkspaceSnapshot, OperationSummary } from "../src/transport.ts";
import { createFakeTransport } from "./fake-transport.ts";

const operation = (state: string, overrides: Partial<OperationSummary> = {}): OperationSummary => ({
  id: "op", kind: "minecraft_modpack", state, completedUnits: 0, totalUnits: 0,
  message: "", error: "", resultId: "", cancelRequested: false, ...overrides,
});
const instance: MinecraftInstance = {
  gameId: "prism:pack", origin: "prism", name: "Pack", instanceId: "pack",
  instanceDirectory: "/prism/instances/pack", gameDirectory: "/prism/instances/pack/minecraft",
  capabilities: { canEditMetadata: false, canLaunchDirect: true, canLaunchPrism: true, canAdopt: true },
  minecraftVersion: "1.21.1", loader: "Fabric", loaderId: "fabric", loaderVersion: "0.16.0", javaOverride: "", warnings: [],
  canImport: true, canLaunch: true,
};
const workspace = { gameId: "minecraft:abc", instancesDirectory: "" } as const;

test("an adoption names the folder the user saw and returns the new instance", async () => {
  const states = [operation("running"), operation("succeeded", { resultId: "minecraft:pack-1", message: "Moved Pack into LGMod" })];
  const { transport, calls } = createFakeTransport({
    handlers: { start_minecraft_adoption: () => operation("queued"), operation_status: () => states.shift()! },
  });
  const seen: string[] = [];
  const created = await adoptMinecraftInstance(transport, instance, "/prism/instances", true, { onUpdate: (current) => seen.push(current.state) });
  assert.deepEqual(created, { gameId: "minecraft:pack-1", message: "Moved Pack into LGMod" });
  assert.deepEqual(seen, ["queued", "running", "succeeded"]);
  assert.deepEqual(calls[0].args, {
    gameId: "prism:pack", instancesDirectory: "/prism/instances", instanceDirectory: "/prism/instances/pack", moveFiles: true,
  });
  // The harmless choice comes first.
  assert.deepEqual(adoptionChoices(instance).map((choice) => choice.move), [false, true]);
});

test("a cancelled import creates nothing and a failed one says why", async () => {
  const run = (state: OperationSummary) => {
    const { transport, calls } = createFakeTransport({ handlers: { start_minecraft_modpack_import: () => state } });
    return { result: importMinecraftModpack(transport, { path: "/pack.mrpack", name: "  Mine ", skipFiles: ["mods/a.jar"] }), calls };
  };
  const cancelled = run(operation("cancelled", { error: "Cancelled" }));
  assert.equal(await cancelled.result, null);
  assert.deepEqual(cancelled.calls[0].args, { path: "/pack.mrpack", name: "Mine", skipFiles: ["mods/a.jar"] });
  await assert.rejects(run(operation("failed", { error: "Cannot download mods/a.jar" })).result, /mods\/a\.jar/);
  assert.deepEqual(["/a.MRPACK", "/b.zip", "/c.jar"].map(isModpack), [true, true, false]);
});

test("one wrong download does not stop the others", async () => {
  const { transport, calls } = createFakeTransport({
    handlers: {
      minecraft_workspace: ({ path }) => {
        if (path === "/wrong.jar") throw new Error("It is none of the files this modpack still needs");
        return { prepared: false } as MinecraftWorkspaceSnapshot;
      },
      open_minecraft_download_page: () => undefined,
    },
  });
  const result = await addManualDownloads(transport, workspace, ["/a.jar", "/wrong.jar", "/b.zip"], "1-10");
  assert.equal(result.added, 2);
  assert.match(result.problems[0], /none of the files/);
  assert.deepEqual(calls[0].args, { ...workspace, action: "add_download", path: "/a.jar", modId: "1-10" });
  await openManualDownload(transport, workspace, { link: 0 });
  assert.deepEqual(calls.at(-1)!.args, { ...workspace, downloadId: null, link: 0 });
});

test("a missing file is named as well as the modpack allows", () => {
  const download: ManualDownload = {
    id: "1-10", projectId: 1, fileId: 10, name: null, filename: null, sha1: null, url: "", required: true, reason: "",
  };
  assert.equal(manualDownloadLabel(download), "Project 1 · file 10");
  assert.equal(manualDownloadLabel({ ...download, filename: "a.jar" }), "a.jar");
  assert.equal(manualDownloadLabel({ ...download, name: "Mod A", filename: "a.jar" }), "Mod A · a.jar");
});

test("the CurseForge key only goes into a file with the user's agreement", async () => {
  const save = async (agree: boolean) => {
    const { transport, calls } = createFakeTransport({
      dialogs: { confirm: async () => agree },
      handlers: {
        set_curse_forge_key: ({ allowFileStorage }) =>
          allowFileStorage
            ? { storage: "file", storageConfirmationRequired: false, detail: "" }
            : { storage: "", storageConfirmationRequired: true, detail: "No desktop keyring is running." },
      },
    });
    const status = await saveCurseForgeKey(transport, " key ");
    return { status, calls: calls.map((call) => call.args) };
  };
  const agreed = await save(true);
  assert.equal(agreed.status?.storage, "file");
  assert.deepEqual(agreed.calls, [{ key: "key", allowFileStorage: false }, { key: "key", allowFileStorage: true }]);
  assert.match(curseForgeKeyLabel(agreed.status!), /unencrypted/);
  const declined = await save(false);
  assert.equal(declined.status, null);
  assert.equal(declined.calls.length, 1);
});

test("another launcher's settings are summed up only where it sets something", () => {
  const open = { javaPath: null, minMemoryMb: null, maxMemoryMb: null, jvmArguments: [], window: null };
  assert.equal(runtimeSettingsSummary(open), "");
  assert.equal(
    runtimeSettingsSummary({ ...open, maxMemoryMb: 4096, window: { width: 1280, height: 720 } }),
    "at most 4096 MB of memory, a 1280×720 window",
  );
});
