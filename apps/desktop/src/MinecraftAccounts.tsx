import {useCallback,useEffect,useRef,useState} from "react";
import {createPortal} from "react-dom";
import {accountNote,signInRunning,signInToMinecraft,signOutOfMinecraft} from "./minecraft-accounts.ts";
import type {DesktopTransport,MinecraftAccounts as Accounts,MinecraftSignIn} from "./transport.ts";

/** Toolbar button that shows the active account and opens the account dialog. */
export function MinecraftAccountButton({transport}: {transport: DesktopTransport}) {
  const [accounts, setAccounts] = useState<Accounts | null>(null);
  const [error, setError] = useState("");
  const [open, setOpen] = useState(false);
  const load = useCallback(() => {
    setError("");
    transport.invoke("minecraft_accounts").then(setAccounts, failure => setError(String(failure)));
  }, [transport]);
  useEffect(load, [load]);
  const active = accounts?.accounts.find(account => account.active);
  return <>
    <button className="button" onClick={() => { load(); setOpen(true); }} data-tooltip="Minecraft accounts">{active?.username ?? (accounts ? "Sign in" : "Accounts")}</button>
    {open && <AccountDialog accounts={accounts} loadError={error} onChange={value => { setAccounts(value); setError(""); }} onClose={() => setOpen(false)} transport={transport} />}
  </>;
}

