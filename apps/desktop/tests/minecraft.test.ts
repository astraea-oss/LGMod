import test from "node:test";
import assert from "node:assert/strict";
import { nextModSort, reorderModColumns } from "../src/library.ts";
import {
  defaultMinecraftModColumns,
  deleteMinecraftInstance,
  instanceColumns,
  instanceColumnWidth,
  instanceKey,
  instanceNameColumn,
  instanceOwner,
  instanceState,
  lastPlayedLabel,
  launcherLabel,
  launcherSummary,
  loadMinecraftLibrary,
  minecraftLibraryPreferenceKey,
  minecraftModColumns,
  minecraftModRows,
  normaliseInstancePreferences,
  normaliseMinecraftModColumns,
  openMinecraftModrinthPage,
  readInstancePreferences,
  runMinecraftWorkspaceAction,
  saveInstancePreferences,
  selectInstances,
  selectMinecraftMods,
  summariseSourceIdentification,
  type MinecraftInstance,
  type MinecraftMod,
  type MinecraftWorkspaceSnapshot,
  type Workspace,
} from "../src/minecraft.ts";
import type { GameId } from "../src/transport.ts";
import { createFakeTransport } from "./fake-transport.ts";

const pack = (id: string, name: string, extra: Partial<MinecraftInstance> = {}): MinecraftInstance => ({
  gameId: `prism:${id}` as GameId,
  origin: "prism",
  capabilities: { canEditMetadata: false, canLaunchDirect: false, canLaunchPrism: true, canAdopt: true },
  instanceId: id,
  name,
  instanceDirectory: `/prism/instances/${id}`,
  gameDirectory: `/prism/instances/${id}/minecraft`,
  minecraftVersion: "26.3",
  loader: "Fabric",
  loaderId: "fabric",
  loaderVersion: "0.19.5",
  javaOverride: "",
  warnings: [],
  canImport: false,
  canLaunch: false,
  ...extra,
});

const curseforge = (id: string, name: string): MinecraftInstance =>
  pack(id, name, {
    gameId: `curseforge:${id}`,
    origin: "curseforge",
    capabilities: { canEditMetadata: false, canLaunchDirect: false, canLaunchPrism: false, canAdopt: true },
  });

// --- Instance library preferences & selection ---

test("instances are labelled and gated by origin", () => {
  const native = pack("a", "Native", {
    gameId: "minecraft:a",
    origin: "native",
    capabilities: { canEditMetadata: true, canLaunchDirect: true, canLaunchPrism: false, canAdopt: false },
  });
  const all = [native, pack("b", "Prism"), curseforge("c", "CurseForge")];
  assert.deepEqual(all.map(instanceOwner), ["LGMod", "Prism", "CurseForge"]);
  assert.deepEqual(all.map(instanceState), ["Native", "External", "External"]);
  assert.deepEqual(["direct", "prism", null].map((launcher) => launcherLabel(launcher as "direct" | "prism" | null)), ["LGMod", "Prism", "Unavailable"]);
  const launcherReason = "No Minecraft account is signed in to LGMod";
  assert.equal(launcherSummary({ canLaunch: true, launcher: "prism", launcherReason }), `Starts with Prism: ${launcherReason}`);
  assert.equal(launcherSummary({ canLaunch: false, launcher: null }), "");
  assert.equal(launcherSummary(null), "");
});

test("Prism identities, not display names or bare numeric IDs, scope view state", () => {
  const a = pack("1091500", "Same name");
  const b = pack("b", "Same name");
  const other = pack("1091500", "Same name", { instanceDirectory: "/another/instances/1091500" });
  assert.notEqual(instanceKey(a), instanceKey(b));
  assert.notEqual(instanceKey(a), instanceKey(other));
  const prefs = normaliseInstancePreferences({ archived: [instanceKey(a)] });
  assert.deepEqual(selectInstances([a, b, other], prefs), [other, b]);
  assert.deepEqual(selectInstances([a, b, other], prefs, { filter: "archived" }), [a]);
});

