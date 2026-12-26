import { watchOperation, type OperationCallbacks } from "./operations.ts";
import type { DesktopTransport, JavaResolution, JavaRuntime, JavaSnapshot, OperationSummary } from "./transport.ts";

// The Java versions Minecraft releases declare, oldest first.
export const minecraftJavaMajors = [8, 17, 21, 25];

/** Downloads one managed runtime. Several may run at once, so the single
 * pending-operation slot is not used: java_runtimes lists running downloads. */
export async function downloadJavaRuntime(
  transport: DesktopTransport,
  major: number,
  callbacks: OperationCallbacks = {},
): Promise<OperationSummary> {
  const started = await transport.invoke("download_java_runtime", { major });
  return (await watchOperation(transport, started, callbacks)) ?? started;
}

/** Versions without a managed runtime. A system one may still disappear. */
export function downloadableJavaMajors(snapshot: JavaSnapshot): number[] {
  return minecraftJavaMajors.filter(
    (major) => !snapshot.runtimes.some((runtime) => runtime.source === "managed" && runtime.major === major),
  );
}

export function javaRuntimeLabel(runtime: JavaRuntime): string {
  const source = runtime.source === "managed" ? "Managed by LGMod" : "System";
  return [`Java ${runtime.major}`, runtime.version, runtime.vendor, source, runtime.headless ? "headless" : ""]
    .filter(Boolean)
    .join(" · ");
}

/** Options for an instance's Java. An empty value selects automatically, and a
 * saved path that is no longer detected stays selectable. */
export function javaChoices(runtimes: JavaRuntime[], selected: string): { value: string; label: string }[] {
  const choices = [
    { value: "", label: "Automatic" },
    ...runtimes.map((runtime) => ({ value: runtime.executable, label: javaRuntimeLabel(runtime) })),
  ];
  if (!choices.some((choice) => choice.value === selected)) choices.push({ value: selected, label: selected });
  return choices;
}

export function javaResolutionLabel(resolution: JavaResolution): string {
  return resolution.runtime
    ? `Needs Java ${resolution.requiredMajor} · Uses ${javaRuntimeLabel(resolution.runtime)}`
    : `Needs Java ${resolution.requiredMajor} · Not installed yet`;
}