function AccountDialog({accounts, loadError, onChange, onClose, transport}: {
  accounts: Accounts | null; loadError: string; onChange: (accounts: Accounts) => void; onClose: () => void; transport: DesktopTransport;
}) {
  const [signIn, setSignIn] = useState<MinecraftSignIn | null>(null);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");
  const [clientId, setClientId] = useState<string | null>(null);
  const dialog = useRef<HTMLElement>(null);
  // Each sign-in belongs to one number; closing or cancelling moves past it.
  const attempt = useRef(0);
  const close = useRef(onClose);
  close.current = onClose;

  useEffect(() => {
    const opener = document.activeElement;
    dialog.current?.focus({preventScroll: true});
    const keyboard = (event: KeyboardEvent) => {
      if (event.key === "Escape") { event.preventDefault(); close.current(); }
      if (event.key !== "Tab" || !dialog.current) return;
      const items = Array.from(dialog.current.querySelectorAll<HTMLElement>("button:not(:disabled),input:not(:disabled),summary"));
      const first = items[0], last = items.at(-1);
      const focused = document.activeElement;
      if (!dialog.current.contains(focused) || focused === (event.shiftKey ? first : last) || (event.shiftKey && focused === dialog.current)) {
        event.preventDefault(); (event.shiftKey ? last : first)?.focus();
      }
    };
    document.addEventListener("keydown", keyboard);
    return () => {
      attempt.current++;
      document.removeEventListener("keydown", keyboard);
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({preventScroll: true});
    };
  }, []);

  const run = async (label: string, action: () => Promise<Accounts | null>, done = "") => {
    setBusy(label); setError(""); setNotice("");
    try {
      const value = await action();
      if (value) { onChange(value); setNotice(done); }
      return value !== null;
    } catch (failure) { setError(String(failure)); return false; }
    finally { setBusy(""); }
  };

  const start = async (allowFileStorage: boolean) => {
    const mine = ++attempt.current;
    const watching = () => attempt.current === mine;
    setBusy("sign-in"); setError(""); setNotice(""); setSignIn(null);
    try {
      const result = await signInToMinecraft(transport, allowFileStorage, step => { if (watching()) setSignIn(step); return watching(); });
      if (result.state === "succeeded") onChange(await transport.invoke("minecraft_accounts"));
      if (!watching() || result.state === "storage_confirmation_required") return;
      setSignIn(null);
      if (result.state === "failed") setError(result.detail);
      if (result.state === "succeeded") setNotice("Signed in.");
    } catch (failure) { if (watching()) { setSignIn(null); setError(String(failure)); } }
    finally { if (watching()) setBusy(""); }
  };
  const stop = () => { attempt.current++; setSignIn(null); setBusy(""); };
  const copy = (code: string) => transport.clipboard.writeText(code).then(() => setNotice("Code copied."), () => setError("Automatic copy is unavailable. Select the code and copy it manually."));
  const openPage = (id: string) => transport.invoke("open_minecraft_sign_in_page", {signInId: id}).catch(failure => setError(String(failure)));

  const locked = busy !== "";
  const problem = accounts?.clientIdProblem ?? "";
  return createPortal(<div className="modal-backdrop" onMouseDown={event => { if (event.target === event.currentTarget) onClose(); }}>
    <section ref={dialog} tabIndex={-1} className="dialog mc-accounts" role="dialog" aria-modal="true" aria-labelledby="mc-accounts-title" aria-busy={locked}>
      <h2 id="mc-accounts-title">Minecraft accounts</h2>
      {(error || loadError) && <p className="error-text" role="alert">{error || loadError}</p>}
      {signIn?.state === "storage_confirmation_required" ? <>
        <p><strong>{signIn.detail}</strong></p>
        <p>LGMod can keep your sign-in in a file instead. The file is not encrypted: any program running as your user could read it and use your account. Setting up GNOME Keyring or KWallet is safer.</p>
        <footer className="drawer-foot"><span className="spacer" /><button className="button ghost" onClick={stop}>Cancel</button><button className="button danger" onClick={() => void start(true)}>Store in an unencrypted file</button></footer>
      </> : signIn && signInRunning(signIn) ? <>
        {signIn.state === "waiting" ? <>
          <p>Open the Microsoft page, enter this code and approve the sign-in.</p>
          <div className="mc-code"><code>{signIn.userCode}</code><button className="button" onClick={() => void copy(signIn.userCode)}>Copy code</button><button className="button primary" onClick={() => void openPage(signIn.id)}>Open Microsoft page</button></div>
          <p className="muted">{signIn.verificationUri} · code valid until {new Date(signIn.expiresAt * 1000).toLocaleTimeString([], {hour: "2-digit", minute: "2-digit"})}</p>
        </> : null}
        <p role="status">{notice || (signIn.state === "waiting" ? "Waiting for your approval…" : "Checking that this account owns Minecraft…")}</p>
        <footer className="drawer-foot"><span className="spacer" /><button className="button ghost" onClick={stop}>Cancel</button></footer>
      </> : <>
        {accounts?.accounts.length ? <ul className="mc-account-list">{accounts.accounts.map(account => <li key={account.id}>
          <span><strong>{account.username}</strong><small className="muted">{accountNote(account)}</small></span>
          {account.active ? <span className="ok-text">Active</span> : <button className="button small" disabled={locked} aria-label={`Use ${account.username}`} onClick={() => void run("switch", () => transport.invoke("set_active_minecraft_account", {accountId: account.id}))}>Use</button>}
          <button className="button small ghost" disabled={locked} aria-label={`Check ${account.username} online`} onClick={() => void run(account.id, async () => {
            // A failed check can itself change the account, so read it either way.
            try { await transport.invoke("check_minecraft_account", {accountId: account.id}); }
            catch (failure) { onChange(await transport.invoke("minecraft_accounts")); throw failure; }
            return transport.invoke("minecraft_accounts");
          }, `${account.username} is ready to play.`)}>{busy === account.id ? "Checking…" : "Check"}</button>
          <button className="button small ghost" disabled={locked} aria-label={`Sign out of ${account.username}`} onClick={() => void run("sign-out", () => signOutOfMinecraft(transport, account), `Signed out of ${account.username}.`)}>Sign out</button>
        </li>)}</ul> : accounts && <p className="muted">No account is signed in.</p>}
        {notice && <p role="status">{notice}</p>}
        {problem && <p>{problem}</p>}
        {accounts && <details className="mc-client-id"><summary>Microsoft client ID</summary>
          {accounts.clientIdSource === "environment" ? <p className="muted">{accounts.clientId} is set by LGMOD_MSA_CLIENT_ID.</p>
            : <form onSubmit={event => { event.preventDefault(); void run("client", () => transport.invoke("set_minecraft_client_id", {clientId: clientId ?? accounts.clientId}), "Client ID saved.").then(saved => { if (saved) setClientId(null); }); }}>
              <label className="field"><span>Application (client) ID</span><input value={clientId ?? accounts.clientId} spellCheck={false} placeholder="00000000-0000-0000-0000-000000000000" onChange={event => setClientId(event.target.value)} /></label>
              <button className="button small" disabled={locked || clientId === null}>Save</button>
            </form>}
        </details>}
        <footer className="drawer-foot"><span className="spacer" /><button className="button ghost" onClick={onClose}>Close</button><button className="button primary" disabled={locked || !accounts || problem !== ""} onClick={() => void start(false)}>{busy === "sign-in" ? "Getting a code…" : accounts?.accounts.length ? "Add account" : "Sign in"}</button></footer>
      </>}
    </section>
  </div>, document.body);
}