test("view preferences tolerate corrupt/old storage, clamp widths, and cannot enable import or launch", () => {
  assert.deepEqual(normaliseInstancePreferences(null), normaliseInstancePreferences());
  const prefs = normaliseInstancePreferences({
    root: "relative",
    columns: ["not-a-column", "loader", "loader"],
    pinned: [2, "a", "a"],
    sort: { column: "unknown", direction: "arbitrary" },
    canImport: true,
    canLaunch: true,
    widths: { name: -1, loader: 9999, unknown: 500 },
  });
  assert.equal(prefs.root, null);
  assert.deepEqual(prefs.columns, ["loader", "lastPlayed"]);
  assert.deepEqual(prefs.pinned, ["a"]);
  assert.deepEqual(prefs.sort, { column: "name", direction: "asc" });
  assert.equal("canLaunch" in prefs, false);
  assert.equal("canImport" in prefs, false);
  assert.equal(prefs.widths.name, instanceNameColumn.min);
  assert.equal(prefs.widths.loader, instanceColumns.find((column) => column.id === "loader")!.max);
  assert.equal("unknown" in prefs.widths, false);
  assert.equal(instanceColumnWidth("name", 245.7), 246);
  assert.equal(instanceColumnWidth("name", NaN), instanceNameColumn.width);
});

test("search, loader, review, pinning, lastPlayed sorting, and external Minecraft Instances work without mutation", () => {
  const a = pack("a", "Zoo", { lastPlayed: 1792535226 });
  const b = pack("b", "Alpha", { loader: "NeoForge", lastPlayed: 1792621626 });
  const c = pack("c", "Review", { gameDirectory: "", warnings: ["Missing game directory"] });
  const input = [a, b, c];
  const before = JSON.stringify(input);
  const prefs = normaliseInstancePreferences({ pinned: [instanceKey(a)] });
  assert.deepEqual(selectInstances(input, prefs).map((p) => p.name), ["Zoo", "Alpha", "Review"]);
  assert.deepEqual(selectInstances(input, prefs, { query: "26.3", loader: "NeoForge" }), [b]);
  assert.deepEqual(selectInstances(input, prefs, { filter: "review" }), [c]);
  assert.deepEqual(selectInstances(input, prefs, { filter: "pinned" }), [a]);
  assert.equal(instanceState(a), "External");
  assert.equal(instanceState(c), "Needs review");
  assert.equal(JSON.stringify(input), before);

  const byLastPlayed = normaliseInstancePreferences({ sort: { column: "lastPlayed", direction: "desc" } });
  assert.deepEqual(selectInstances([c, a, b], byLastPlayed), [b, a, c]);

  for (const invalid of [undefined, 0, -1, NaN, Infinity, 253402300800]) {
    assert.equal(lastPlayedLabel(invalid), "—");
    assert.equal(lastPlayedLabel(invalid, true), "No play history recorded");
  }
  assert.match(lastPlayedLabel(1792535226), /2026/);

  const external = curseforge("existing", "Pack");
  assert.notEqual(instanceKey(pack("existing", "Pack")), instanceKey(external));
  // Pins and archive state saved before CurseForge identities still apply.
  assert.equal(instanceKey(external), '["CurseForge","/prism/instances/existing"]');
  assert.deepEqual(selectInstances([a, external], prefs, { query: "curseforge" }), [external]);

  const migrated = normaliseInstancePreferences({ columns: ["loader"], sort: { column: "name", direction: "desc" } });
  assert.deepEqual(migrated.columns, ["loader", "lastPlayed"]);
  migrated.columns = ["loader"];
  assert.deepEqual(normaliseInstancePreferences(JSON.parse(JSON.stringify(migrated))).columns, ["loader"]);
});

// --- Minecraft workspace mod rows & sorting ---

const mod = (name: string, id: string, version: string, bundled = false): MinecraftMod => ({
  name,
  id,
  version,
  bundled,
  loader: "neo_forge",
  dependencies: [],
});

