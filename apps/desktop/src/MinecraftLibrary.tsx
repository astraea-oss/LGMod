import {useEffect,useId,useRef,useState,type ReactNode} from 'react';
import {MinecraftCover,MinecraftLandscape,OriginBadge} from './MinecraftArt';
import {deleteMinecraftInstance,instanceColumns,instanceNameColumn,instanceColumnWidth,instanceKey,instanceOwner,instanceState,lastPlayedLabel,normaliseInstancePreferences,readInstancePreferences,saveInstancePreferences,selectInstances,type MinecraftInstance,type MinecraftSnapshot,type InstancePreferences,type InstanceColumn,type InstanceResizableColumnId} from './minecraft.ts';
import {javaLabel} from './minecraft-instances.ts';
import {NewInstanceDialog} from './MinecraftInstanceForm';
import {isModpack,modpackFilter} from './minecraft-import.ts';
import {ImportModpackDialog} from './MinecraftImport';
import {tauriTransport} from './tauri-adapter.ts';
import type {DesktopTransport,GameId} from './transport.ts';
import './minecraft.css';
import {MinecraftWorkspace} from './MinecraftWorkspace';
import {InstanceTableMenu} from './InstanceTableMenu';
import {MinecraftAccountButton} from './MinecraftAccounts';

function Glyph({children}: {children: ReactNode}) {return <svg className="icon" width="15" height="15" viewBox="0 0 24 24" aria-hidden="true">{children}</svg>;}
const Search=()=> <Glyph><circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4 4"/></Glyph>;
const Plus=()=> <Glyph><path d="M12 5v14M5 12h14"/></Glyph>;
const Refresh=()=> <Glyph><path d="M20 11a8 8 0 1 0-2 6M20 4v7h-7"/></Glyph>;
const Back=()=> <Glyph><path d="m10 5-7 7 7 7M3 12h17"/></Glyph>;
const Star=()=> <Glyph><path d="m12 3 2.8 5.7 6.2.9-4.5 4.4 1.1 6.2-5.6-3-5.6 3 1.1-6.2L3 9.6l6.2-.9Z"/></Glyph>;
const Sliders=()=> <Glyph><path d="M5 3v18M12 3v18M19 3v18"/><path d="M2 8h6M9 16h6M16 9h6"/></Glyph>;

