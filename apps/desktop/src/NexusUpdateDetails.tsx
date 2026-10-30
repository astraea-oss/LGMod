export type NexusUpdate = {
  checkedAt: number;
  nexusModId: number;
  installedFileId: number;
  installedVersion: string;
  state: "update_available" | "current" | "needs_review";
  reason: string;
  latest: {fileId: number; name: string; version: string; category: string; uploadedAt: number; changelog: string[]} | null;
};

export function updateLabel(update?: NexusUpdate | null) {
  return update?.state === "update_available" ? "Update available"
    : update?.state === "current" ? "Current in group"
    : update?.state === "needs_review" ? "Needs review" : "Not checked";
}

export function NexusUpdateDetails({update, hasSource, busy, locked, onCheck, onIdentify, onOpen}: {
  update?: NexusUpdate | null; hasSource: boolean; busy: boolean; locked: boolean;
  onCheck: () => void; onIdentify: () => void; onOpen: () => void;
}) {
  return <section className="nexus-update-details" aria-labelledby="nexus-update-title" aria-busy={busy}>
    <div className="field-row"><h3 id="nexus-update-title">Updates</h3><span className="spacer" />
      <button className="button small" disabled={locked || !hasSource} onClick={onCheck}>{busy ? "Checking…" : "Check all mods"}</button>
    </div>
    {!hasSource ? <p className="muted">Identify this archive and select its Nexus source to check for updates. <button className="button small ghost" disabled={locked} onClick={onIdentify}>Identify source</button></p>
      : !update ? <p className="muted">Not checked yet.</p>
      : <>
        <strong className={update.state === "current" ? "ok-text" : "warn-text"}>{updateLabel(update)}</strong>
        <p className="muted">{update.reason}</p>
        {update.latest && <div className="nexus-update-release">
          <div className="nexus-version-change"><span><small>Installed</small><strong>{update.installedVersion || "Unspecified"}</strong></span><span aria-hidden="true">→</span><span><small>Available</small><strong>{update.latest.version || "Unspecified"}</strong></span></div>
          <p className="muted">{update.latest.name} · {new Date(update.latest.uploadedAt * 1000).toLocaleDateString()}</p>
          {update.latest.changelog.length > 0 && <details><summary>Release notes</summary><div className="nexus-release-notes">{update.latest.changelog.map((line, index) => <p key={index}>{line}</p>)}</div></details>}
          <button className="button small primary" onClick={onOpen}>View update on Nexus</button>
          {update.state === "update_available" && <p className="muted">After downloading, add the archive with <strong>Add mod</strong>. LGMod recognizes it as this mod's update and keeps the current version so you can switch back.</p>}
        </div>}
        <small className="muted">Checked {new Date(update.checkedAt * 1000).toLocaleString()}</small>
      </>}
  </section>;
}