const workspaceFixture: MinecraftWorkspaceSnapshot = {
  inventory: {
    jars: [
      { path: "/prism/a.jar", filename: "a.jar", enabled: true, issues: [], mods: [mod("Nested", "lib", "999", true), mod("Alpha", "alpha", "2")] },
      { path: "/store/b.jar", filename: "b.jar", enabled: false, issues: [], mods: [mod("Beta", "beta", "10")] },
    ],
    issues: [],
  },
  managedMods: [
    { id: "managed-b", source: "/store/b.jar", filename: "b.jar", enabled: false, kind: "mods", mods: [mod("Beta", "beta", "10")] },
    { id: "pack", source: "/store/pack.zip", filename: "pack.zip", enabled: true, kind: "resourcepacks", mods: [] },
  ],
  configurations: [],
  prepared: true,
  projectionRoots: [],
  session: null,
  canLaunch: true,
};

test("one row per file uses primary metadata, preserves ownership, and handles Modrinth source states", () => {
  const snapshot: MinecraftWorkspaceSnapshot = structuredClone(workspaceFixture);
  snapshot.modrinthSources = {
    "external:a.jar": {
      sha256: "1",
      sha512: "2",
      checkedAt: 100,
      attemptedAt: 100,
      version: {
        projectId: "Project1",
        versionId: "v1",
        projectTitle: "Official project title",
        name: "Alpha",
        versionNumber: "published-3",
        versionType: "release",
        datePublished: "2026-01-01",
        gameVersions: ["26.3"],
        loaders: ["neoforge"],
        fileName: "a.jar",
        metadataWarning: null,
      },
      error: null,
    },
    "managed-b": { sha256: "3", sha512: "4", checkedAt: 100, attemptedAt: 100, version: null, error: null },
  };
  const rows = minecraftModRows(snapshot, "Prism");
  assert.equal(rows.length, 3);
  assert.equal(rows[0].source, "Modrinth");
  assert.equal(rows[0].owner, "Prism");
  assert.equal(rows[0].name, "Alpha");
  assert.equal(rows[1].source, "Unidentified");
  assert.equal(rows[1].owner, "LGMod");
  assert.equal(rows[2].type, "Resource pack");
  assert.deepEqual(selectMinecraftMods(rows, null, { filter: "unidentified" }).map((r) => r.id), ["managed-b"]);
  assert.equal(selectMinecraftMods(rows, null, { query: "Official project title" })[0].id, "external:a.jar");
  assert.deepEqual(selectMinecraftMods(rows, { column: "version", direction: "asc" }).map((r) => r.id), ["external:a.jar", "managed-b", "pack"]);
  assert.equal(summariseSourceIdentification(snapshot), "1 identified, 1 unidentified, 0 unavailable.");
  snapshot.modrinthSources["managed-b"].error = "HTTP 503";
  assert.equal(minecraftModRows(snapshot)[1].source, "Unavailable");
  snapshot.modrinthSources["external:a.jar"].error = "Refresh failed";
  assert.equal(minecraftModRows(snapshot)[0].source, "Modrinth");
});

test("Minecraft column preferences and legacy Forge metadata behave consistently", () => {
  let prefs = normaliseMinecraftModColumns({
    visible: ["name", "filename", "state"],
    widths: { filename: 310 },
    sort: { column: "filename", direction: "desc" },
  });
  prefs = reorderModColumns(prefs, "state", "name", false, minecraftModColumns, defaultMinecraftModColumns);
  assert.deepEqual(prefs.visible, ["state", "name", "filename"]);
  assert.deepEqual(nextModSort(null, "name"), { column: "name", direction: "asc" });

  const legacySnapshot: MinecraftWorkspaceSnapshot = {
    ...workspaceFixture,
    managedMods: [],
    inventory: {
      issues: [],
      jars: [
        {
          path: "/old/opti.jar",
          filename: "opti.jar",
          enabled: true,
          issues: [],
          mods: [{ id: "legacy_tweaker.example.Tweak", name: "OptiFine", version: "HD_U_C5", loader: "forge", dependencies: [], legacyForge: { kind: "tweaker", warnings: ["Runtime compatibility requires review"] } }],
        },
        {
          path: "/old/plain.jar",
          filename: "plain.jar",
          enabled: true,
          issues: [],
          mods: [{ id: "plain", name: "Plain", version: "unresolved", loader: "forge", dependencies: [], legacyForge: { kind: "metadata_only", warnings: ["No verified entry point"] } }],
        },
      ],
    },
  };
  const rows = minecraftModRows(legacySnapshot);
  assert.equal(rows[0].type, "Forge tweaker");
  assert.equal(rows[0].modId, "");
  assert.deepEqual(rows[0].issues, ["Runtime compatibility requires review"]);
  assert.equal(rows[1].version, "");
  assert.equal(rows[1].type, "Forge");
});

