import test from "node:test";
import assert from "node:assert/strict";
import {
  columnWidth,
  confidenceLabel,
  defaultUpdateTarget,
  discoverInstalledGames,
  dismissDuplicateInStorage,
  duplicateKey,
  fileChangeSummary,
  findUpdateMatches,
  gameLibraryEntries,
  gameStatus,
  importBatch,
  isGameId,
  launchBlocker,
  loadSourceReviews,
  loadValidatedLibrarySnapshot,
  mergeTargets,
  modColumns,
  nextModSort,
  normaliseModColumns,
  overviewVisibility,
  preparationIssue,
  preparationValidity,
  previewBatch,
  readDismissed,
  reorderModColumns,
  sessionView,
  sortMods,
  sourceCandidates,
  sourceNeedsChoice,
  versionLabel,
  visibleDuplicates,
  type BatchPreview,
} from "../src/library.ts";
import type { GameId, GameSummary, LibrarySnapshot, ModDetails, ModMatch, ModSummary } from "../src/transport.ts";
import { createFakeTransport } from "./fake-transport.ts";

// --- Game identity & library entries ---

test("UI accepts canonical namespaces and never aliases numeric Prism folders to Steam", () => {
  for (const id of ["steam:1091500", "steam:18446744073709551615", "prism:1091500", "prism:My pack 日本語", "prism:26.3(1)", "minecraft:1091500", "minecraft:my-pack", "curseforge:All the Mods 10"]) {
    assert(isGameId(id), id);
  }
  for (const id of [
    1091500,
    "1091500",
    "steam:0",
    "steam:01",
    "steam:18446744073709551616",
    "prism:",
    "prism:..",
    "prism:../escape",
    "prism:-option",
    "prism:a:b",
    "prism:a\\b",
    "prism:a\u0085b",
    "prism:" + "界".repeat(67),
    "minecraft:",
    "minecraft:../escape",
    "minecraft:prism:a",
    "curseforge:..",
    "curseforge:a/b",
    "Minecraft:pack",
    "family:minecraft",
  ]) {
    assert(!isGameId(id), String(id));
  }
});

test("Minecraft is offered once instances were scanned, even when none exist yet", () => {
  const game = { gameId: "steam:1091500" as GameId, name: "Cyberpunk 2077" };
  assert.deepEqual(gameLibraryEntries([game], null).map((entry) => entry.id), [game.gameId]);
  // The first native instance is created from this entry.
  for (const issues of [[], [{ instanceId: "unknown", detail: "Invalid metadata" }]]) {
    const scan = { instancesDirectory: "/p", instances: [], issues };
    assert.deepEqual(gameLibraryEntries([game], scan).map((entry) => entry.id), [game.gameId, "family:minecraft"]);
    assert.deepEqual(gameLibraryEntries([], scan).map((entry) => entry.id), ["family:minecraft"]);
  }
});

test("discovered Minecraft joins the same sorted library once, independently of mod state", () => {
  const games = [
    { gameId: "steam:20" as GameId, name: "Zoo" },
    { gameId: "steam:1091500" as GameId, name: "Cyberpunk 2077" },
  ];
  const scan = {
    instancesDirectory: "/p",
    instances: [{ gameId: "prism:a" }, { gameId: "prism:b" }] as never[],
    issues: [],
  };
  const entries = gameLibraryEntries(games, scan);
  assert.deepEqual(
    entries.map((entry) => entry.name),
    ["Cyberpunk 2077", "Minecraft", "Zoo"],
  );
  assert.equal(entries.filter((entry) => entry.kind === "minecraft").length, 1);
  assert.equal(entries[0].kind === "game" ? entries[0].game : null, games[1]);
  assert.deepEqual(
    games.map((game) => game.name),
    ["Zoo", "Cyberpunk 2077"],
  );
});

test("a CurseForge instance alone makes Minecraft visible", () => {
  const scan = {
    instancesDirectory: "/p",
    instances: [{ gameId: "curseforge:existing", origin: "curseforge" }] as never[],
    issues: [],
  };
  assert.deepEqual(
    gameLibraryEntries([], scan).map((entry) => entry.id),
    ["family:minecraft"],
  );
});

// --- Preparation, launch, session & game status ---

