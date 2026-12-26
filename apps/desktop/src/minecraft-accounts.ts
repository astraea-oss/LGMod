import type { DesktopTransport, MinecraftAccount, MinecraftAccounts, MinecraftSignIn } from "./transport.ts";

export function signInRunning(signIn: MinecraftSignIn): boolean {
  return signIn.state === "waiting" || signIn.state === "verifying" || signIn.state === "saving";
}

/**
 * Follows one sign-in to its end. `show` returns false once nobody is looking
 * any more, which cancels the sign-in.
 */
export async function signInToMinecraft(
  transport: DesktopTransport,
  allowFileStorage: boolean,
  show: (signIn: MinecraftSignIn) => boolean,
): Promise<MinecraftSignIn> {
  let current = await transport.invoke("start_minecraft_sign_in", { allowFileStorage });
  while (show(current)) {
    if (!signInRunning(current)) return current;
    await transport.sleep(1000);
    current = await transport.invoke("minecraft_sign_in", { signInId: current.id });
  }
  return signInRunning(current) ? transport.invoke("cancel_minecraft_sign_in", { signInId: current.id }) : current;
}

/** Null when the user keeps the account. */
export async function signOutOfMinecraft(
  transport: DesktopTransport,
  account: MinecraftAccount,
): Promise<MinecraftAccounts | null> {
  const confirmed = await transport.dialogs.confirm(
    `Sign out of ${account.username}? Its saved sign-in is deleted from this computer. Worlds and instances are not affected.`,
    { title: "Sign out", kind: "warning", okLabel: "Sign out", cancelLabel: "Cancel" },
  );
  return confirmed ? transport.invoke("remove_minecraft_account", { accountId: account.id }) : null;
}

export function accountNote(account: MinecraftAccount): string {
  const play = account.ownershipVerifiedAt > 0
    ? "Can play online and offline"
    : "Ownership is not verified, so offline play is blocked";
  return account.storage === "file" ? `${play} · Sign-in stored in an unencrypted file` : play;
}
