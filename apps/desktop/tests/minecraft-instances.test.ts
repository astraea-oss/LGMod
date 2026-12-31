import test from "node:test";
import assert from "node:assert/strict";
import {
  createMinecraftInstance,
  formatJvmArguments,
  instanceDraft,
  instanceDraftProblem,
  javaLabel,
  loadLoaderVersions,
  loadMinecraftVersions,
  memoryRange,
  parseJvmArguments,
  runtimeDraft,
  runtimeSettingsFrom,
  saveRuntimeSettings,
  selectableVersions,
  updateMinecraftInstance,
  type InstanceDraft,
} from "../src/minecraft-instances.ts";
import type { MinecraftInstance, MinecraftRuntimeSettings } from "../src/transport.ts";
import { createFakeTransport } from "./fake-transport.ts";

const draft: InstanceDraft = { name: " My pack ", minecraftVersion: "1.21.1", loader: "neoforge", loaderVersion: " 21.1.231 " };
const created = { gameId: "minecraft:my-pack-1a2b3c4d", origin: "native" } as unknown as MinecraftInstance;
const automatic: MinecraftRuntimeSettings = { javaPath: null, minMemoryMb: null, maxMemoryMb: null, jvmArguments: [], window: null };

test("a new instance needs a name, a version and a complete loader choice", async () => {
  assert.equal(instanceDraftProblem(draft), null);
  assert.equal(instanceDraftProblem({ ...draft, loader: "vanilla", loaderVersion: "" }), null);
  assert.match(instanceDraftProblem({ ...draft, name: "  " })!, /name/);
  assert.match(instanceDraftProblem({ ...draft, minecraftVersion: "" })!, /Minecraft version/);
  assert.match(instanceDraftProblem({ ...draft, loaderVersion: " " })!, /NeoForge version/);

  const { transport, calls } = createFakeTransport({ handlers: { create_minecraft_instance: () => created } });
  assert.equal(await createMinecraftInstance(transport, draft), created);
  // A version typed before switching back to vanilla is not sent.
  await createMinecraftInstance(transport, { ...draft, loader: "vanilla" });
  assert.deepEqual(calls.map((call) => call.args), [
    { name: "My pack", minecraftVersion: "1.21.1", loader: "neoforge", loaderVersion: "21.1.231" },
    { name: "My pack", minecraftVersion: "1.21.1", loader: "vanilla", loaderVersion: "" },
  ]);
  await assert.rejects(createMinecraftInstance(transport, { ...draft, name: "" }), /name/);
  assert.equal(calls.length, 2);
});

test("an instance is edited with its own loader, and an unconfirmed one must be chosen", () => {
  const saved = { name: "My pack", minecraftVersion: "1.21.1", loader: "NeoForge", loaderId: "neoforge", loaderVersion: "21.1.231" } as MinecraftInstance;
  assert.equal(instanceDraft(saved).loader, "neoforge");
  const unconfirmed = instanceDraft({ ...saved, loader: "Unconfirmed", loaderId: "", loaderVersion: "" });
  assert.match(instanceDraftProblem(unconfirmed)!, /mod loader/);
});

test("editing an instance sends its identity with the complete new metadata", async () => {
  const { transport, calls } = createFakeTransport({ handlers: { update_minecraft_instance: () => created } });
  await updateMinecraftInstance(transport, "minecraft:my-pack-1a2b3c4d", { ...draft, loader: "vanilla" });
  assert.deepEqual(calls, [
    {
      command: "update_minecraft_instance",
      args: { gameId: "minecraft:my-pack-1a2b3c4d", name: "My pack", minecraftVersion: "1.21.1", loader: "vanilla", loaderVersion: "" },
    },
  ]);
});