test("Steam build and folder changes explain re-preparation before launch", () => {
  const reason = preparationIssue({ generationId: "old-plan", state: "build_changed", gameBuildId: "20383525" }, "20494547");
  assert.equal(reason, "Steam build changed (20383525 → 20494547). Prepare again for the installed version.");
  assert.equal(
    launchBlocker({ healthy: true, busy: false, prepared: false, settingsBlocked: false, steamConfigured: true, preparationReason: reason }),
    reason,
  );
  assert.match(preparationIssue({ generationId: "old-plan", state: "installation_changed", gameBuildId: "20383525" }), /installation folder changed/);
  assert.doesNotMatch(preparationIssue({ generationId: "old-plan", state: "retired", gameBuildId: "20383525" }), /Steam build changed/);
  assert.match(preparationIssue({ generationId: "", state: "", gameBuildId: "" }), /hasn’t been prepared/);
  const state = {
    integrated: true,
    healthy: true,
    session: { present: false, state: "", launchState: "" },
    preparing: false,
    prepared: false,
    settingsBlocked: false,
    steamConfigured: true,
  };
  assert.equal(gameStatus(state).label, "Needs prepare");
  assert.equal(gameStatus({ ...state, session: { present: true, state: "mounted", launchState: "running" } }).label, "Running");
  const legacy = { prepared: true, generationId: "old-plan", state: "prepared", gameBuildId: "20383525" };
  assert.deepEqual(preparationValidity(legacy, "20494547"), { prepared: false, state: "build_changed" });
  assert.deepEqual(preparationValidity(legacy, "20383525"), { prepared: true, state: "prepared" });
  assert.deepEqual(legacy, { prepared: true, generationId: "old-plan", state: "prepared", gameBuildId: "20383525" });
});

test("launch gating explains setup, cached preparation and incompatible state", () => {
  const ready = { healthy: true, busy: false, prepared: true, settingsBlocked: false, steamConfigured: true };
  assert.equal(launchBlocker(ready), "");
  for (const field of ["healthy", "prepared", "steamConfigured"] as const) {
    assert.notEqual(launchBlocker({ ...ready, [field]: false }), "");
  }
  assert.match(launchBlocker({ ...ready, prepared: false }), /Prepare/);
  assert.match(launchBlocker({ ...ready, settingsBlocked: true }), /incompatible settings/);
});

test("build, cleanup and running game cannot offer deactivation", () => {
  for (const session of [
    { state: "preparing", launchState: "" },
    { state: "draining", launchState: "" },
    { state: "mounted", launchState: "redmod-build" },
    { state: "mounted", launchState: "running" },
  ]) {
    assert.equal(sessionView(session).canDeactivate, false);
  }
  assert.equal(sessionView({ state: "recovery_required", launchState: "ambiguous" }).tone, "error");
  assert.equal(sessionView({ state: "mounted", launchState: "" }).canDeactivate, true);
});

test("overview retains useful information without a miniature mod list", () => {
  const ready = { sessionPresent: false, importing: false, hasLaunchOptions: true, settingsCount: 4, hasReport: true };
  assert.deepEqual(overviewVisibility(ready), { session: false, import: false, plan: true, steam: true, settings: true, report: true });
  assert.equal("mods" in overviewVisibility(ready), false);
  const active = overviewVisibility({ ...ready, sessionPresent: true, importing: true });
  assert.equal(active.session, true);
  assert.equal(active.import, true);
  assert.equal(active.steam, false);
  assert.equal(active.plan, true);
  const fresh = overviewVisibility({ ...ready, hasLaunchOptions: false, settingsCount: 0, hasReport: false });
  assert.equal(fresh.plan, true);
  assert.equal(fresh.steam, false);
  assert.equal(fresh.settings, false);
  assert.equal(fresh.report, false);
});

