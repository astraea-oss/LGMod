import type { DesktopCommandMap, DesktopTransport, OperationSummary } from "./transport.ts";

export const pendingOperationKey = "lgmod.pendingOperation";
export const defaultPollIntervalMs = 300;

export type OperationStartCommand =
  | "start_import"
  | "prepare_mods"
  | "identify_nexus_sources"
  | "check_nexus_updates";

export type OperationCallbacks = {
  onUpdate?: (operation: OperationSummary) => void;
  isStopped?: () => boolean;
  pollIntervalMs?: number;
};

export function isOperationActive(operation: OperationSummary | null | undefined): boolean {
  return operation?.state === "queued" || operation?.state === "running";
}

export function hasPendingOperation(storage: DesktopTransport["storage"]): boolean {
  return Boolean(storage.getItem(pendingOperationKey));
}

/** Polls until the operation ends; null when the caller stopped first. */
export async function watchOperation(
  transport: DesktopTransport,
  initial: OperationSummary,
  { onUpdate, isStopped = () => false, pollIntervalMs = defaultPollIntervalMs }: OperationCallbacks = {},
): Promise<OperationSummary | null> {
  if (isStopped()) return null;
  let current = initial;
  onUpdate?.(current);
  while (!isStopped() && isOperationActive(current)) {
    await transport.sleep(pollIntervalMs);
    if (isStopped()) return null;
    current = await transport.invoke("operation_status", { operationId: current.id });
    if (isStopped()) return null;
    onUpdate?.(current);
  }
  return isStopped() ? null : current;
}

async function pollUntilTerminal(
  transport: DesktopTransport,
  initial: OperationSummary,
  callbacks: OperationCallbacks = {},
): Promise<OperationSummary | null> {
  const final = await watchOperation(transport, initial, callbacks);
  if (final) transport.storage.removeItem(pendingOperationKey);
  return final;
}

export async function runOperation<K extends OperationStartCommand>(
  transport: DesktopTransport,
  command: K,
  args: DesktopCommandMap[K]["args"],
  callbacks: OperationCallbacks = {},
): Promise<OperationSummary> {
  const started = await (
    transport.invoke as (command: K, args: DesktopCommandMap[K]["args"]) => Promise<OperationSummary>
  )(command, args);
  transport.storage.setItem(pendingOperationKey, started.id);
  const final = await pollUntilTerminal(transport, started, callbacks);
  return final ?? started;
}

export async function resumePendingOperation(
  transport: DesktopTransport,
  callbacks: OperationCallbacks = {},
): Promise<OperationSummary | null> {
  const operationId = transport.storage.getItem(pendingOperationKey);
  if (!operationId) return null;
  const current = await transport.invoke("operation_status", { operationId });
  return pollUntilTerminal(transport, current, callbacks);
}

export function cancelOperation(
  transport: DesktopTransport,
  operationId: string,
): Promise<OperationSummary> {
  return transport.invoke("cancel_operation", { operationId });
}

export function assertOperationSucceeded(operation: OperationSummary, label = "Operation"): void {
  if (operation.state !== "succeeded") {
    throw new Error(operation.error || operation.message || `${label} ${operation.state}`);
  }
}

export function assertOperationNotFailed(operation: OperationSummary): void {
  if (operation.state === "failed") {
    throw new Error(operation.error || operation.message || "Operation failed");
  }
}