// --- Transport-backed Minecraft workflows ---

test("loadMinecraftLibrary reads saved root preference and passes it across the transport seam", async () => {
  const { transport, calls } = createFakeTransport({
    storage: { [minecraftLibraryPreferenceKey]: JSON.stringify({ root: "/custom/prism" }) },
    handlers: {
      minecraft_library: ({ instancesDirectory }) => ({
        instancesDirectory: instancesDirectory ?? "/default",
        instances: [pack("p1", "Pack 1")],
        issues: [],
      }),
    },
  });

  const snapshot = await loadMinecraftLibrary(transport);
  assert.equal(snapshot.instancesDirectory, "/custom/prism");
  assert.deepEqual(calls, [{ command: "minecraft_library", args: { instancesDirectory: "/custom/prism" } }]);

  saveInstancePreferences(transport.storage, { ...readInstancePreferences(transport.storage), root: "/other/prism" });
  assert.equal(readInstancePreferences(transport.storage).root, "/other/prism");
});

test("deleteMinecraftInstance requires confirmation and forwards full instance context", async () => {
  const target = pack("p1", "Pack 1");
  let declinedCleared = false;
  const declined = createFakeTransport({ dialogs: { confirm: async () => false } });
  assert.equal(await deleteMinecraftInstance(declined.transport, "/prism/instances", target, () => { declinedCleared = true; }), false);
  assert.equal(declinedCleared, false);
  assert.equal(declined.calls.length, 0);

  let confirmedCleared = false;
  const confirmed = createFakeTransport({
    dialogs: { confirm: async () => true },
    handlers: { delete_minecraft_instance: () => undefined },
  });
  assert.equal(await deleteMinecraftInstance(confirmed.transport, "/prism/instances", target, () => { confirmedCleared = true; }), true);
  assert.equal(confirmedCleared, true);
  assert.deepEqual(confirmed.calls, [
    {
      command: "delete_minecraft_instance",
      args: {
        instancesDirectory: "/prism/instances",
        instanceId: "p1",
        instanceDirectory: "/prism/instances/p1",
        gameId: "prism:p1",
      },
    },
  ]);
});

test("deleting a native instance does not mention another launcher", async () => {
  const messages: string[] = [];
  const { transport } = createFakeTransport({ dialogs: { confirm: async (message) => { messages.push(message); return false; } } });
  await deleteMinecraftInstance(transport, "/p", pack("p1", "Pack 1"));
  await deleteMinecraftInstance(transport, "/p", pack("n1", "Mine", { gameId: "minecraft:n1", origin: "native" }));
  assert.match(messages[0], /disappear from Prism/);
  assert.doesNotMatch(messages[1], /disappear|launcher/);
});

test("workspace actions and Modrinth page links route through DesktopTransport", async () => {
  const { transport, calls } = createFakeTransport({
    handlers: {
      minecraft_workspace: () => workspaceFixture,
      open_minecraft_modrinth_page: () => undefined,
    },
  });

  const workspace: Workspace = { gameId: "prism:p1", instancesDirectory: "/prism/instances" };
  await runMinecraftWorkspaceAction(transport, workspace, "enable_all", { enabled: true });
  await openMinecraftModrinthPage(transport, workspace, "managed-b", true);

  assert.deepEqual(calls, [
    {
      command: "minecraft_workspace",
      args: { gameId: "prism:p1", instancesDirectory: "/prism/instances", action: "enable_all", enabled: true },
    },
    {
      command: "open_minecraft_modrinth_page",
      args: { gameId: "prism:p1", instancesDirectory: "/prism/instances", modId: "managed-b", version: true },
    },
  ]);
});