test("game status never reports ready before the plan, settings and Steam setup are", () => {
  const idle = { present: false, state: "", launchState: "" };
  const ready = {
    integrated: true,
    healthy: true,
    session: idle,
    preparing: false,
    prepared: true,
    settingsBlocked: false,
    steamConfigured: true,
  };
  assert.deepEqual(gameStatus(ready), { label: "Ready", tone: "ready" });
  assert.equal(gameStatus({ ...ready, integrated: false }).tone, "idle");
  for (const field of ["prepared", "steamConfigured"] as const) {
    assert.equal(gameStatus({ ...ready, [field]: false }).tone, "attention");
  }
  assert.equal(gameStatus({ ...ready, settingsBlocked: true }).tone, "attention");
  assert.equal(gameStatus({ ...ready, healthy: false }).tone, "error");
  assert.equal(gameStatus({ ...ready, session: { present: true, state: "recovery_required", launchState: "" } }).label, "Recovery needed");
  assert.equal(gameStatus({ ...ready, session: { present: true, state: "mounted", launchState: "running" } }).label, "Running");
});

test("diagnostic failures remain visible without blocking a corrective relaunch", () => {
  const ready = {
    integrated: true,
    healthy: true,
    session: { present: false, state: "", launchState: "" },
    preparing: false,
    prepared: true,
    settingsBlocked: false,
    steamConfigured: true,
    diagnosticsFailed: true,
  };
  assert.deepEqual(gameStatus(ready), { label: "Last session needs review", tone: "error" });
  assert.equal(launchBlocker({ ...ready, busy: false }), "");
  assert.deepEqual(gameStatus({ ...ready, session: { present: true, state: "mounted", launchState: "running" } }), {
    label: "Running · diagnostics failed",
    tone: "error",
  });
  assert.equal(gameStatus({ ...ready, session: { present: true, state: "recovery_required", launchState: "" } }).label, "Recovery needed");
  assert.equal(gameStatus({ ...ready, integrated: false }).tone, "idle");
});

test("a selected Nexus source hides alternatives until its selection is revoked", () => {
  const candidates = [{ fileId: 1 }, { fileId: 2 }];
  assert.deepEqual(sourceCandidates({ selectedFileId: 2, candidates }), [{ fileId: 2 }]);
  assert.deepEqual(sourceCandidates({ selectedFileId: 0, candidates }), candidates);
  assert.deepEqual(sourceCandidates({ selectedFileId: 0, candidates: [] }), []);
});

test("source review includes unselected matches and excludes unchecked, unmatched and chosen archives", () => {
  assert.equal(sourceNeedsChoice(null), false);
  assert.equal(sourceNeedsChoice({ selectedFileId: 0, candidates: [] }), false);
  assert.equal(sourceNeedsChoice({ selectedFileId: 0, candidates: [{ fileId: 1 }] }), true);
  assert.equal(sourceNeedsChoice({ selectedFileId: 0, candidates: [{ fileId: 1 }, { fileId: 2 }] }), true);
  assert.equal(sourceNeedsChoice({ selectedFileId: 2, candidates: [{ fileId: 1 }, { fileId: 2 }] }), false);
});

// --- Mod columns & sorting ---

const modItem = (id: string, installedAt: number, name = id) => ({
  id,
  name,
  installedAt,
  fileCount: 1,
  sourceVersion: "1.0",
  enabled: true,
  nexusModId: 1,
  archiveFormat: "zip",
  archiveHash: id,
});

test("column order survives normalisation, hiding, adding and restart", () => {
  const prefs = normaliseModColumns({
    visible: ["category", "name", "installed", "category", "bogus"],
    widths: { category: 230 },
    sort: { column: "installed", direction: "desc" },
  });
  assert.deepEqual(prefs.visible, ["category", "name", "installed"]);
  assert.deepEqual(normaliseModColumns(JSON.parse(JSON.stringify(prefs))), prefs);
  assert.deepEqual(normaliseModColumns({ ...prefs, visible: ["category", "installed"] }).visible, ["name", "category", "installed"]);
  assert.deepEqual(normaliseModColumns({ ...prefs, visible: [...prefs.visible, "files"] }).visible, ["category", "name", "installed", "files"]);
});

test("moving headers changes only visible order, including Name", () => {
  const prefs = normaliseModColumns({
    visible: ["name", "installed", "files", "category"],
    widths: { files: 85 },
    sort: { column: "installed", direction: "desc" },
  });
  const before = reorderModColumns(prefs, "category", "installed");
  assert.deepEqual(before.visible, ["name", "category", "installed", "files"]);
  const after = reorderModColumns(before, "name", "files", true);
  assert.deepEqual(after.visible, ["category", "installed", "files", "name"]);
  assert.deepEqual(after.widths, prefs.widths);
  assert.deepEqual(after.sort, prefs.sort);
  assert.deepEqual(reorderModColumns(prefs, "files", "files"), prefs);
  assert.deepEqual(reorderModColumns(prefs, "version", "name"), prefs);
  assert.deepEqual(prefs.visible, ["name", "installed", "files", "category"]);
});

