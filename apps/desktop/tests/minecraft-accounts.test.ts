import assert from "node:assert/strict";
import test from "node:test";
import { accountNote, signInToMinecraft, signOutOfMinecraft } from "../src/minecraft-accounts.ts";
import type { MinecraftAccount, MinecraftSignIn } from "../src/transport.ts";
import { createFakeTransport } from "./fake-transport.ts";

const signIn = (state: MinecraftSignIn["state"], detail = ""): MinecraftSignIn => ({
  id: "attempt", state, detail, userCode: "FJC3DDDD", verificationUri: "https://www.microsoft.com/link", expiresAt: 100,
});
const steve: MinecraftAccount = {
  id: "account", profileId: "986dec87b7ec47ff89ff033fdb95c4b5", username: "Steve", active: true, ownershipVerifiedAt: 1, storage: "keyring",
};

test("a sign-in is followed until it ends, showing every step", async () => {
  const states = [signIn("waiting"), signIn("verifying"), signIn("succeeded")];
  const { transport, sleeps } = createFakeTransport({
    handlers: { start_minecraft_sign_in: () => signIn("waiting"), minecraft_sign_in: () => states.shift()! },
  });
  const shown: string[] = [];
  const result = await signInToMinecraft(transport, false, step => { shown.push(step.state); return true; });
  assert.equal(result.state, "succeeded");
  assert.deepEqual(shown, ["waiting", "waiting", "verifying", "succeeded"]);
  assert.deepEqual(sleeps, [1000, 1000, 1000]);
});

test("missing keyring stops at the question, and files are only allowed when asked", async () => {
  const { transport, calls } = createFakeTransport({
    handlers: {
      start_minecraft_sign_in: ({ allowFileStorage }) =>
        allowFileStorage ? signIn("succeeded") : { ...signIn("storage_confirmation_required", "No keyring."), id: "" },
    },
  });
  const asked = await signInToMinecraft(transport, false, () => true);
  assert.equal(asked.state, "storage_confirmation_required");
  const confirmed = await signInToMinecraft(transport, true, () => true);
  assert.equal(confirmed.state, "succeeded");
  assert.deepEqual(calls.map(call => call.args), [{ allowFileStorage: false }, { allowFileStorage: true }]);
});

test("closing the dialog cancels the sign-in, even while the code is still loading", async () => {
  const { transport, calls } = createFakeTransport({
    handlers: { start_minecraft_sign_in: () => signIn("waiting"), cancel_minecraft_sign_in: () => signIn("cancelled") },
  });
  const result = await signInToMinecraft(transport, false, () => false);
  assert.equal(result.state, "cancelled");
  assert.deepEqual(calls.at(-1), { command: "cancel_minecraft_sign_in", args: { signInId: "attempt" } });
});

test("signing out asks first", async () => {
  let answer = false;
  const { transport, calls } = createFakeTransport({
    handlers: { remove_minecraft_account: () => ({ accounts: [], clientId: "", clientIdSource: "none", clientIdProblem: "" }) },
    dialogs: { confirm: async message => { assert.match(message, /Steve/); return answer; } },
  });
  assert.equal(await signOutOfMinecraft(transport, steve), null);
  assert.equal(calls.length, 0);
  answer = true;
  assert.deepEqual((await signOutOfMinecraft(transport, steve))?.accounts, []);
  assert.deepEqual(calls[0].args, { accountId: "account" });
});

test("accounts say when offline play is blocked and when tokens are unencrypted", () => {
  assert.equal(accountNote(steve), "Can play online and offline");
  assert.match(accountNote({ ...steve, ownershipVerifiedAt: 0 }), /not verified/);
  assert.match(accountNote({ ...steve, storage: "file" }), /unencrypted file/);
});