test("version pickers show releases, optional snapshots, and always the current version", async () => {
  const { transport, calls } = createFakeTransport({
    handlers: {
      minecraft_versions: () => ({
        versions: [
          { id: "24w33a", kind: "snapshot" },
          { id: "1.21.1", kind: "release" },
          { id: "b1.7.3", kind: "old_beta" },
        ],
        refreshError: "",
      }),
      minecraft_loader_versions: ({ loader }) =>
        loader === "fabric" ? { available: true, versions: [{ version: "0.17.0", stable: true }] } : { available: false, versions: [] },
    },
  });
  const { versions } = await loadMinecraftVersions(transport);
  assert.deepEqual(selectableVersions(versions, false), ["1.21.1"]);
  assert.deepEqual(selectableVersions(versions, true), ["24w33a", "1.21.1", "b1.7.3"]);
  assert.deepEqual(selectableVersions(versions, false, "b1.7.3"), ["b1.7.3", "1.21.1"]);
  assert.deepEqual(selectableVersions([], false, "1.20"), ["1.20"]);

  assert.deepEqual(await loadLoaderVersions(transport, "fabric", "1.21.1"), [{ version: "0.17.0", stable: true }]);
  assert.equal(await loadLoaderVersions(transport, "forge", "1.21.1"), null);
  const before = calls.length;
  // Nothing to look up without a loader or a Minecraft version.
  assert.equal(await loadLoaderVersions(transport, "vanilla", "1.21.1"), null);
  assert.equal(await loadLoaderVersions(transport, "fabric", ""), null);
  assert.equal(calls.length, before);
});

test("JVM arguments round-trip through the text field, including spaces and quotes", () => {
  assert.deepEqual(parseJvmArguments('  -XX:+UseG1GC\n-Dname="a value"  \'-Dq=it is\' -Dp=C:\\x '), [
    "-XX:+UseG1GC",
    "-Dname=a value",
    "-Dq=it is",
    "-Dp=C:\\x",
  ]);
  assert.deepEqual(parseJvmArguments(""), []);
  assert.throws(() => parseJvmArguments('-Dname="open'), /quote/);
  for (const list of [["-XX:+UseG1GC", "--add-opens", "java.base/x=ALL"], ["-Da=b c", "-Dq=\"x\" 'y'", "-Dtab=a\tb", "-Dback=\\"], ['-Djson={"a":1}']]) {
    assert.deepEqual(parseJvmArguments(formatJvmArguments(list)), list);
  }
});

test("runtime settings convert to and from the form and stay automatic when untouched", () => {
  assert.deepEqual(runtimeSettingsFrom(runtimeDraft(automatic)), automatic);
  const custom: MinecraftRuntimeSettings = {
    javaPath: "/opt/java/bin/java",
    minMemoryMb: 1024,
    maxMemoryMb: 6000,
    jvmArguments: ["-Da=b c"],
    window: { width: 1280, height: 720 },
  };
  assert.deepEqual(runtimeSettingsFrom(runtimeDraft(custom)), custom);
  const form = runtimeDraft(custom);
  assert.throws(() => runtimeSettingsFrom({ ...form, minMemoryMb: 8192 }), /Minimum memory/);
  assert.throws(() => runtimeSettingsFrom({ ...form, height: "" }), /width and height/);
  assert.throws(() => runtimeSettingsFrom({ ...form, width: "12.5" }), /width and height/);
  assert.throws(() => runtimeSettingsFrom({ ...form, javaPath: "java" }), /absolute/);
  assert.equal(runtimeSettingsFrom({ ...form, width: " ", height: "" }).window, null);
});

test("memory sliders follow installed memory without hiding a saved value", () => {
  assert.deepEqual(memoryRange(16_000, null), { min: 512, max: 15_872, step: 256 });
  assert.equal(memoryRange(null, null).max, 16_384);
  assert.equal(memoryRange(4_000, 8_192).max, 8_192);
  assert.equal(memoryRange(16_000, 300).min, 256);
});

test("saving runtime settings names the instance and its external folder", async () => {
  const { transport, calls } = createFakeTransport({ handlers: { set_minecraft_runtime_settings: () => undefined } });
  await saveRuntimeSettings(transport, { gameId: "prism:pack", instancesDirectory: "/prism/instances" }, automatic);
  assert.deepEqual(calls, [
    {
      command: "set_minecraft_runtime_settings",
      args: { gameId: "prism:pack", instancesDirectory: "/prism/instances", settings: automatic },
    },
  ]);
});

test("Java is described by who chooses it", () => {
  const instance = (javaOverride = "") => ({ javaOverride });
  assert.equal(javaLabel(instance()), "Automatic");
  assert.equal(javaLabel(instance(), "direct"), "Automatic");
  assert.equal(javaLabel(instance(), "prism"), "Managed by Prism");
  assert.equal(javaLabel(instance("/opt/java"), "prism"), "/opt/java");
});
