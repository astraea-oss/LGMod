import {readFileSync} from "node:fs";
import {execFileSync} from "node:child_process";
import assert from "node:assert/strict";
function contract(text, version) {
  text = text.replace(/\/\/[^\n]*/g, "");
  // This contract deliberately supports the current flat proto3 schema only.
  // Fail closed if new syntax would otherwise disappear from the snapshot.
  assert(!/\b(enum|oneof|optional|required|extend|extensions)\b|\bmap\s*</.test(text), "unsupported protobuf syntax: extend the contract checker before changing the schema");
  const messages = Object.fromEntries([...text.matchAll(/message\s+(\w+)\s*\{([^{}]*)\}/g)].map(([, name, body]) => [name, Object.fromEntries([...body.matchAll(/\b(repeated\s+)?([\w.]+)\s+(\w+)\s*=\s*(\d+)\s*;/g)].map(([, repeated, type, field, number]) => [number, {name:field, type, repeated:Boolean(repeated)}]))]));
  const rpcs = Object.fromEntries([...text.matchAll(/rpc\s+(\w+)\s*\(\s*(stream\s+)?([\w.]+)\s*\)\s*returns\s*\(\s*(stream\s+)?([\w.]+)\s*\)/g)].map(([, name, clientStream, input, serverStream, output]) => [name, {input,output,clientStream:Boolean(clientStream),serverStream:Boolean(serverStream)}]));
  assert(Object.keys(messages).length > 0 && Object.keys(rpcs).length > 0, "empty protocol contract");
  assert.equal(Object.keys(messages).length, [...text.matchAll(/\bmessage\s+\w+\s*\{/g)].length, "nested or duplicate messages require a contract-checker extension");
  assert.equal(Object.keys(rpcs).length, [...text.matchAll(/\brpc\s+\w+\s*\(/g)].length, "duplicate RPC names require a contract-checker extension");
  const services = [...text.matchAll(/\bservice\s+(\w+)\s*\{/g)].map(match=>match[1]);
  assert.equal(services.length, 1, "multiple services require a contract-checker extension");
  return {version, package:text.match(/\bpackage\s+([\w.]+)\s*;/)?.[1] || "", services, messages, rpcs};
}
function compatible(old, next) {
  assert(next.version >= old.version, "API version moved backwards");
  if (next.version > old.version) return;
  // Older snapshots predate service/package recording; future ones cannot
  // silently change the fully qualified gRPC route.
  if (old.package !== undefined) assert.equal(next.package, old.package, "package changed without API bump");
  if (old.services !== undefined) assert.deepEqual(next.services, old.services, "service changed without API bump");
  for (const [name, fields] of Object.entries(old.messages)) {
    assert(next.messages[name], `removed message ${name} without API bump`);
    for (const [number, field] of Object.entries(fields)) assert.deepEqual(next.messages[name][number], field, `changed ${name}.${number} without API bump`);
  }
  for (const [name, rpc] of Object.entries(old.rpcs)) assert.deepEqual(next.rpcs[name], rpc, `changed RPC ${name} without API bump`);
}
const version = Number(readFileSync("crates/lgm-proto/src/lib.rs", "utf8").match(/API_VERSION: u32 = (\d+)/)[1]);
const current = contract(readFileSync("proto/lgmd.proto", "utf8"), version);
if (process.argv.includes("--print")) console.log(JSON.stringify(current, null, 2));
else {
  const snapshot = JSON.parse(readFileSync("proto/api-contract.json", "utf8"));
  assert.deepEqual(current, snapshot, "update the reviewed API snapshot using check-proto --print");
  const index = process.argv.indexOf("--against-git");
  if (index !== -1) {
    const revision = process.argv[index + 1];
    assert(/^[a-f0-9]{40}$/.test(revision), "expected full git SHA");
    const path = `${revision}:proto/api-contract.json`;
    let previous;
    try { previous = JSON.parse(execFileSync("git", ["show", path], {stdio:["ignore","pipe","ignore"]})); }
    catch (error) { if (execFileSync("git", ["ls-tree", "--name-only", revision, "proto/api-contract.json"]).length) throw error; console.log("Initial protocol snapshot; no earlier snapshot exists."); }
    if (previous) compatible(previous, current);
  }
  const fixture = contract("message A { string x = 1; } service S { rpc R(A) returns (A); }", 1);
  const changed = structuredClone(fixture); changed.messages.A[1].type = "uint32";
  assert.throws(() => compatible(fixture, changed)); changed.version = 2; compatible(fixture, changed);
  const removed = structuredClone(fixture); delete removed.rpcs.R; assert.throws(() => compatible(fixture, removed));
  const renamed = structuredClone(fixture); renamed.package = "different.v1"; assert.throws(() => compatible(fixture, renamed));
  assert.throws(() => contract("message A { message B { string x = 1; } } service S { rpc R(A) returns (A); }", 1));
  console.log(`API ${version} snapshot, compatibility and self-tests passed.`);
}