test("Nexus category and update status are optional and sort with unknowns last", () => {
  assert(!normaliseModColumns().visible.includes("category"));
  assert(!normaliseModColumns().visible.includes("updates"));
  const catPrefs = normaliseModColumns({ visible: ["category"], widths: { category: 230 }, sort: { column: "category", direction: "asc" } });
  assert.equal(catPrefs.widths.category, 230);
  const items = [
    { ...modItem("a", 1), nexusCategory: "Utilities" },
    { ...modItem("b", 1), nexusCategory: "Armour and Clothing" },
    { ...modItem("c", 1), nexusCategory: "" },
  ];
  assert.deepEqual(sortMods(items, catPrefs.sort).map((item) => item.id), ["b", "a", "c"]);
  assert.deepEqual(sortMods(items, { column: "category", direction: "desc" }).map((item) => item.id), ["a", "b", "c"]);

  const updPrefs = normaliseModColumns({ visible: ["name", "updates"], widths: { updates: 190 }, sort: { column: "updates", direction: "asc" } });
  const updItems = [
    { ...modItem("unchecked", 1), nexusUpdate: null },
    { ...modItem("current", 1), nexusUpdate: { state: "current" } },
    { ...modItem("review", 1), nexusUpdate: { state: "needs_review" } },
    { ...modItem("available", 1), nexusUpdate: { state: "update_available" } },
  ];
  assert.deepEqual(sortMods(updItems, updPrefs.sort).map((item) => item.id), ["available", "review", "current", "unchecked"]);
  assert.deepEqual(sortMods(updItems, { column: "updates", direction: "desc" }).map((item) => item.id), ["current", "review", "available", "unchecked"]);
});

test("column preferences reject unknown fields and unsafe widths", () => {
  assert.deepEqual(normaliseModColumns().visible, ["name", "installed", "files"]);
  assert.equal(normaliseModColumns().fixedName, false);
  const prefs = normaliseModColumns({
    visible: ["state", "state", "unknown"],
    widths: { name: -10, state: Infinity, installed: 100000 },
    fixedName: true,
  });
  assert.deepEqual(prefs.visible, ["name", "state"]);
  assert.equal(prefs.widths.name, 140);
  assert.equal(prefs.widths.state, 110);
  assert.equal(prefs.widths.installed, 360);
  assert.equal(columnWidth("name", NaN), 240);
  assert.equal(normaliseModColumns({ visible: [] }).visible[0], "name");
  assert.equal(normaliseModColumns({ visible: "invalid" }).visible.length, 3);
  const allCols = normaliseModColumns({ visible: modColumns.map((c) => c.id), widths: { name: 370, files: 85 }, fixedName: true });
  assert.deepEqual(normaliseModColumns(JSON.parse(JSON.stringify(allCols))), allCols);
});

test("sorting handles timestamps, numeric columns, natural names, and version fallback", () => {
  const descending = nextModSort(null, "installed");
  assert.deepEqual(descending, { column: "installed", direction: "desc" });
  assert.deepEqual(nextModSort(descending, "installed"), { column: "installed", direction: "asc" });
  assert.deepEqual(nextModSort(descending, "name"), { column: "name", direction: "asc" });

  const items = [modItem("old", 10), modItem("unknown", 0), modItem("new", 100), modItem("tie", 100)];
  assert.deepEqual(sortMods(items, { column: "installed", direction: "desc" }).map((m) => m.id), ["new", "tie", "old", "unknown"]);
  assert.deepEqual(sortMods(items, { column: "installed", direction: "asc" }).map((m) => m.id), ["old", "new", "tie", "unknown"]);
  assert.equal(sortMods(items, null), items);

  const natural = [
    { ...modItem("a", 10, "Mod 10"), fileCount: 100, sourceVersion: "1.10" },
    { ...modItem("b", 20, "mod 2"), fileCount: 20, sourceVersion: "1.2" },
  ];
  assert.deepEqual(sortMods(natural, { column: "name", direction: "asc" }).map((m) => m.id), ["b", "a"]);
  assert.deepEqual(sortMods(natural, { column: "files", direction: "desc" }).map((m) => m.id), ["a", "b"]);
  assert.deepEqual(sortMods(natural, { column: "version", direction: "asc" }).map((m) => m.id), ["b", "a"]);

  const versionRows = [
    { ...modItem("a", 1), sourceVersion: "", versionLabel: "" },
    { ...modItem("b", 1), sourceVersion: "", versionLabel: "2.0" },
    { ...modItem("c", 1), sourceVersion: "1.5", versionLabel: "1.5" },
  ];
  assert.deepEqual(sortMods(versionRows, { column: "version", direction: "asc" }).map((row) => row.id), ["c", "b", "a"]);
});