export function MinecraftLibrary({snapshot,loading,error,onRefresh,transport=tauriTransport}: {
  snapshot: MinecraftSnapshot|null; loading: boolean; error: string;
  onRefresh: (root?: string|null)=>Promise<MinecraftSnapshot|null>;
  transport?: DesktopTransport;
}) {
  const [preferences,setPreferences]=useState<InstancePreferences>(()=>readInstancePreferences(transport.storage));
  const [folderError,setFolderError]=useState('');
  const [deleting,setDeleting]=useState<string|null>(null);
  const [deletedKeys,setDeletedKeys]=useState<string[]>([]);
  const [deletionNotice,setDeletionNotice]=useState('');
  const deletionInFlight=useRef(false);
  const [query,setQuery]=useState(''),[filter,setFilter]=useState('all'),[loader,setLoader]=useState('all'),[group,setGroup]=useState('none');
  const [selectedKey,setSelectedKey]=useState<string|null>(null);
  const [instanceTab,setInstanceTab]=useState('overview');
  useEffect(()=>setInstanceTab('overview'),[selectedKey]);
  const searchInput=useRef<HTMLInputElement>(null);
  const [choosing,setChoosing]=useState(false),[creating,setCreating]=useState(false),[modpack,setModpack]=useState<string|null>(null);
  const resizeHelp=useId();
  const resizing=useRef<{id:InstanceResizableColumnId;x:number;width:number}|null>(null);
  const refresh=()=>onRefresh(preferences.root);
  useEffect(()=>{saveInstancePreferences(transport.storage,preferences);},[preferences,transport.storage]);
  useEffect(()=>{
    const find=(event:KeyboardEvent)=>{
      if((event.ctrlKey||event.metaKey)&&!event.altKey&&event.key.toLowerCase()==='f'&&!document.querySelector('[aria-modal="true"],dialog[open]')) {
        event.preventDefault();setSelectedKey(null);
        window.requestAnimationFrame(()=>{searchInput.current?.focus();searchInput.current?.select();});
      }
    };
    document.addEventListener('keydown',find);
    return()=>document.removeEventListener('keydown',find);
  },[]);
  const changeRoot=(root:string|null)=>{
    setSelectedKey(null);setQuery('');setFilter('all');setLoader('all');
    setPreferences(current=>({...current,root}));
    void onRefresh(root);
  };
  const connect=async()=>{
    setChoosing(true);setFolderError('');
    try {
      const directory=await transport.dialogs.open({directory:true,multiple:false,title:'Choose instances folder'});
      if(typeof directory==='string') {
        if(directory===preferences.root)await refresh();
        else changeRoot(directory);
      }
    } catch(failure){setFolderError(String(failure));}
    finally{setChoosing(false);}
  };
  const created=async(instance:MinecraftInstance)=>{
    setCreating(false);setDeletionNotice('');setQuery('');setFilter('all');setLoader('all');
    if(await refresh())setSelectedKey(instanceKey(instance));
  };
  // The new instance may be the only one left of an adopted one.
  const createdElsewhere=async({gameId,message}:{gameId:GameId;message:string})=>{
    setModpack(null);setQuery('');setFilter('all');setLoader('all');setDeletionNotice(message);
    const instance=(await refresh())?.instances.find(item=>item.gameId===gameId);
    setSelectedKey(instance?instanceKey(instance):null);
  };
  const chooseModpack=async()=>{
    setFolderError('');
    try {const path=await transport.dialogs.open({multiple:false,directory:false,title:'Choose a modpack',filters:[modpackFilter]});if(typeof path==='string')setModpack(path);}
    catch(failure){setFolderError(String(failure));}
  };
  const acceptsModpacks=selectedKey===null&&!creating&&modpack===null&&deleting===null;
  useEffect(()=>acceptsModpacks?transport.onFilesDropped(paths=>{const pack=paths.find(isModpack);if(pack){setFolderError('');setModpack(pack);}else setFolderError('Drop a .mrpack or a CurseForge .zip here to import it.');}):undefined,[acceptsModpacks,transport]);
  const instances:MinecraftInstance[]=(snapshot?.instances??[]).filter(instance=>!deletedKeys.includes(instanceKey(instance)));
  const folderDetected=instances.some(instance=>instance.origin!=='native')||(snapshot?.issues.length??0)>0;
  const folderActionLabel=folderDetected?'Change folder':'Find instances';
  const selected=instances.find(instance=>instanceKey(instance)===selectedKey);
  const visible=selectInstances(instances,preferences,{query,filter,loader,group});
  const columns=instanceColumns.filter(column=>preferences.columns.includes(column.id));
  const tableWidth=81+preferences.widths.name+columns.reduce((total,column)=>total+preferences.widths[column.id],0);
  const resizeColumn=(id:InstanceResizableColumnId,width:number)=>setPreferences(current=>({...current,fixedName:id==='name'||current.fixedName,widths:{...current.widths,[id]:instanceColumnWidth(id,width)}}));
  const togglePreference=(key:'pinned'|'archived',instance:MinecraftInstance)=>{
    const identity=instanceKey(instance);
    setPreferences(current=>({...current,[key]:current[key].includes(identity)?current[key].filter(value=>value!==identity):[...current[key],identity]}));
  };
  const archive=(instance:MinecraftInstance)=>{
    const archived=preferences.archived.includes(instanceKey(instance));
    if(!archived&&!window.confirm(`Hide ${instance.name} from this list? Its files, worlds and settings will not be deleted. You can restore it from Archived.`))return;
    togglePreference('archived',instance);
    if(!archived)setSelectedKey(null);
  };
  const deleteInstance=async(instance:MinecraftInstance)=>{
    if(deletionInFlight.current||!snapshot)return;
    const key=instanceKey(instance),root=snapshot.instancesDirectory;
    deletionInFlight.current=true;setDeleting(key);
    try {
      if(!await deleteMinecraftInstance(transport,root,instance,()=>{setFolderError('');setDeletionNotice('');}))return;
      setDeletedKeys(current=>[...current,key]);
      setPreferences(current=>({...current,pinned:current.pinned.filter(value=>value!==key),archived:current.archived.filter(value=>value!==key)}));
      if(selectedKey===key)setSelectedKey(null);
      setDeletionNotice(`Moved ${instance.name} to Trash.`);
      const refreshed=await onRefresh(root);
      if(refreshed)setDeletedKeys(current=>current.filter(value=>value!==key));
    } catch(failure){setFolderError(String(failure));}
    finally{deletionInFlight.current=false;setDeleting(null);}
  };
  const sort=(column:InstancePreferences['sort']['column'])=>setPreferences(current=>({...current,sort:{column,direction:current.sort.column===column?(current.sort.direction==='asc'?'desc':'asc'):(column==='lastPlayed'?'desc':'asc')}}));
  const sortHeader=(column:InstanceColumn)=><th key={column.id} className="mc-resizable-column" aria-sort={preferences.sort.column===column.id?(preferences.sort.direction==='asc'?'ascending':'descending'):'none'}><button aria-describedby={resizeHelp} onClick={()=>sort(column.id)}>{column.label}{preferences.sort.column===column.id&&<span aria-hidden="true">{preferences.sort.direction==='asc'?'↑':'↓'}</span>}</button><span className="column-resize" role="separator" aria-label={`Resize ${column.label} column`} aria-describedby={resizeHelp} aria-orientation="vertical" aria-valuemin={column.min} aria-valuemax={column.max} aria-valuenow={preferences.widths[column.id]} tabIndex={0}
    onPointerDown={event=>{if(event.button!==0)return;event.preventDefault();event.stopPropagation();resizing.current={id:column.id,x:event.clientX,width:event.currentTarget.parentElement!.getBoundingClientRect().width};event.currentTarget.setPointerCapture(event.pointerId);}}
    onPointerMove={event=>{const drag=resizing.current;if(drag?.id===column.id)resizeColumn(column.id,drag.width+event.clientX-drag.x);}}
    onPointerUp={event=>{resizing.current=null;if(event.currentTarget.hasPointerCapture(event.pointerId))event.currentTarget.releasePointerCapture(event.pointerId);}}
    onPointerCancel={()=>{resizing.current=null;}} onLostPointerCapture={()=>{resizing.current=null;}}
    onClick={event=>event.stopPropagation()} onDoubleClick={()=>resizeColumn(column.id,column.width)}
    onKeyDown={event=>{if(!['ArrowLeft','ArrowRight','Home','End'].includes(event.key))return;event.preventDefault();const width=event.currentTarget.parentElement!.getBoundingClientRect().width;resizeColumn(column.id,event.key==='Home'?column.min:event.key==='End'?column.max:width+(event.key==='ArrowLeft'?-1:1)*(event.shiftKey?50:10));}}/></th>;
  const cell=(instance:MinecraftInstance,column:typeof columns[number]['id'])=>column==='lastPlayed'?lastPlayedLabel(instance.lastPlayed):column==='state'?<span className={`mc-status ${instanceState(instance)==='Needs review'?'warning':''}`}>{instanceState(instance)}</span>:column==='javaOverride'?javaLabel(instance):column==='source'?instanceOwner(instance):instance[column];
  const missingSelection=selectedKey!==null&&!selected&&snapshot!==null&&!loading;
  let previousGroup='';
  return <div className="minecraft-library" aria-busy={loading}>
    <section className={`mc-banner ${selected?`hero ${instanceTab!=='overview'?'compact':''}`:''}`} aria-label="Minecraft"><MinecraftLandscape/><h1>{selected?.name||'Minecraft'}</h1>{selected&&<button className="button small ghost mc-back" onClick={()=>{setSelectedKey(null);void refresh();}}><Back/>All instances</button>}</section>
    {(error||folderError)&&<div className="mc-error" role="alert"><span>{error||folderError}</span><button className="button small" disabled={loading||deleting!==null} onClick={()=>void refresh()}>Retry</button></div>}
    {deletionNotice&&<p className="mc-deletion-notice" role="status">{deletionNotice}</p>}
    {missingSelection&&<div className="mc-error" role="status"><span>This instance is no longer available in the selected folder.</span><button className="button small" onClick={()=>setSelectedKey(null)}>All instances</button></div>}
    {selected?<>
      <MinecraftWorkspace key={instanceKey(selected)} instance={selected} instancesDirectory={snapshot?.instancesDirectory||preferences.root||''} tab={instanceTab} onTabChange={setInstanceTab} onArchive={()=>archive(selected)} onChanged={refresh} onAdopted={result=>void createdElsewhere(result)} transport={transport}/>
    </>:<>
      <div className="mc-toolbar"><label className="search"><Search/><input ref={searchInput} aria-label="Search Minecraft instances" placeholder="Search instances" value={query} onChange={event=>setQuery(event.target.value)}/></label><button className="button icon" data-tooltip="Refresh instances" aria-label="Refresh instances" disabled={loading||deleting!==null} onClick={()=>void refresh()}><Refresh/></button><select className="mod-filter mc-loader-filter" aria-label="Filter by loader" value={loader} onChange={event=>setLoader(event.target.value)}><option value="all">All loaders</option>{[...new Set(instances.map(instance=>instance.loader))].sort().map(name=><option key={name}>{name}</option>)}</select><span className="spacer"/><button className="button" disabled={choosing||deleting!==null} onClick={()=>void connect()} data-tooltip="Choose a Prism or CurseForge instances folder">{choosing?'Choosing…':folderActionLabel}</button><button className="button" disabled={deleting!==null} onClick={()=>void chooseModpack()} data-tooltip="Import a .mrpack or a CurseForge .zip">Import modpack</button><button className="button primary" disabled={deleting!==null} onClick={()=>setCreating(true)}><Plus/>New instance</button><MinecraftAccountButton transport={transport}/></div>
      <nav className="mc-filters" aria-label="Instance filters">{[['all','All instances'],['pinned','Pinned'],['review','Needs review'],['archived','Archived']].map(([value,label])=><button key={value} className={filter===value?'active':''} aria-pressed={filter===value} onClick={()=>setFilter(value)}>{label}</button>)}<span className="spacer"/><select className="mc-group" aria-label="Group instances" value={group} onChange={event=>setGroup(event.target.value)}><option value="none">No grouping</option><option value="loader">By loader</option></select></nav>
      {snapshot&&!!snapshot.issues.length&&<details className="mc-discovery-issues"><summary>{snapshot.issues.length} {snapshot.issues.length===1?'instance needs':'instances need'} review</summary>{snapshot.issues.map(issue=><p key={`${issue.instanceId}:${issue.detail}`}><strong>{issue.instanceId}</strong> · {issue.detail}</p>)}</details>}
      <div className="mc-table-wrap"><div className="mc-table-scroll" role="region" aria-label="Minecraft instance table; scroll horizontally for additional columns" tabIndex={0} onKeyDown={event=>{if(event.target!==event.currentTarget||!['ArrowLeft','ArrowRight'].includes(event.key))return;event.preventDefault();event.currentTarget.scrollBy({left:event.key==='ArrowLeft'?-80:80});}}>
        <table className="mc-table" aria-label="Minecraft instances" style={{width:preferences.fixedName?tableWidth:'100%',minWidth:tableWidth}}>
          <colgroup><col style={{width:35}}/><col style={preferences.fixedName?{width:preferences.widths.name}:undefined}/>{columns.map(column=><col key={column.id} style={{width:preferences.widths[column.id]}}/>)}<col style={{width:46}}/></colgroup>
          <thead><tr><th className="mc-pin-column"><span data-tooltip="Pinned first">★</span></th>{sortHeader(instanceNameColumn)}{columns.map(column=>sortHeader(column))}<th className="mc-actions-column"><InstanceTableMenu label="Choose instance columns" icon={<Sliders/>} columns>{instanceColumns.map(column=><label key={column.id}><input type="checkbox" checked={preferences.columns.includes(column.id)} onChange={event=>{const checked=event.target.checked;setPreferences(current=>({...current,columns:checked?[...current.columns,column.id]:current.columns.filter(value=>value!==column.id)}));}}/>{column.label}</label>)}<small>Drag dividers to resize; double-click to reset.</small><button className="button small" onClick={()=>setPreferences(current=>({...current,widths:normaliseInstancePreferences().widths,fixedName:false}))}>Reset column widths</button></InstanceTableMenu></th></tr></thead><tbody>{visible.map(instance=>{
        const key=instanceKey(instance),heading=group==='loader'&&previousGroup!==instance.loader;previousGroup=instance.loader;
        return <InstanceRows key={key} instance={instance} heading={heading?instance.loader:null} columns={columns} pinned={preferences.pinned.includes(key)} archived={preferences.archived.includes(key)} onPin={()=>togglePreference('pinned',instance)} onOpen={()=>setSelectedKey(key)} onArchive={()=>archive(instance)} onDelete={()=>void deleteInstance(instance)} deleting={deleting===key} deleteDisabled={deleting!==null} cell={cell}/>;
      })}</tbody></table></div>
      <span id={resizeHelp} className="column-help">Drag column dividers to resize. Double-click resets a width. Arrow keys resize a focused divider; Shift changes the step to 50 pixels.</span>
      {!visible.length&&<div className="empty mc-empty" role="status"><strong>{loading?'Reading instances…':query||loader!=='all'?'No matching instances':filter==='archived'?'No archived instances':filter==='pinned'?'No pinned instances':filter==='review'?'No instances need review':'No Minecraft instances found'}</strong>{!loading&&filter==='all'&&!query&&loader==='all'&&<><span>Create one here, or use the ones you have in Prism or CurseForge.</span><button className="button primary" disabled={deleting!==null} onClick={()=>setCreating(true)}><Plus/>New instance</button><button className="button" disabled={choosing||deleting!==null} onClick={()=>void connect()}>{folderActionLabel}</button></>}</div>}</div>
      {snapshot&&<details className="mc-discovery-source"><summary>External instances folder</summary><code>{snapshot.instancesDirectory}</code>{preferences.root&&<button className="button small ghost" onClick={()=>changeRoot(null)}>Use default folder</button>}</details>}
    </>}
    {modpack!==null&&<ImportModpackDialog key={modpack} path={modpack} transport={transport} onCancel={()=>setModpack(null)} onImported={result=>void createdElsewhere(result)}/>}
    {creating&&<NewInstanceDialog transport={transport} onCancel={()=>setCreating(false)} onCreated={instance=>void created(instance)}/>}
  </div>;
}

