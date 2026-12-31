import {useCallback,useEffect,useMemo,useRef,useState,type ReactNode} from 'react';
import {ModTable} from './ModTable';
import {ModrinthDetails} from './ModrinthDetails';
import {AnchoredMenu,DeleteModDialog,ModContextMenu,type ModMenuTarget} from './ModActions';
import {instanceOwner,launcherLabel,launcherSummary,minecraftModColumns,defaultMinecraftModColumns,normaliseMinecraftModColumns,minecraftModRows,selectMinecraftMods,runMinecraftWorkspaceAction,summariseSourceIdentification,openMinecraftModrinthPage,type MinecraftModRow,type MinecraftInstance,type MinecraftWorkspaceSnapshot,type Workspace} from './minecraft.ts';
import {javaLabel} from './minecraft-instances.ts';
import {MinecraftSettings} from './MinecraftSettings';
import {MinecraftDownloads} from './MinecraftDownloads';
import {AdoptDialog} from './MinecraftImport';
import {MinecraftOutput} from './MinecraftOutput';
import {launchMinecraft,launchProgress,resumeMinecraftLaunch} from './minecraft-launch.ts';
import {cancelOperation,isOperationActive,type OperationCallbacks} from './operations.ts';
import {OriginBadge} from './MinecraftArt';
import type {ColumnId} from './library.ts';
import {tauriTransport} from './tauri-adapter.ts';
import type {DesktopTransport,GameId,OperationSummary} from './transport.ts';

