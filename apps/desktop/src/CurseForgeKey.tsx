import { useEffect, useState } from "react";
import { Help } from "./Help";
import { curseForgeKeyLabel, saveCurseForgeKey } from "./minecraft-import.ts";
import type { CurseForgeKeyStatus, DesktopTransport } from "./transport.ts";

/** Settings card. The saved key is never shown again. */
export function CurseForgeKeyCard({ transport }: { transport: DesktopTransport }) {
  const [status, setStatus] = useState<CurseForgeKeyStatus | null>(null);
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  useEffect(() => {
    let current = true;
    transport.invoke("curse_forge_key").then(next => { if (current) setStatus(next); }, failure => { if (current) setError(String(failure)); });
    return () => { current = false; };
  }, [transport]);
  const save = async (value: string) => {
    setBusy(true); setError("");
    try {
      const next = await saveCurseForgeKey(transport, value);
      if (next) { setStatus(next); setKey(""); }
    } catch (failure) { setError(String(failure)); }
    finally { setBusy(false); }
  };
  const fixed = status?.storage === "environment";
  return <section className="card"><div className="card-head"><strong>CurseForge API key</strong></div>
    <Help about="Why a key is needed">CurseForge modpacks only name their files by number. With your own API key, from console.curseforge.com, LGMod can look them up and download what their authors allow. It is sent to CurseForge and nowhere else.</Help>
    {status && <p role="status">{curseForgeKeyLabel(status)}</p>}
    {status && !fixed && <form className="field-row" onSubmit={event => { event.preventDefault(); if (key.trim() && !busy) void save(key); }}>
      <input type="password" autoComplete="off" spellCheck={false} aria-label="CurseForge API key" placeholder={status.storage ? "Enter a new key" : "Enter your key"} value={key} disabled={busy} onChange={event => setKey(event.target.value)} />
      <button className="button" type="submit" disabled={busy || !key.trim()}>Save key</button>
      {status.storage && <button className="button ghost" type="button" disabled={busy} onClick={() => void save("")}>Remove key</button>}
    </form>}
    {error && <p className="error-text" role="alert">{error}</p>}
  </section>;
}