type InstanceRowProps={instance:MinecraftInstance;heading:string|null;columns:typeof instanceColumns;pinned:boolean;archived:boolean;onPin:()=>void;onOpen:()=>void;onArchive:()=>void;onDelete:()=>void;deleting:boolean;deleteDisabled:boolean;cell:(instance:MinecraftInstance,column:typeof instanceColumns[number]['id'])=>ReactNode};
function InstanceRows({instance,heading,columns,pinned,archived,onPin,onOpen,onArchive,onDelete,deleting,deleteDisabled,cell}:InstanceRowProps) {
  const menuButton=useRef<HTMLButtonElement>(null);
  const openContextMenu=()=>{if(menuButton.current?.getAttribute('aria-expanded')!=='true')menuButton.current?.click();};
  return <>{heading&&<tr className="mc-group-heading"><td colSpan={columns.length+3}>{heading}</td></tr>}<tr data-minecraft-id={instance.gameId} onContextMenu={event=>{event.preventDefault();openContextMenu();}} onKeyDown={event=>{if(event.key==='ContextMenu'||(event.shiftKey&&event.key==='F10')){event.preventDefault();openContextMenu();}}}>
    <td><button className={`button icon ghost mc-pin ${pinned?'pinned':''}`} aria-label={`${pinned?'Unpin':'Pin'} ${instance.name}`} aria-pressed={pinned} onClick={onPin}><Star/></button></td>
    <td><button className="mc-instance" onClick={onOpen}><MinecraftCover/><span><strong data-tooltip={instance.name}>{instance.name}</strong><small data-tooltip={instance.instanceId}>{instance.instanceId}</small></span><OriginBadge instance={instance}/></button></td>
    {columns.map(column=><td key={column.id} data-tooltip={column.id==='lastPlayed'?lastPlayedLabel(instance.lastPlayed,true):column.id==='state'?instanceState(instance):column.id==='javaOverride'?javaLabel(instance):column.id==='source'?instanceOwner(instance):instance[column.id]}>{cell(instance,column.id)}</td>)}
    <td><InstanceTableMenu label={`Actions for ${instance.name}`} icon="···" buttonRef={menuButton}><button onClick={onOpen}>Open instance</button><button onClick={onPin}>{pinned?'Unpin':'Pin'}</button><button onClick={onOpen}>Manage loadout</button><button onClick={onArchive}>{archived?'Restore to list':'Archive from list'}</button><button className="danger-text" disabled={deleteDisabled} onClick={onDelete}>{deleting?'Moving to Trash…':'Delete instance…'}</button></InstanceTableMenu></td>
  </tr></>;
}
