import test from "node:test";
import assert from "node:assert/strict";
import { downloadJavaRuntime, downloadableJavaMajors, javaChoices, javaResolutionLabel, javaRuntimeLabel } from "../src/java-runtimes.ts";
import { pendingOperationKey } from "../src/operations.ts";
import type { JavaRuntime, OperationSummary } from "../src/transport.ts";
import { createFakeTransport } from "./fake-transport.ts";

const java = (overrides: Partial<JavaRuntime> = {}): JavaRuntime => ({
  source: "system",
  executable: "/usr/lib/jvm/java-21/bin/java",
  major: 21,
  version: "21.0.13.1",
  vendor: "Eclipse Adoptium",
  architecture: "x86_64",
  headless: false,
  ...overrides,
});

const operation = (state: string, overrides: Partial<OperationSummary> = {}): OperationSummary => ({
  id: "java-op", kind: "java_runtime", state, completedUnits: 0, totalUnits: 0,
  message: "", error: "", resultId: "", cancelRequested: false, ...overrides,
});

test("a Java download reports progress and leaves another pending operation alone", async () => {
  const states = [operation("running", { completedUnits: 5, totalUnits: 10 }), operation("succeeded", { resultId: "21-21.0.13.1+2" })];
  const { transport, calls, store } = createFakeTransport({
    storage: { [pendingOperationKey]: "an-import" },
    handlers: { download_java_runtime: () => operation("queued"), operation_status: () => states.shift()! },
  });
  const seen: string[] = [];
  const final = await downloadJavaRuntime(transport, 21, { onUpdate: (current) => seen.push(current.state) });
  assert.equal(final.resultId, "21-21.0.13.1+2");
  assert.deepEqual(seen, ["queued", "running", "succeeded"]);
  assert.deepEqual(calls[0], { command: "download_java_runtime", args: { major: 21 } });
  assert.equal(store.get(pendingOperationKey), "an-import");
});

test("only versions without a managed runtime are offered for download", () => {
  const snapshot = { architecture: "x86_64", downloads: [], runtimes: [java({ source: "managed" }), java({ major: 17 })] };
  assert.deepEqual(downloadableJavaMajors(snapshot), [8, 17, 25]);
});

test("Java choices start with automatic and keep a saved path that is not detected", () => {
  assert.deepEqual(javaChoices([java()], ""), [
    { value: "", label: "Automatic" },
    { value: "/usr/lib/jvm/java-21/bin/java", label: "Java 21 · 21.0.13.1 · Eclipse Adoptium · System" },
  ]);
  assert.deepEqual(javaChoices([java()], "/opt/mine/java").at(-1), { value: "/opt/mine/java", label: "/opt/mine/java" });
  assert.equal(javaChoices([java()], java().executable).length, 2);
});

test("runtime and resolution labels omit unknown details and name what is missing", () => {
  assert.equal(
    javaRuntimeLabel(java({ source: "managed", vendor: "", headless: true })),
    "Java 21 · 21.0.13.1 · Managed by LGMod · headless",
  );
  assert.equal(
    javaResolutionLabel({ requiredMajor: 17, selection: "download", runtime: null, warnings: [] }),
    "Needs Java 17 · Not installed yet",
  );
});