// --- Mod versions & duplicates ---

const match = (modId: string, confidence: ModMatch["confidence"], extra: Partial<ModMatch> = {}): ModMatch => ({
  modId,
  modName: modId,
  version: "",
  confidence,
  reasons: [],
  sharedFiles: 1,
  addedFiles: 0,
  removedFiles: 0,
  ...extra,
});

test("only a found update or a single likely match is preselected", () => {
  assert.equal(defaultUpdateTarget([]), "");
  assert.equal(defaultUpdateTarget(null), "");
  assert.equal(defaultUpdateTarget([match("a", "certain"), match("b", "likely")]), "a");
  assert.equal(defaultUpdateTarget([match("a", "likely"), match("b", "possible")]), "a");
  assert.equal(defaultUpdateTarget([match("a", "likely"), match("b", "likely")]), "");
  assert.equal(defaultUpdateTarget([match("a", "possible")]), "");
  assert.equal(confidenceLabel("unknown"), "Possible match");
});

test("file changes, version labels, dismissed duplicates, and merge targets", () => {
  assert.equal(fileChangeSummary(match("a", "likely", { sharedFiles: 3, addedFiles: 1, removedFiles: 2 })), "3 same files · 1 new · 2 no longer included");
  assert.equal(fileChangeSummary(match("a", "likely")), "1 same file");
  assert.equal(versionLabel({ sourceVersion: "1.2", versionLabel: "1.2" }), "1.2");
  assert.equal(versionLabel({ sourceVersion: "", versionLabel: "2.0" }), "2.0");
  assert.equal(versionLabel({ sourceVersion: "" }), "");

  const pairs = [
    { sourceModId: "new", target: match("old", "likely") },
    { sourceModId: "gone", target: match("old", "likely") },
    { sourceModId: "x", target: match("y", "certain") },
  ];
  const mods = ["new", "old", "x", "y"].map((id) => ({ id }));
  assert.deepEqual(visibleDuplicates(pairs, mods, []).map(duplicateKey), ["new:old", "x:y"]);
  assert.deepEqual(visibleDuplicates(pairs, mods, ["x:y"]).map(duplicateKey), ["new:old"]);

  const { transport } = createFakeTransport();
  const next = dismissDuplicateInStorage(transport.storage, [], pairs[0]);
  assert.deepEqual(readDismissed(transport.storage), ["new:old"]);
  assert.deepEqual(next, ["new:old"]);
  assert.deepEqual(readDismissed({ getItem: () => "not json" }), []);
  assert.deepEqual(readDismissed({ getItem: () => null }), []);

  const mergeMods = [
    { id: "src", name: "Suit 2" },
    { id: "b", name: "beta" },
    { id: "a", name: "Alpha" },
    { id: "old", name: "Suit" },
  ];
  const targets = mergeTargets(mergeMods[0], mergeMods, [match("old", "likely", { modName: "Suit" })]);
  assert.deepEqual(targets.map((item) => item.id), ["old", "a", "b"]);
  assert.equal(targets[0].match?.confidence, "likely");
  assert.deepEqual(mergeTargets(mergeMods[0], mergeMods, [], "BET").map((item) => item.id), ["b"]);
});

// --- Batch archive import ---

const preview = (hash: string): BatchPreview => ({
  archivePath: hash,
  suggestedName: hash,
  format: "zip",
  sha256: hash,
  archiveSize: 10,
  unpackedSize: 20,
  entryCount: 1,
  recognizedCount: 1,
  files: [],
  warnings: [],
  canImport: true,
});