type Snapshot = MinecraftWorkspaceSnapshot;
const finished=new Set(['finished','failed']);
const basename=(path:string)=>path.split('/').pop()||path;
function ActionIcon({children}:{children:ReactNode}) {return <svg className="icon" width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">{children}</svg>;}
const PlayIcon=()=> <ActionIcon><path className="filled" d="M8 5.5v13l10.5-6.5L8 5.5Z"/></ActionIcon>;
const PlusIcon=()=> <ActionIcon><path d="M12 5v14M5 12h14"/></ActionIcon>;
const MoreIcon=()=> <ActionIcon><circle className="filled" cx="5.5" cy="12" r="1.2"/><circle className="filled" cx="12" cy="12" r="1.2"/><circle className="filled" cx="18.5" cy="12" r="1.2"/></ActionIcon>;
export function MinecraftWorkspace({instance,instancesDirectory,tab,onTabChange:setTab,onArchive,onChanged,onAdopted,transport=tauriTransport}:{instance:MinecraftInstance;instancesDirectory:string;tab:string;onTabChange:(tab:string)=>void;onArchive:()=>void;onChanged:()=>Promise<unknown>;onAdopted:(created:{gameId:GameId;message:string})=>void;transport?:DesktopTransport}) {
  const owner=instanceOwner(instance),launchSupported=instance.capabilities.canLaunchDirect||instance.capabilities.canLaunchPrism;
  const workspace=useMemo<Workspace>(()=>({gameId:instance.gameId,instancesDirectory}),[instance.gameId,instancesDirectory]);
  const [snapshot,setSnapshot]=useState<Snapshot|null>(null);
  const [menuOpen,setMenuOpen]=useState(false),[importMenu,setImportMenu]=useState(false);
  const [filter,setFilter]=useState('all'),[configurationsOpen,setConfigurationsOpen]=useState(false);
  const [configurationConfirm,setConfigurationConfirm]=useState<'restore'|'delete'|null>(null);
  const [modMenu,setModMenu]=useState<ModMenuTarget|null>(null),[detailsId,setDetailsId]=useState<string|null>(null);
  const [deleteTarget,setDeleteTarget]=useState<MinecraftModRow|null>(null);
  const closeModMenu=useCallback(()=>setModMenu(null),[]),cancelDelete=useCallback(()=>setDeleteTarget(null),[]);
  const searchInput=useRef<HTMLInputElement>(null);
  const importAnchor=useRef<HTMLDivElement>(null),moreAnchor=useRef<HTMLButtonElement>(null);
  const closeImportMenu=useCallback(()=>setImportMenu(false),[]),closeMoreMenu=useCallback(()=>setMenuOpen(false),[]);
  const columnKey=`lgmod.minecraftModColumns.v1:${JSON.stringify([instance.gameId,instance.instanceDirectory])}`;
  const [columnPrefs,setColumnPrefs]=useState(()=>{try{return normaliseMinecraftModColumns(JSON.parse(transport.storage.getItem(columnKey)||'null'));}catch{return normaliseMinecraftModColumns();}});
  useEffect(()=>{try{transport.storage.setItem(columnKey,JSON.stringify(columnPrefs));}catch{/* Keep the list usable without storage. */}},[columnKey,columnPrefs,transport.storage]);
  useEffect(()=>{
    const close=(event:MouseEvent)=>{if(!(event.target as Element).closest('[data-menu]')){setMenuOpen(false);setImportMenu(false);}};
    const escape=(event:KeyboardEvent)=>{if(event.key==='Escape'){setMenuOpen(false);setImportMenu(false);setDetailsId(null);}};
    document.addEventListener('click',close);document.addEventListener('keydown',escape);
    return()=>{document.removeEventListener('click',close);document.removeEventListener('keydown',escape);};
  },[]);
  useEffect(()=>{setMenuOpen(false);setImportMenu(false);setModMenu(null);setDetailsId(null);},[tab]);
  const [busy,setBusy]=useState(false),[error,setError]=useState(''),[query,setQuery]=useState('');
  const [kind,setKind]=useState('mods'),[pending,setPending]=useState<string|null>(null);
  const [override,setOverride]=useState(false),[name,setName]=useState(''),[configuration,setConfiguration]=useState('');
  const [identifying,setIdentifying]=useState(false),[sourceNotice,setSourceNotice]=useState('');
  const sequence=useRef(0),mounted=useRef(true),working=useRef(false);
  const action=useCallback(async(action:string,extra:Record<string,unknown>={},quiet=false)=>{
    if(working.current)return;
    working.current=true;const current=++sequence.current;if(!quiet){setBusy(true);setError('');}
    try{const result=await runMinecraftWorkspaceAction(transport,workspace,action,extra);if(mounted.current&&current===sequence.current){setSnapshot(result);if(!quiet)setError('');}return result;}
    catch(failure){if(mounted.current&&current===sequence.current)setError(String(failure));}
    finally{if(current===sequence.current){working.current=false;if(mounted.current&&!quiet)setBusy(false);}}
  },[workspace,transport]);
  const refreshQuietly=useCallback(()=>action('inspect',{},true),[action]);
  useEffect(()=>{mounted.current=true;working.current=false;void action('inspect');return()=>{mounted.current=false;sequence.current++;};},[action]);
  const [launch,setLaunch]=useState<OperationSummary|null>(null),[launchPending,setLaunchPending]=useState(false);
  const launchRun=useRef(0),launching=launchPending||isOperationActive(launch);
  // One launch is followed at a time; leaving the instance only stops following.
  const followLaunch=useCallback(async(run:(callbacks:OperationCallbacks)=>Promise<OperationSummary|null>)=>{
    const current=++launchRun.current,stopped=()=>current!==launchRun.current;
    setLaunchPending(true);setError('');
    try{const final=await run({onUpdate:setLaunch,isStopped:stopped});if(stopped())return;if(final?.state==='failed')setError(final.error||final.message);await action('inspect',{},true);}
    catch(failure){if(!stopped())setError(String(failure));}
    finally{if(!stopped()){setLaunch(null);setLaunchPending(false);}}
  },[action]);
  useEffect(()=>()=>{launchRun.current++;setLaunch(null);setLaunchPending(false);},[action]);
  const startedElsewhere=snapshot?.launchOperation;
  useEffect(()=>{if(startedElsewhere&&!launchPending)void followLaunch(callbacks=>resumeMinecraftLaunch(transport,startedElsewhere,callbacks));
    // A finished launch refreshes the snapshot, which then names none.
  },[startedElsewhere,followLaunch,transport]);
  const direct=snapshot?.launcher==='direct';
  const [adopting,setAdopting]=useState(false);
  const missingDownloads=(snapshot?.manualDownloads??[]).filter(download=>download.required).length;
  const play=()=>{if(direct)void followLaunch(callbacks=>launchMinecraft(transport,workspace,callbacks));else void action('launch').then(started=>{if(!started)void action('inspect',{},true);});};
  const cancelLaunch=async()=>{if(!launch)return;try{await cancelOperation(transport,launch.id);}catch(failure){setError(String(failure));}};
  const progress=launch&&launchProgress(launch);
  const active=!!snapshot?.session&&!finished.has(snapshot.session.state);
  useEffect(()=>{if(!active)return;const timer=window.setInterval(()=>void action('inspect',{},true),2000);return()=>window.clearInterval(timer);},[active,action]);
  const pick=async(payloadKind=kind)=>{try{const path=await transport.dialogs.open({multiple:false,directory:false,filters:[{name:payloadKind==='mods'?'Minecraft mod':'Minecraft pack',extensions:[payloadKind==='mods'?'jar':'zip']}]});if(typeof path==='string'){setKind(payloadKind);setPending(path);setTab('mods');}}catch(failure){setError(String(failure));}};
  const recover=async()=>{if(await transport.dialogs.confirm(`Close this Minecraft instance${snapshot?.session?.direct?'':' and its launcher'} before continuing. Recover the interrupted session?`,{title:'Recover Minecraft session',kind:'warning'}))void action('recover',{overrideWarnings:true});};
  const issues=snapshot?.inventory.issues||[],blockers=issues.filter(i=>i.severity==='blocker'),warnings=issues.filter(i=>i.severity==='warning');
  const jars=snapshot?.inventory.jars||[];
  const allRows=minecraftModRows(snapshot,owner);
  const rows=selectMinecraftMods(allRows,columnPrefs.sort,{query,filter});
  const detailRow=allRows.find(row=>row.id===detailsId),menuRow=allRows.find(row=>row.id===modMenu?.modId);
  const locked=busy||active||launching||!snapshot;
  const identifySources=async(modId='')=>{
    if(working.current||active||launching)return;
    setIdentifying(true);setSourceNotice('');
    try {
      const result=await action(modId?'refresh_sources':'identify_sources',modId?{modId}:{});
      if(result&&mounted.current){setSourceNotice(summariseSourceIdentification(result,modId));}
    } finally {if(mounted.current)setIdentifying(false);}
  };
  const openSource=async(row:MinecraftModRow,version:boolean)=>{try{await openMinecraftModrinthPage(transport,workspace,row.id,version);}catch(failure){setError(String(failure));}};
  const canPrepare=!locked&&snapshot.canLaunch&&missingDownloads===0&&blockers.length===0&&(warnings.length===0||override);
  const enabledCount=allRows.filter(row=>row.enabled).length;
  const playLabel=launching?'Starting…':active?(['starting','preparing','launching'].includes(snapshot?.session?.state||'')?'Starting…':snapshot?.session?.state==='recovery_required'?'Recovery needed':'Session active'):enabledCount===0?'Play unmodded':'Play modded';
  const launchBlocker=launching?undefined:active?'Finish or recover this session before launching again.':!snapshot?'Reading instance…':!snapshot.canLaunch?snapshot.launchProblem||'LGMod can’t launch this instance.':missingDownloads?`Add or skip the ${missingDownloads} required ${missingDownloads===1?'file':'files'} that this modpack still needs.`:blockers.length?'Resolve dependency issues before preparing.':!snapshot.prepared?'Prepare the current loadout before launching.':undefined;
  const modCell=(row:MinecraftModRow,column:ColumnId):ReactNode=>{
    if(column==='name')return <div className="mod-name-cell"><button className="mod-name" aria-label={`Inspect ${row.name}`} data-tooltip={[row.filename,row.modId,...row.issues].filter(Boolean).join('\n')} onClick={()=>setDetailsId(row.id)}><strong>{row.name}</strong></button>{!!row.issues.length&&<em className="conflict-badge" data-tooltip={row.issues.join('\n')}>Review</em>}</div>;
    if(column==='state')return <span className={`mod-state ${row.enabled?'on':''}`}>{active?'Frozen for session':row.enabled?'Enabled':'Disabled'}</span>;
    if(column==='source'&&row.unverified&&!row.modrinth?.version)return <span className="mod-state" data-tooltip="You chose this file for a modpack that does not say which contents it needs">Unverified</span>;
    if(column==='source'&&row.modrinth?.version)return <button className="mod-name nexus-link" data-tooltip="View confirmed Modrinth source" onClick={()=>setDetailsId(row.id)}>Modrinth</button>;
    const value=column==='version'?row.version:column==='type'?row.type:column==='source'?row.source:column==='filename'?row.filename:column==='modId'?row.modId:'';
    return <span data-tooltip={value}>{value||'—'}</span>;
  };
  const addControls=<div className="split" data-menu ref={importAnchor}><button className="button small primary" disabled={locked||!!pending} onClick={()=>void pick('mods')}><PlusIcon/>Add mod</button><button className="button small primary caret" aria-label="More import options" aria-expanded={importMenu} disabled={locked||!!pending} onClick={()=>setImportMenu(value=>!value)}><ActionIcon><path d="m7 10 5 5 5-5"/></ActionIcon></button>{importMenu&&<AnchoredMenu anchor={importAnchor} onClose={closeImportMenu}><button role="menuitem" onClick={()=>{setImportMenu(false);void pick('resourcepacks');}}>Add resource pack…</button><button role="menuitem" onClick={()=>{setImportMenu(false);void pick('shaderpacks');}}>Add shader pack…</button></AnchoredMenu>}</div>;
  return <>
    <div className="action-bar">
      <button className="button primary large" disabled={locked||!snapshot?.prepared||!snapshot.canLaunch} data-tooltip={launchBlocker} onClick={play}><PlayIcon/>{playLabel}</button>
      {!snapshot?.prepared&&!active&&launchSupported&&<button className="button large attention" disabled={!canPrepare} onClick={()=>void action('prepare',{overrideWarnings:override})}>Prepare</button>}
      {tab==='overview'&&<button className="button large" disabled={locked||!!pending} onClick={()=>void pick('mods')}><PlusIcon/>Add mod</button>}
      <div className="menu-anchor" data-menu>
        <button ref={moreAnchor} className="button icon large" aria-label="More game actions" aria-expanded={menuOpen} onClick={()=>setMenuOpen(value=>!value)}><MoreIcon/></button>
        {menuOpen&&<AnchoredMenu anchor={moreAnchor} onClose={closeMoreMenu}>
          <button role="menuitem" disabled={!canPrepare} onClick={()=>{setMenuOpen(false);void action('prepare',{overrideWarnings:override});}}>Prepare again</button>
          <button role="menuitem" disabled={locked||!jars.length} onClick={()=>{setMenuOpen(false);void identifySources();}}>{identifying?'Identifying…':'Identify Modrinth sources'}</button>
          <button role="menuitem" disabled={busy} onClick={()=>{setMenuOpen(false);void action('inspect');}}>Refresh instance</button>
          {instance.capabilities.canAdopt&&<button role="menuitem" disabled={locked} onClick={()=>{setMenuOpen(false);setAdopting(true);}}>Adopt into LGMod…</button>}
          <button role="menuitem" onClick={()=>{setMenuOpen(false);onArchive();}}>Archive instance</button>
        </AnchoredMenu>}
      </div>
    </div>
    {!active&&!launching&&launcherSummary(snapshot)&&<p className="mc-launcher" role="status">{launcherSummary(snapshot)}</p>}
    {!active&&launchBlocker&&!busy&&<p className="blocker" role="status">{launchBlocker}</p>}
    {error&&<div className="mc-error" role="alert"><span>{error}</span></div>}
    {(identifying||sourceNotice)&&<div className="mc-source-notice" role="status"><span>{identifying?'Identifying Modrinth sources…':sourceNotice}</span>{!identifying&&<button className="button icon small ghost" aria-label="Dismiss identification result" onClick={()=>setSourceNotice('')}>×</button>}</div>}
    {launching&&<div className="mc-session" role="status"><strong>Starting Minecraft</strong><span>{launch?.message||'Checking your account…'}{progress!=null&&` · ${progress}%`}</span>{launch&&<button className="button small" disabled={launch.cancelRequested} onClick={()=>void cancelLaunch()}>{launch.cancelRequested?'Cancelling…':'Cancel'}</button>}</div>}
    {!launching&&snapshot?.session&&<div className={`mc-session ${snapshot.session.state==='recovery_required'?'mc-warning':''}`} role="status"><strong>{snapshot.session.state.replaceAll('_',' ')}</strong><span>{snapshot.session.detail}</span>{['recovery_required','launching'].includes(snapshot.session.state)&&<button className="button small" disabled={busy} onClick={()=>void recover()}>{snapshot.session.state==='launching'?'Cancel launch':'Recover session'}</button>}{!!snapshot.session.crashReports?.length&&tab!=='output'&&<button className="button small" onClick={()=>setTab('output')}>Show crash report</button>}</div>}
    {snapshot?.adoptionOperation&&!adopting&&<div className="mc-session" role="status"><strong>Adoption in progress</strong><span>LGMod is taking over this instance. It cannot be changed until that is done.</span></div>}
    {snapshot&&<MinecraftDownloads snapshot={snapshot} workspace={workspace} locked={locked} transport={transport} onSkip={modId=>void action('skip_download',{modId})} onChanged={refreshQuietly}/>}
    {adopting&&<AdoptDialog instance={instance} instancesDirectory={instancesDirectory} transport={transport} onCancel={()=>{setAdopting(false);void action('inspect');}} onAdopted={onAdopted}/>}
    <nav className="tab-row" aria-label="Minecraft instance sections"><div className="tabs" role="tablist">{['overview','mods','dependencies','output','settings'].map(value=><button key={value} role="tab" aria-selected={tab===value} aria-controls={`mc-${value}`} className={tab===value?'active':''} onClick={()=>setTab(value)}>{value[0].toUpperCase()+value.slice(1)}{value==='dependencies'&&issues.length>0?` (${issues.length})`:''}</button>)}</div>{tab==='mods'&&<><span className="spacer"/><select className="mod-filter" aria-label="Filter mods" value={filter} onChange={event=>setFilter(event.target.value)}><option value="all">All mods</option><option value="enabled">Enabled</option><option value="disabled">Disabled</option><option value="unidentified">Unidentified</option></select>{addControls}</>}</nav>
    {tab==='overview'&&<section className="mc-overview" id="mc-overview" role="tabpanel" aria-label="Instance overview">
      {!!instance.warnings.length&&<div className="mc-warning" role="status">{instance.warnings.map(warning=><p key={warning}>{warning}</p>)}</div>}
      <dl className="mc-facts"><div><dt>Origin</dt><dd><OriginBadge instance={instance}/></dd></div><div><dt>Minecraft</dt><dd>{instance.minecraftVersion}</dd></div><div><dt>Loader</dt><dd>{instance.loader}{instance.loaderVersion?` · ${instance.loaderVersion}`:''}</dd></div><div><dt>Java</dt><dd>{javaLabel(instance,snapshot?.launcher)}</dd></div><div><dt>Starts with</dt><dd>{snapshot?launcherLabel(snapshot.launcher):'Reading instance…'}</dd></div><div><dt>Loadout</dt><dd>{active?'Frozen for this session':snapshot?.prepared?'Prepared':snapshot?'Not prepared':'Reading instance…'}</dd></div><div><dt>Game directory</dt><dd>{instance.gameDirectory||(instance.origin==='native'?'Missing':`Not created in ${owner} yet`)}</dd></div><div><dt>Instance directory</dt><dd>{instance.instanceDirectory}</dd></div><div><dt>Identity</dt><dd>{instance.gameId}</dd></div><div><dt>Instance ID</dt><dd>{instance.instanceId}</dd></div></dl>
      {!!snapshot?.launchNotes?.length&&<div className="mc-notes"><strong>Different from {owner}</strong>{snapshot.launchNotes.map(note=><p key={note}>{note}</p>)}</div>}
      {!!snapshot?.projectionRoots.length&&<details className="mc-projection" open><summary>Prepared projection</summary>{snapshot.projectionRoots.map(root=><code key={root}>{root}</code>)}</details>}
    </section>}
    {tab==='mods'&&<section id="mc-mods" role="tabpanel" aria-label="Instance mods" className="mod-table">
      <div className="configuration-toolbar"><button className="button small ghost" aria-expanded={configurationsOpen} aria-controls="minecraft-configurations" onClick={()=>{setConfigurationsOpen(value=>!value);setConfigurationConfirm(null);}}>Configurations</button><small className="muted">{enabledCount} of {allRows.length} enabled</small>
        <div className="search mod-search"><ActionIcon><circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4 4"/></ActionIcon><input ref={searchInput} aria-label="Search installed mods" placeholder="Search mods…" value={query} onChange={event=>setQuery(event.target.value)} onKeyDown={event=>{if(event.key==='Escape'&&query){event.preventDefault();event.stopPropagation();setQuery('');}}}/>{query&&<button className="button icon small ghost" aria-label="Clear mod search" onClick={()=>{setQuery('');searchInput.current?.focus();}}>×</button>}</div>
      </div>
      {pending&&<div className="mc-import-review"><code>{pending}</code><span>Destination: <code>{kind}/{basename(pending)}</code></span><button className="button primary small" disabled={locked} onClick={async()=>{if(await action('import',{path:pending,payloadKind:kind}))setPending(null);}}>Import</button><button className="button small" disabled={busy} onClick={()=>setPending(null)}>Cancel</button></div>}
      {configurationsOpen&&<section id="minecraft-configurations" className="configuration-panel" aria-label="Saved mod configurations">
        <strong>Saved mod configurations</strong><p className="muted">Save enabled/disabled mods and packs before testing. This does not back up in-game settings or saves.</p>
        <form className="configuration-controls" onSubmit={async event=>{event.preventDefault();if(await action('save_configuration',{name}))setName('');}}><input aria-label="New configuration name" placeholder="Configuration name, e.g. Main playthrough" maxLength={120} value={name} onChange={event=>setName(event.target.value)} disabled={locked}/><button className="button small" type="submit" disabled={locked||!name.trim()}>Save current</button></form>
        <div className="configuration-controls"><select aria-label="Saved configuration" value={configuration} disabled={locked} onChange={event=>{setConfiguration(event.target.value);setConfigurationConfirm(null);}}><option value="">{snapshot?.configurations.length?'Choose configuration':'No saved configurations'}</option>{snapshot?.configurations.map(item=><option key={item.id} value={item.id}>{item.name}</option>)}</select><button className="button small" disabled={locked||!configuration} onClick={()=>setConfigurationConfirm('restore')}>Restore</button><button className="button small ghost" disabled={locked||!configuration} onClick={()=>setConfigurationConfirm('delete')}>Delete</button></div>
        {configurationConfirm&&<div className="configuration-confirm" role="group" aria-label={configurationConfirm==='restore'?'Confirm restore':'Confirm deletion'}><p>{configurationConfirm==='restore'?`Restore “${snapshot?.configurations.find(item=>item.id===configuration)?.name}”? This replaces current enabled states for mods and packs. Files added later will be disabled.`:'Delete this saved configuration?'}</p><div className="row"><button className="button small" disabled={locked} onClick={async()=>{if(await action(configurationConfirm==='restore'?'apply_configuration':'delete_configuration',{modId:configuration})){if(configurationConfirm==='delete')setConfiguration('');setConfigurationConfirm(null);}}}>{configurationConfirm==='restore'?'Restore configuration':'Delete configuration'}</button><button className="button small ghost" disabled={busy} onClick={()=>setConfigurationConfirm(null)}>Cancel</button></div></div>}
      </section>}
      {!snapshot?<div className="empty" role="status"><strong>Reading mod metadata…</strong></div>:allRows.length?<ModTable rows={rows} totalCount={allRows.length} enabledCount={enabledCount} locked={locked} columns={minecraftModColumns} defaultColumns={defaultMinecraftModColumns} columnPrefs={columnPrefs} setColumnPrefs={setColumnPrefs} renderCell={modCell} onToggle={row=>void action('enable',{modId:row.id,enabled:!row.enabled})} onToggleAll={()=>void action('enable_all',{enabled:enabledCount!==allRows.length})} onMenu={(_row,target)=>setModMenu(target)} selectedId={modMenu?.modId||detailsId} menuId={modMenu?.modId}/>:<div className="empty"><strong>No mods yet</strong><span>Add a mod JAR, resource pack or shader pack.</span></div>}
    </section>}
    {modMenu&&menuRow&&<ModContextMenu mod={menuRow} target={modMenu} locked={locked} onClose={closeModMenu} onInspect={()=>setDetailsId(menuRow.id)} sourceAction={menuRow.kind==='mods'?{label:menuRow.modrinth?'Refresh Modrinth source':'Identify Modrinth source',disabled:locked,onClick:()=>{setDetailsId(menuRow.id);void identifySources(menuRow.id);}}:undefined} onToggle={()=>void action('enable',{modId:menuRow.id,enabled:!menuRow.enabled})} onDelete={menuRow.managed?()=>{setError('');setDeleteTarget(menuRow);}:undefined} deleteHint={menuRow.managed?undefined:`This file belongs to ${owner}. Disable it in this loadout; remove it through ${owner} to delete the original.`}/>}
    {deleteTarget&&<DeleteModDialog name={deleteTarget.name} busy={busy} locked={locked} error={error} onCancel={cancelDelete} onConfirm={async()=>{if(await action('remove',{modId:deleteTarget.id})){setDeleteTarget(null);setDetailsId(null);}}}/>}
    {detailRow&&<aside className="drawer minecraft-mod-drawer" role="dialog" aria-modal="false" aria-labelledby="minecraft-mod-details"><header className="drawer-head"><h2 id="minecraft-mod-details">{detailRow.name}</h2><button className="button icon ghost" aria-label="Close mod details" onClick={()=>setDetailsId(null)}>×</button></header><dl className="mc-facts"><div><dt>Filename</dt><dd>{detailRow.filename}</dd></div><div><dt>Mod ID</dt><dd>{detailRow.modId||'—'}</dd></div><div><dt>Version</dt><dd>{detailRow.version||'—'}</dd></div><div><dt>Type</dt><dd>{detailRow.type}</dd></div><div><dt>Source</dt><dd>{detailRow.source}{detailRow.unverified&&' · chosen by you, not verified'}</dd></div><div><dt>Managed by</dt><dd>{detailRow.owner}</dd></div><div><dt>State</dt><dd>{detailRow.enabled?'Enabled':'Disabled'}</dd></div></dl><ModrinthDetails row={detailRow} locked={locked} identifying={identifying} onIdentify={()=>void identifySources(detailRow.id)} onOpen={version=>void openSource(detailRow,version)}/>{detailRow.issues.map(issue=><p className="warn-text" key={issue}>{issue}</p>)}</aside>}
    {tab==='dependencies'&&<section id="mc-dependencies" role="tabpanel" aria-label="Instance dependencies" className="mc-workspace-panel">
      <div className="mc-mod-toolbar"><button className="button small" disabled={locked} onClick={()=>void action('refresh_versions')}>Refresh Minecraft versions</button></div>
      {!!warnings.length&&<label className="mc-version-override"><input type="checkbox" checked={override} disabled={locked} onChange={e=>setOverride(e.target.checked)}/>Allow reviewed compatibility warnings for this prepared loadout</label>}
      {!issues.length?<div className="empty mc-empty" role="status"><strong>{active?'Dependency checks are frozen for this session':snapshot?'No dependency issues found':'Reading dependencies…'}</strong></div>:<table className="mc-mod-table" aria-label="Dependency issues"><thead><tr><th>Required by</th><th>Dependency</th><th>Required / installed</th><th>Issue</th></tr></thead><tbody>{issues.map((issue,index)=><tr key={index}><td>{issue.owner}</td><td>{issue.dependency}</td><td><code>{/^"[^"]*"$/.test(issue.requirement)?issue.requirement.slice(1,-1):issue.requirement}</code><small>{issue.installed||'Not present'}</small></td><td><span className={`mc-status ${issue.severity==='blocker'?'warning':''}`}>{issue.severity}</span><small>{issue.detail}</small></td></tr>)}</tbody></table>}
      <details className="mc-dependency-details"><summary>Declared dependencies</summary>{jars.filter(j=>j.enabled).flatMap(j=>j.mods).map(m=><div key={m.id}><strong>{m.name||m.id}</strong>{m.dependencies.length?m.dependencies.map((d,i)=><p key={i}>{d.id} · <code>{JSON.stringify(d.range)}</code> · {d.kind}</p>):<p>No declared dependencies</p>}</div>)}</details>
    </section>}
    {tab==='settings'&&<MinecraftSettings instance={instance} snapshot={snapshot} workspace={workspace} locked={locked} transport={transport} onSaved={()=>Promise.all([onChanged(),action('inspect')])}/>}
    {tab==='output'&&<section id="mc-output" role="tabpanel" aria-label="Instance session output" className="mc-workspace-panel">{snapshot?.session?<MinecraftOutput key={snapshot.session.id} gameId={instance.gameId} session={snapshot.session} active={active} logged={!!snapshot.session.direct} transport={transport}/>:<div className="empty mc-empty">No LGMod session yet</div>}</section>}
  </>;
}
