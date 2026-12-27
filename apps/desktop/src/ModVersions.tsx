import {useEffect, useId, useRef, useState} from "react";
import {createPortal} from "react-dom";
import {confidenceLabel, fileChangeSummary, mergeTargets, versionTitle} from "./library.ts";
import type {DuplicateMod, ModMatch, ModVersion} from "./transport.ts";

function formatDate(seconds: number) {
  return new Intl.DateTimeFormat(undefined, {year: "numeric", month: "short", day: "numeric"}).format(seconds * 1000);
}

/** Import choice: add the archive as a new version of an installed mod, or install it separately. */
export function UpdateTargetPicker({matches, value, loading, disabled, onChange}: {
  matches: ModMatch[]; value: string; loading: boolean; disabled: boolean; onChange: (modId: string) => void;
}) {
  const name = useId();
  if (loading) return <p className="muted update-target-status" role="status">Checking whether this updates an installed mod…</p>;
  if (!matches.length) return null;
  return <fieldset className="update-targets" disabled={disabled}>
    <legend>Is this a newer version of an installed mod?</legend>
    <p className="muted">Suggested from the download name and file paths. Nexus confirms the archive after import.</p>
    {matches.slice(0, 3).map(match => <label key={match.modId} className={`update-target ${value === match.modId ? "selected" : ""}`}>
      <input type="radio" name={name} checked={value === match.modId} onChange={() => onChange(match.modId)} />
      <span>
        <strong>Add as new version of {match.modName}</strong>
        <small><em className={`match-${match.confidence}`}>{confidenceLabel(match.confidence)}</em>{match.version && <> · currently {match.version}</>} · {fileChangeSummary(match)}</small>
        <small className="muted">{match.reasons.join(" · ")}</small>
      </span>
    </label>)}
    <label className={`update-target ${value === "" ? "selected" : ""}`}>
      <input type="radio" name={name} checked={value === ""} onChange={() => onChange("")} />
      <span><strong>Install as a separate mod</strong><small className="muted">Keeps both. Their shared files will conflict while both are enabled.</small></span>
    </label>
    {value && <p className="muted">The mod keeps its name, enabled state and conflict choices. The current version is kept, so you can switch back from mod details.</p>}
  </fieldset>;
}

/** Version history in mod details. Switching only changes which stored archive is used. */
export function ModVersionsSection({versions, locked, busyVersionId, onUse, onDelete, onMerge}: {
  versions: ModVersion[]; locked: boolean; busyVersionId: string | null;
  onUse: (version: ModVersion) => void; onDelete: (version: ModVersion) => void; onMerge: () => void;
}) {
  const [confirmDelete, setConfirmDelete] = useState<string | null>(null);
  return <section className="mod-versions" aria-labelledby="mod-versions-title">
    <div className="field-row"><h3 id="mod-versions-title">Versions</h3><span className="spacer" /><button className="button small ghost" disabled={locked} onClick={onMerge} data-tooltip="Use this mod's archives as versions of another installed mod">Merge into another mod…</button></div>
    {versions.length <= 1 && <p className="muted">Import a newer archive with Add mod. LGMod suggests adding it here as a version, so you can switch back at any time.</p>}
    <ol className="version-list">
      {versions.map(version => <li key={version.id} className={version.active ? "active" : ""} aria-current={version.active ? "true" : undefined}>
        <div className="version-main">
          <strong data-tooltip={version.versionFromFilename && version.version ? "Read from the download name. Identify the Nexus source to confirm it." : undefined}>{versionTitle(version)}{version.versionFromFilename && version.version && <span className="version-hint" aria-label="unconfirmed">*</span>}</strong>
          {version.active ? <span className="ok-text version-active">In use</span>
            : confirmDelete === version.id ? <span className="row"><button className="button small danger" disabled={locked} onClick={() => { setConfirmDelete(null); onDelete(version); }}>Delete version</button><button className="button small ghost" onClick={() => setConfirmDelete(null)}>Keep</button></span>
            : <span className="row"><button className="button small" disabled={locked} onClick={() => onUse(version)}>{busyVersionId === version.id ? "Switching…" : "Use this version"}</button><button className="button small ghost" disabled={locked} aria-label={`Delete version ${versionTitle(version)}`} onClick={() => setConfirmDelete(version.id)}>Delete</button></span>}
        </div>
        <small className="muted">Imported {formatDate(version.importedAt)} · {version.fileCount} {version.fileCount === 1 ? "file" : "files"}{version.originalFilename && version.originalFilename !== version.version ? <> · <span data-tooltip={version.archiveHash}>{version.originalFilename}</span></> : null}</small>
      </li>)}
    </ol>
  </section>;
}

