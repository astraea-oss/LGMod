import test from "node:test";
import assert from "node:assert/strict";
import {modColumns, normaliseModColumns, reorderModColumns, columnWidth, nextModSort, sortMods} from "../src/mod-columns.mjs";

test("column order survives normalisation, hiding, adding and restart", () => {
  const prefs = normaliseModColumns({visible: ["category", "name", "installed", "category", "bogus"], widths: {category: 230}, sort: {column: "installed", direction: "desc"}});
  assert.deepEqual(prefs.visible, ["category", "name", "installed"]);
  assert.deepEqual(normaliseModColumns(JSON.parse(JSON.stringify(prefs))), prefs);
  assert.deepEqual(normaliseModColumns({...prefs, visible: ["category", "installed"]}).visible, ["name", "category", "installed"]);
  assert.deepEqual(normaliseModColumns({...prefs, visible: [...prefs.visible, "files"]}).visible, ["category", "name", "installed", "files"]);
});

test("moving headers changes only visible order, including Name", () => {
  const prefs = normaliseModColumns({visible: ["name", "installed", "files", "category"], widths: {files: 85}, sort: {column: "installed", direction: "desc"}});
  const before = reorderModColumns(prefs, "category", "installed");
  assert.deepEqual(before.visible, ["name", "category", "installed", "files"]);
  const after = reorderModColumns(before, "name", "files", true);
  assert.deepEqual(after.visible, ["category", "installed", "files", "name"]);
  assert.deepEqual(after.widths, prefs.widths); assert.deepEqual(after.sort, prefs.sort);
  assert.deepEqual(reorderModColumns(prefs, "files", "files"), prefs);
  assert.deepEqual(reorderModColumns(prefs, "version", "name"), prefs);
  assert.deepEqual(prefs.visible, ["name", "installed", "files", "category"]);
});

test("Nexus category is optional, persists/resizes, and sorts with unknowns last", () => {
  assert(!normaliseModColumns().visible.includes("category"));
  const prefs = normaliseModColumns({visible: ["category"], widths: {category: 230}, sort: {column: "category", direction: "asc"}});
  assert.deepEqual(normaliseModColumns(JSON.parse(JSON.stringify(prefs))), prefs);
  assert.equal(prefs.widths.category, 230);
  assert.deepEqual(nextModSort(null, "category"), {column: "category", direction: "asc"});
  const items = [{id: "a", nexusCategory: "Utilities"}, {id: "b", nexusCategory: "Armour and Clothing"}, {id: "c", nexusCategory: ""}];
  assert.deepEqual(sortMods(items, prefs.sort).map(item => item.id), ["b", "a", "c"]);
  assert.deepEqual(sortMods(items, {column: "category", direction: "desc"}).map(item => item.id), ["a", "b", "c"]);
});

test("update status is optional and sorts actionable results first, with unchecked last", () => {
  assert(!normaliseModColumns().visible.includes("updates"));
  const prefs = normaliseModColumns({visible: ["name", "updates"], widths: {updates: 190}, sort: {column: "updates", direction: "asc"}});
  assert.deepEqual(normaliseModColumns(JSON.parse(JSON.stringify(prefs))), prefs);
  const items = [{id: "unchecked"}, {id: "current", nexusUpdate: {state: "current"}},
    {id: "review", nexusUpdate: {state: "needs_review"}}, {id: "available", nexusUpdate: {state: "update_available"}}];
  assert.deepEqual(sortMods(items, prefs.sort).map(item => item.id), ["available", "review", "current", "unchecked"]);
  assert.deepEqual(sortMods(items, {...prefs.sort, direction: "desc"}).map(item => item.id), ["current", "review", "available", "unchecked"]);
});

test("default columns prefer installed date to redundant state", () => {
  assert.deepEqual(normaliseModColumns().visible, ["name", "installed", "files"]);
  assert.equal(normaliseModColumns().fixedName, false);
});

test("column preferences reject unknown fields and unsafe widths", () => {
  const prefs = normaliseModColumns({visible: ["state", "state", "unknown"], widths: {name: -10, state: Infinity, installed: 100000}, fixedName: true});
  assert.deepEqual(prefs.visible, ["name", "state"]);
  assert.equal(prefs.widths.name, 140);
  assert.equal(prefs.widths.state, 110);
  assert.equal(prefs.widths.installed, 360);
  assert.equal(columnWidth("name", NaN), 240);
  assert.equal(normaliseModColumns({visible: []}).visible[0], "name");
  assert.equal(normaliseModColumns({visible: "invalid"}).visible.length, 3);
});

test("visible columns and manually resized widths round trip", () => {
  const prefs = normaliseModColumns({visible: modColumns.map(c => c.id), widths: {name: 370, files: 85}, fixedName: true});
  assert.deepEqual(normaliseModColumns(JSON.parse(JSON.stringify(prefs))), prefs);
});

test("first Installed click is newest first and subsequent clicks reverse it", () => {
  const descending = nextModSort(null, "installed");
  assert.deepEqual(descending, {column: "installed", direction: "desc"});
  assert.deepEqual(nextModSort(descending, "installed"), {column: "installed", direction: "asc"});
  assert.deepEqual(nextModSort(descending, "name"), {column: "name", direction: "asc"});
});

const item = (id, installedAt, name = id) => ({id, name, installedAt, fileCount: 1, sourceVersion: "1.0", enabled: true, nexusModId: 1, archiveFormat: "zip", archiveHash: id});
test("sorts timestamps rather than formatted dates; missing values stay last; equal values stay stable", () => {
  const items = [item("old", 10), item("unknown", 0), item("new", 100), item("tie", 100)];
  assert.deepEqual(sortMods(items, {column: "installed", direction: "desc"}).map(m => m.id), ["new", "tie", "old", "unknown"]);
  assert.deepEqual(sortMods(items, {column: "installed", direction: "asc"}).map(m => m.id), ["old", "new", "tie", "unknown"]);
  assert.deepEqual(items.map(m => m.id), ["old", "unknown", "new", "tie"]);
  assert.equal(sortMods(items, null), items);
});

test("numeric columns and natural names/versions sort correctly", () => {
  const items = [{...item("a", 10, "Mod 10"), fileCount: 100, sourceVersion: "1.10"}, {...item("b", 20, "mod 2"), fileCount: 20, sourceVersion: "1.2"}];
  assert.deepEqual(sortMods(items, {column:"name", direction:"asc"}).map(m => m.id), ["b", "a"]);
  assert.deepEqual(sortMods(items, {column:"files", direction:"desc"}).map(m => m.id), ["a", "b"]);
  assert.deepEqual(sortMods(items, {column:"version", direction:"asc"}).map(m => m.id), ["b", "a"]);
});

test("sort preference persists, rejects invalid values and clears when its column is hidden", () => {
  const prefs = normaliseModColumns({sort:{column:"installed", direction:"desc"}});
  assert.deepEqual(normaliseModColumns(JSON.parse(JSON.stringify(prefs))).sort, prefs.sort);
  assert.equal(normaliseModColumns({sort:{column:"invalid", direction:"desc"}}).sort, null);
  assert.equal(normaliseModColumns({...prefs, visible:["name"]}).sort, null);
});

test("version sort falls back to download-name labels before unknown versions", () => {
  const rows = [{id: "a", sourceVersion: "", versionLabel: ""}, {id: "b", sourceVersion: "", versionLabel: "2.0"}, {id: "c", sourceVersion: "1.5", versionLabel: "1.5"}];
  assert.deepEqual(sortMods(rows, {column: "version", direction: "asc"}).map(row => row.id), ["c", "b", "a"]);
});
