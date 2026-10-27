import type {MinecraftModRow} from './minecraft-mods.mjs';

export function ModrinthDetails({row,locked,identifying,onIdentify,onOpen}:{
  row:MinecraftModRow;locked:boolean;identifying:boolean;onIdentify:()=>void;onOpen:(version:boolean)=>void;
}) {
  if(row.kind!=='mods')return null;
  const source=row.modrinth,version=source?.version;
  return <section className="mc-source-details" aria-label="Modrinth source">
    <div className="field-row"><h3>Modrinth source</h3><span className="spacer"/><button className="button small" disabled={locked} onClick={onIdentify}>{identifying?'Identifying…':source?'Refresh source':'Identify source'}</button></div>
    {version?<>
      <p>{version.projectTitle||'Project details unavailable'}</p>
      <div className="source-review-actions"><button className="button small" onClick={()=>onOpen(false)}>Open project</button><button className="button small" onClick={()=>onOpen(true)}>Open installed version</button></div>
      <dl className="mc-facts">
        <div><dt>Modrinth version</dt><dd>{version.versionNumber} · {version.versionType}</dd></div>
        <div><dt>Release name</dt><dd>{version.name}</dd></div>
        <div><dt>Published</dt><dd>{version.datePublished}</dd></div>
        <div><dt>Declared Minecraft versions</dt><dd>{version.gameVersions.join(', ')||'Not provided'}</dd></div>
        <div><dt>Declared loaders</dt><dd>{version.loaders.join(', ')||'Not provided'}</dd></div>
      </dl>
      {version.metadataWarning&&<p className="warn-text">{version.metadataWarning}</p>}
    </>:<p className="muted">{source?.error?'Identification is unavailable. Try again later.':source?.checkedAt?'No match found on Modrinth.':'Identify this file to find it on Modrinth. Only the file hash is sent.'}</p>}
    {!!source?.checkedAt&&<p className="muted">Last checked: {new Date(source.checkedAt*1000).toLocaleString()}</p>}
    {source?.error&&<p className="warn-text">{source.error}</p>}
  </section>;
}