test("batch skips installed and repeated bytes, handles bad archives, and respects stop", async () => {
  const hashes: Record<string, string> = { "renamed.zip": "installed", "new.zip": "new", "copy.rar": "new", "newer.zip": "version2" };
  const events: unknown[] = [];
  const entries = await previewBatch(
    Object.keys(hashes),
    [{ name: "Custom name", archiveHash: "installed" }],
    async (path) => preview(hashes[path]),
    (entry) => events.push(entry),
  );
  assert.deepEqual(entries.map((e) => e.status), ["duplicate", "ready", "duplicate", "ready"]);
  assert.deepEqual(entries.map((e) => e.selected), [false, true, false, true]);
  assert.match(entries[0].message, /Custom name/);
  assert.equal(events.length, 4);

  const imported: string[] = [];
  await importBatch(entries, async (entry) => { imported.push(entry.path); }, () => {});
  assert.deepEqual(imported, ["new.zip", "newer.zip"]);

  const unchecked = await previewBatch(["one.zip", "two.zip"], [], async (path) => preview(path), () => {});
  unchecked[0].selected = false;
  const importedChecked: string[] = [];
  await importBatch(unchecked, async (entry) => { importedChecked.push(entry.path); }, () => {});
  assert.deepEqual(importedChecked, ["two.zip"]);

  let previewStopped = false;
  const partialPreview = await previewBatch(
    ["one.zip", "two.zip"],
    [],
    async (path) => { previewStopped = true; return preview(path); },
    () => {},
    () => previewStopped,
  );
  assert.equal(partialPreview.length, 1);

  await assert.rejects(
    previewBatch(Array(101).fill("mod.zip"), [], async () => { throw new Error("must not read"); }, () => {}),
    /100/,
  );

  let stopped = false;
  const stopEntries = await previewBatch(["one.zip", "two.zip"], [], async (path) => preview(path), () => {});
  const stopEvents: string[] = [];
  await importBatch(
    stopEntries,
    async () => { stopped = true; throw new Error("service lost"); },
    (entry) => stopEvents.push(entry.status),
    () => stopped,
  );
  assert.deepEqual(stopEvents, ["importing", "error"]);

  const badEntries = await previewBatch(
    ["bad.zip", "other.txt", "good.7Z", "good.7Z", "empty.rar"],
    [],
    async (path) => {
      if (path === "bad.zip") throw new Error("corrupt archive");
      return { ...preview(path), canImport: path !== "empty.rar" };
    },
    () => {},
  );
  assert.deepEqual(badEntries.map((e) => e.status), ["error", "error", "ready", "error"]);
  assert.match(badEntries[0].message, /corrupt/);

  const nexusEntries = await previewBatch(["one.zip", "two.zip"], [], async (path) => preview(path), () => {});
  const messages = [
    "Import complete. Nexus identification complete: 1 recognised",
    "Import complete. Nexus identification was not completed: offline. Retry with Identify Nexus sources.",
  ];
  const results: string[] = [];
  let index = 0;
  await importBatch(
    nexusEntries,
    async () => messages[index++],
    (entry) => { if (entry.status === "imported") results.push(entry.message); },
  );
  assert.deepEqual(results, messages);
});

// --- Transport-backed Library workflows ---

test("loadValidatedLibrarySnapshot rejects invalid game IDs and invalidates stale Steam builds", async () => {
  const baseSnapshot: LibrarySnapshot = {
    daemon: { connected: true, compatible: true, daemonVersion: "1", apiVersion: 1, state: "ready", socketPath: "", databasePath: "", error: null },
    integrationGameId: "steam:1091500",
    games: [
      {
        gameId: "steam:1091500",
        capabilities: { import: true, manageMods: true, prepare: true, activate: true, launch: true, settings: true, conflicts: true, nexus: true, loadOrder: false },
        name: "Cyberpunk 2077",
        platform: "steam",
        installPath: "/cp77",
        buildId: "20494547",
        runtime: "proton",
        state: "ready",
      },
    ],
    mods: [],
    conflicts: [],
    preparation: {
      prepared: true,
      generationId: "gen-1",
      baselineId: "b1",
      baselineIdentitySha256: "abc",
      gameBuildId: "20383525",
      baselineFileCount: 1,
      baselineTotalSize: 1,
      entryCount: 5,
      state: "prepared",
      baselineCreated: true,
    },
    session: { gameId: "", id: "", generationId: "", state: "", mountRoot: "", workerPid: 0, error: "", present: false, launchState: "", launchOptions: "", outputRoot: "", reportJson: "", reportPath: "" },
    settings: [],
  };

  const { transport } = createFakeTransport({ handlers: { library_snapshot: () => baseSnapshot } });
  const validated = await loadValidatedLibrarySnapshot(transport);
  assert.equal(validated.preparation.prepared, false);
  assert.equal(validated.preparation.state, "build_changed");

  const badTransport = createFakeTransport({
    handlers: { library_snapshot: () => ({ ...baseSnapshot, integrationGameId: "1091500" as GameId }) },
  }).transport;
  await assert.rejects(loadValidatedLibrarySnapshot(badTransport), /invalid game identity/);
});

