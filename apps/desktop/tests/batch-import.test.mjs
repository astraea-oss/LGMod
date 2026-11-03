import test from "node:test";
import assert from "node:assert/strict";
import {previewBatch, importBatch} from "../src/batch-import.mjs";

const preview = hash => ({sha256: hash, canImport: true, files: []});
test("batch skips installed and repeated bytes, regardless of filename or enabled state", async () => {
  const hashes = {"renamed.zip": "installed", "new.zip": "new", "copy.rar": "new", "newer.zip": "version2"};
  const events = [];
  const entries = await previewBatch(Object.keys(hashes), [{name: "Custom name", archiveHash: "installed", enabled: false}], async path => preview(hashes[path]), entry => events.push(entry));
  assert.deepEqual(entries.map(e => e.status), ["duplicate", "ready", "duplicate", "ready"]);
  assert.deepEqual(entries.map(e => e.selected), [false, true, false, true]);
  assert.match(entries[0].message, /Custom name/);
  assert.equal(events.length, 4);
  const imported = [];
  await importBatch(entries, async entry => imported.push(entry.path), () => {});
  assert.deepEqual(imported, ["new.zip", "newer.zip"]);
});
test("bad archives are reported without preventing previews of the rest", async () => {
  const entries = await previewBatch(["bad.zip", "other.txt", "good.7Z", "good.7Z", "empty.rar"], [], async path => {
    if (path === "bad.zip") throw new Error("corrupt archive");
    return {...preview(path), canImport: path !== "empty.rar"};
  }, () => {});
  assert.deepEqual(entries.map(e => e.status), ["error", "error", "ready", "error"]);
  assert.match(entries[0].message, /corrupt/);
  assert.equal(entries.length, 4);
});
test("previews never install anything; unchecked entries are not imported", async () => {
  const entries = await previewBatch(["one.zip", "two.zip"], [], async path => preview(path), () => {});
  entries[0].selected = false;
  const events = [], imported = [];
  await importBatch(entries, async entry => imported.push(entry.path), entry => events.push(entry.status));
  assert.deepEqual(imported, ["two.zip"]);
  assert.deepEqual(events, ["importing", "imported"]);
});
test("stop waits for the current item, never submits the next, and failures are visible", async () => {
  let stopped = false;
  const entries = await previewBatch(["one.zip", "two.zip"], [], async path => preview(path), () => {});
  const events = [];
  await importBatch(entries, async () => {stopped = true; throw new Error("service lost");}, entry => events.push(entry), () => stopped);
  assert.deepEqual(events.map(e => e.status), ["importing", "error"]);
  assert.match(events[1].message, /service lost/);
  stopped = false;
  const inspected = await previewBatch(["one.zip", "two.zip"], [], async path => {stopped = true; return preview(path);}, () => {}, () => stopped);
  assert.equal(inspected.length, 1);
});
test("oversized batches are rejected before reading any archives", async () => {
  await assert.rejects(previewBatch(Array(101).fill("mod.zip"), [], async () => {throw new Error("must not read");}, () => {}), /100/);
});

test("successful imports retain Nexus results, including retry notices", async () => {
  const entries = await previewBatch(["one.zip", "two.zip"], [], async path => preview(path), () => {});
  const messages = ["Import complete. Nexus identification complete: 1 recognised", "Import complete. Nexus identification was not completed: offline. Retry with Identify Nexus sources."];
  const results = [];
  let index = 0;
  await importBatch(entries, async () => messages[index++], entry => {if (entry.status === "imported") results.push(entry);});
  assert.deepEqual(results.map(entry => entry.message), messages);
  assert.ok(results.every(entry => !entry.selected));
});