/** Turns a separately imported copy into a version of another mod. */
export function MergeModDialog({source, mods, suggestions, loading, busy, error, onCancel, onConfirm}: {
  source: {id: string; name: string}; mods: {id: string; name: string}[]; suggestions: ModMatch[];
  loading: boolean; busy: boolean; error: string; onCancel: () => void; onConfirm: (targetId: string) => void;
}) {
  const [query, setQuery] = useState("");
  const [target, setTarget] = useState("");
  const dialog = useRef<HTMLElement>(null);
  const name = useId();
  const targets = mergeTargets(source, mods, suggestions, query);
  useEffect(() => { if (!target && suggestions[0] && suggestions[0].confidence !== "possible") setTarget(suggestions[0].modId); }, [suggestions, target]);
  useEffect(() => {
    const opener = document.activeElement;
    dialog.current?.querySelector<HTMLInputElement>("input")?.focus({preventScroll: true});
    const keyboard = (event: KeyboardEvent) => { if (event.key === "Escape" && !busy) { event.preventDefault(); onCancel(); } };
    document.addEventListener("keydown", keyboard);
    return () => { document.removeEventListener("keydown", keyboard); if (opener instanceof HTMLElement && opener.isConnected) opener.focus({preventScroll: true}); };
  }, [busy, onCancel]);
  const chosen = targets.find(item => item.id === target) ?? (target ? {id: target, name: mods.find(mod => mod.id === target)?.name ?? "", match: null} : null);
  return createPortal(<div className="modal-backdrop" onMouseDown={event => { if (event.target === event.currentTarget && !busy) onCancel(); }}>
    <section ref={dialog} className="dialog merge-dialog" role="dialog" aria-modal="true" aria-labelledby="merge-title" aria-busy={busy}>
      <header className="drawer-head"><div><h2 id="merge-title">Merge as a version</h2><small className="muted">{source.name}</small></div></header>
      <p className="muted">Choose the mod that <strong>{source.name}</strong> is a version of. Its archive is added to that mod's versions and this entry leaves the list. The target keeps its name, position and conflict choices, and uses the most recently imported version. Saved configurations follow the move.</p>
      <label className="field"><span>Find mod</span><input value={query} placeholder="Search installed mods" onChange={event => setQuery(event.target.value)} /></label>
      {loading && <p className="muted" role="status">Looking for likely matches…</p>}
      <div className="merge-targets" role="radiogroup" aria-label="Merge into">
        {targets.map(item => <label key={item.id} className={`update-target ${target === item.id ? "selected" : ""}`}>
          <input type="radio" name={name} checked={target === item.id} onChange={() => setTarget(item.id)} />
          <span><strong>{item.name}</strong>{item.match ? <><small><em className={`match-${item.match.confidence}`}>{confidenceLabel(item.match.confidence)}</em> · {fileChangeSummary(item.match)}</small><small className="muted">{item.match.reasons.join(" · ")}</small></> : null}</span>
        </label>)}
        {!targets.length && <p className="muted">No other mods match.</p>}
      </div>
      {error && <p className="error-text" role="alert">{error}</p>}
      <footer className="drawer-foot"><span className="spacer" /><button className="button ghost" disabled={busy} onClick={onCancel}>Cancel</button><button className="button primary" disabled={busy || !chosen} onClick={() => chosen && onConfirm(chosen.id)}>{busy ? "Merging…" : chosen ? `Merge into ${chosen.name}` : "Merge"}</button></footer>
    </section>
  </div>, document.body);
}

/** Separately imported copies that look like versions of one mod. */
export function DuplicateNotice({pairs, names, locked, busyKey, onMerge, onDismiss}: {
  pairs: DuplicateMod[]; names: Record<string, string>; locked: boolean; busyKey: string | null;
  onMerge: (pair: DuplicateMod) => void; onDismiss: (pair: DuplicateMod) => void;
}) {
  if (!pairs.length) return null;
  return <section className="duplicate-notice" aria-label="Mods that look like versions of each other">
    <strong>{pairs.length === 1 ? "One mod looks like a newer version of another" : `${pairs.length} mods look like newer versions of others`}</strong>
    {pairs.map(pair => { const key = `${pair.sourceModId}:${pair.target.modId}`; return <div className="duplicate-pair" key={key}>
      <div><span><strong>{names[pair.sourceModId] ?? "Unknown mod"}</strong> → version of <strong>{pair.target.modName}</strong></span><small className="muted">{confidenceLabel(pair.target.confidence)} · {pair.target.reasons.join(" · ")}</small></div>
      <button className="button small" disabled={locked} onClick={() => onMerge(pair)}>{busyKey === key ? "Merging…" : "Merge as versions"}</button>
      <button className="button small ghost" disabled={busyKey === key} onClick={() => onDismiss(pair)}>Not the same mod</button>
    </div>; })}
  </section>;
}