test("discoverInstalledGames validates returned game IDs across the transport seam", async () => {
  const validGame: GameSummary = {
    gameId: "steam:1091500",
    capabilities: { import: true, manageMods: true, prepare: true, activate: true, launch: true, settings: true, conflicts: true, nexus: true, loadOrder: false },
    name: "Cyberpunk 2077",
    platform: "steam",
    installPath: "/cp77",
    buildId: "20494547",
    runtime: "proton",
    state: "ready",
  };
  const ok = createFakeTransport({ handlers: { discover_games: () => [validGame] } });
  assert.deepEqual(await discoverInstalledGames(ok.transport), [validGame]);

  const bad = createFakeTransport({ handlers: { discover_games: () => [{ ...validGame, gameId: "1091500" as GameId }] } });
  await assert.rejects(discoverInstalledGames(bad.transport), /invalid game identity/);
});

test("loadSourceReviews queries only unidentified mods and returns those needing choice", async () => {
  const mods: ModSummary[] = [
    { ...modItem("identified", 1), versionId: "v1", nexusModId: 42, nexusCategory: "", nexusUpdate: null, versionCount: 1, versionLabel: "" },
    { ...modItem("needs-choice", 1), versionId: "v1", nexusModId: 0, nexusCategory: "", nexusUpdate: null, versionCount: 1, versionLabel: "" },
    { ...modItem("unmatched", 1), versionId: "v1", nexusModId: 0, nexusCategory: "", nexusUpdate: null, versionCount: 1, versionLabel: "" },
  ];
  const { transport, calls } = createFakeTransport({
    handlers: {
      get_mod: ({ modId }) =>
        ({
          mod: mods.find((m) => m.id === modId)!,
          files: [],
          source: null,
          versions: [],
          nexus:
            modId === "needs-choice"
              ? { md5: "abc", checkedAt: 10, selectedFileId: 0, candidates: [{ gameDomain: "cyberpunk2077", modId: 1, fileId: 9, modName: "M", fileName: "f.zip", version: "1.0" }] }
              : { md5: "def", checkedAt: 10, selectedFileId: 0, candidates: [] },
        }) as ModDetails,
    },
  });

  const reviews = await loadSourceReviews(transport, mods);
  assert.deepEqual(reviews.map((m) => m.id), ["needs-choice"]);
  assert.deepEqual(calls.map((c) => c.args), [{ modId: "needs-choice" }, { modId: "unmatched" }]);
});

test("findUpdateMatches passes archive basename and recognized destinations, returning [] on failure", async () => {
  const { transport, calls } = createFakeTransport({
    handlers: { find_mod_matches: () => [match("m1", "likely")] },
  });
  const matches = await findUpdateMatches(transport, "steam:1091500", "/downloads/cool-mod.zip", [
    { destination: "r6/scripts/a.reds", recognized: true },
    { destination: "README.txt", recognized: false },
  ]);
  assert.equal(matches.length, 1);
  assert.deepEqual(calls[0].args, {
    gameId: "steam:1091500",
    archiveName: "cool-mod.zip",
    destinations: ["r6/scripts/a.reds"],
  });

  const failing = createFakeTransport({
    handlers: { find_mod_matches: () => { throw new Error("offline"); } },
  });
  assert.deepEqual(await findUpdateMatches(failing.transport, "steam:1091500", "/a.zip", []), []);
});
