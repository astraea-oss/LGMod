import test from "node:test";
import assert from "node:assert/strict";
import {defaultUpdateTarget, fileChangeSummary, versionLabel, duplicateKey, visibleDuplicates, readDismissed, mergeTargets, confidenceLabel} from "../src/mod-versions.mjs";

const match = (modId, confidence, extra = {}) => ({modId, modName: modId, version: "", confidence, reasons: [], sharedFiles: 1, addedFiles: 0, removedFiles: 0, ...extra});

test("only a found update or a single likely match is preselected", () => {
  assert.equal(defaultUpdateTarget([]), "");
  assert.equal(defaultUpdateTarget(null), "");
  assert.equal(defaultUpdateTarget([match("a", "certain"), match("b", "likely")]), "a");
  assert.equal(defaultUpdateTarget([match("a", "likely"), match("b", "possible")]), "a");
  assert.equal(defaultUpdateTarget([match("a", "likely"), match("b", "likely")]), "");
  assert.equal(defaultUpdateTarget([match("a", "possible")]), "");
  assert.equal(confidenceLabel("unknown"), "Possible match");
});

test("file changes and version labels read naturally", () => {
  assert.equal(fileChangeSummary(match("a", "likely", {sharedFiles: 3, addedFiles: 1, removedFiles: 2})), "3 same files · 1 new · 2 no longer included");
  assert.equal(fileChangeSummary(match("a", "likely")), "1 same file");
  assert.equal(versionLabel({sourceVersion: "1.2", versionLabel: "1.2"}), "1.2");
  assert.equal(versionLabel({sourceVersion: "", versionLabel: "2.0"}), "2.0");
  assert.equal(versionLabel({sourceVersion: ""}), "");
});

test("dismissed and stale duplicate pairs are hidden", () => {
  const pairs = [{sourceModId: "new", target: match("old", "likely")}, {sourceModId: "gone", target: match("old", "likely")}, {sourceModId: "x", target: match("y", "certain")}];
  const mods = ["new", "old", "x", "y"].map(id => ({id}));
  assert.deepEqual(visibleDuplicates(pairs, mods, []).map(duplicateKey), ["new:old", "x:y"]);
  assert.deepEqual(visibleDuplicates(pairs, mods, ["x:y"]).map(duplicateKey), ["new:old"]);
  const storage = value => ({getItem: () => value});
  assert.deepEqual(readDismissed(storage('["a:b", 3]')), ["a:b"]);
  assert.deepEqual(readDismissed(storage("not json")), []);
  assert.deepEqual(readDismissed(storage(null)), []);
});

test("merge targets list suggestions first, never the source, and filter by name", () => {
  const mods = [{id: "src", name: "Suit 2"}, {id: "b", name: "beta"}, {id: "a", name: "Alpha"}, {id: "old", name: "Suit"}];
  const targets = mergeTargets(mods[0], mods, [match("old", "likely", {modName: "Suit"})]);
  assert.deepEqual(targets.map(item => item.id), ["old", "a", "b"]);
  assert.equal(targets[0].match?.confidence, "likely");
  assert.deepEqual(mergeTargets(mods[0], mods, [], "BET").map(item => item.id), ["b"]);
});
