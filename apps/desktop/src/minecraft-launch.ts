import { watchOperation, type OperationCallbacks } from "./operations.ts";
import type { Workspace } from "./minecraft.ts";
import type { DesktopTransport, GameId, MinecraftSession, OperationSummary } from "./transport.ts";

/** Starts an instance LGMod launches itself. Missing files are downloaded
 * first, so this can take a while. Null when the user decided against it. */
export async function launchMinecraft(
  transport: DesktopTransport,
  workspace: Workspace,
  callbacks: OperationCallbacks = {},
): Promise<OperationSummary | null> {
  let started = await transport.invoke("start_minecraft_launch", { ...workspace, offline: false });
  if (!started.operation) {
    // Playing offline is the user's choice; LGMod never falls back to it.
    const agreed = await transport.dialogs.confirm(
      `${started.offlineReason}\n\nPlay offline instead? Servers and Realms that check your account will not let you join.`,
      { title: "Play offline?", kind: "warning", okLabel: "Play offline", cancelLabel: "Cancel" },
    );
    if (!agreed) return null;
    started = await transport.invoke("start_minecraft_launch", { ...workspace, offline: true });
  }
  if (!started.operation) throw new Error(started.offlineReason);
  return (await watchOperation(transport, started.operation, callbacks)) ?? started.operation;
}

/** Follows a launch that was started before this window was opened. */
export async function resumeMinecraftLaunch(
  transport: DesktopTransport,
  operationId: string,
  callbacks: OperationCallbacks = {},
): Promise<OperationSummary | null> {
  return watchOperation(transport, await transport.invoke("operation_status", { operationId }), callbacks);
}

export function launchProgress(operation: OperationSummary): number | null {
  return operation.totalUnits > 0 ? Math.floor((operation.completedUnits * 100) / operation.totalUnits) : null;
}

/** `earlier` means that the beginning is missing. */
export type MinecraftLog = { sessionId: string; text: string; end: number; earlier: boolean };
// Characters shown at once; the log file itself holds more.
export const minecraftLogLimit = 400_000;

/** Reads everything new. Returns `current` itself when there is nothing. */
export async function followMinecraftLog(
  transport: DesktopTransport,
  gameId: GameId,
  sessionId: string,
  current: MinecraftLog | null,
): Promise<MinecraftLog> {
  let log = current?.sessionId === sessionId ? current : null;
  // A game that prints without pause must not keep this from returning.
  for (let round = 0; round < 32; round++) {
    const excerpt = await transport.invoke("minecraft_log", { gameId, sessionId, position: log?.end ?? null });
    if (log && excerpt.end === log.end) return log;
    let text = (log?.text ?? "") + excerpt.text;
    let earlier = log ? log.earlier || excerpt.start > log.end : excerpt.start > 0;
    if (text.length > minecraftLogLimit) {
      const cut = text.length - minecraftLogLimit;
      // A cut right after a line break already starts a line.
      const line = text.indexOf("\n", cut - 1);
      text = text.slice(line < 0 ? cut : line + 1);
      earlier = true;
    }
    log = { sessionId, text, end: excerpt.end, earlier };
  }
  return log!;
}

export function sessionResult(session: MinecraftSession): string {
  if (!["finished", "failed"].includes(session.state)) return "Still running";
  if (session.exitCode != null) return `Exit code ${session.exitCode}`;
  if (session.exitSignal != null) return `Ended by signal ${session.exitSignal}`;
  return "Not known";
}
