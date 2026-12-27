import { useCallback, useEffect, useRef, useState } from "react";
import { addManualDownloads, manualDownloadLabel, openManualDownload } from "./minecraft-import.ts";
import type { DesktopTransport, GameId, MinecraftWorkspaceSnapshot } from "./transport.ts";

/** Files of an imported modpack that only the user can download. */
export function MinecraftDownloads({ snapshot, gameId, instancesDirectory, locked, transport, onSkip, onChanged }: {
  snapshot: MinecraftWorkspaceSnapshot; gameId: GameId; instancesDirectory: string; locked: boolean; transport: DesktopTransport;
  onSkip: (downloadId: string) => void; onChanged: () => Promise<unknown>;
}) {
  const downloads = snapshot.manualDownloads ?? [], links = snapshot.manualLinks ?? [];
  const [adding, setAdding] = useState(false);
  const [notice, setNotice] = useState("");
  const [problems, setProblems] = useState<string[]>([]);
  const working = useRef(false);
  const add = useCallback(async (paths: string[], downloadId = "") => {
    if (!paths.length || working.current || locked) return;
    working.current = true;
    setAdding(true); setNotice(""); setProblems([]);
    const result = await addManualDownloads(transport, { gameId, instancesDirectory }, paths, downloadId);
    await onChanged();
    working.current = false;
    setAdding(false); setProblems(result.problems);
    if (result.added) setNotice(`Added ${result.added} ${result.added === 1 ? "file" : "files"}.`);
  }, [gameId, instancesDirectory, locked, onChanged, transport]);
  useEffect(() => transport.onFilesDropped(paths => void add(paths)), [add, transport]);
  const failed = (failure: unknown) => setProblems([String(failure)]);
  const choose = async (downloadId = "") => {
    try {
      const chosen = await transport.dialogs.open({ multiple: !downloadId, directory: false, title: "Choose downloaded files", filters: [{ name: "Mods and packs", extensions: ["jar", "zip"] }] });
      if (chosen) await add(Array.isArray(chosen) ? chosen : [chosen], downloadId);
    } catch (failure) { failed(failure); }
  };
  if (!downloads.length) return notice ? <div className="mc-source-notice" role="status"><span>{notice} The modpack is complete.</span><button className="button icon small ghost" aria-label="Dismiss" onClick={() => setNotice("")}>×</button></div> : null;
  const disabled = locked || adding, unnamed = downloads.some(download => !download.sha1);
  const required = downloads.filter(download => download.required).length;
  return <section className="mc-downloads" aria-label="Missing modpack files">
    <header><strong>{downloads.length} {downloads.length === 1 ? "file is" : "files are"} missing from this modpack</strong><button className="button small primary" disabled={disabled} onClick={() => void choose()}>{adding ? "Adding…" : "Add downloaded files…"}</button></header>
    <p className="muted">LGMod may not download these for you. Open each page, download the file, then drop it here or choose it.{unnamed && " Where the modpack does not say which file it means, use “Choose file…” beside its entry; such files are marked as unverified."}{required > 0 && ` You can play once the ${required} required ${required === 1 ? "file is" : "files are"} added or skipped.`}</p>
    {notice && <p role="status">{notice}</p>}
    {problems.map(problem => <p className="error-text" role="alert" key={problem}>{problem}</p>)}
    <ul>{downloads.map(download => {
      const label = manualDownloadLabel(download);
      return <li key={download.id}><span><strong>{label}</strong><small>{download.required ? "" : "Optional · "}{download.reason}</small></span>
        <button className="button small" aria-label={`Open the page of ${label}`} onClick={() => void openManualDownload(transport, { gameId, instancesDirectory }, { downloadId: download.id }).catch(failed)}>Open page</button>
        <button className="button small" aria-label={`Choose the file for ${label}`} disabled={disabled} onClick={() => void choose(download.id)}>Choose file…</button>
        <button className="button small ghost" aria-label={`Skip ${label}`} disabled={disabled} onClick={() => onSkip(download.id)}>Skip</button>
      </li>;
    })}</ul>
    {unnamed && !!links.length && <details><summary>All projects this modpack names</summary><ul>{links.map((link, index) => <li key={index}><button className="mod-name nexus-link" onClick={() => void openManualDownload(transport, { gameId, instancesDirectory }, { link: index }).catch(failed)}>{link.name}</button></li>)}</ul></details>}
  </section>;
}
