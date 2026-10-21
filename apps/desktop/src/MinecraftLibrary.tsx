import {open} from '@tauri-apps/plugin-dialog';
import {useEffect,useRef,useState,type ReactNode} from 'react';
import {MinecraftCover,MinecraftLandscape} from './MinecraftArt';
import {instanceColumns,instanceKey,instanceState,lastPlayedLabel,normaliseInstancePreferences,selectInstances,type MinecraftEntry,type MinecraftSnapshot,type InstancePreferences} from './minecraft-library.mjs';
import './minecraft.css';
import {MinecraftWorkspace} from './MinecraftWorkspace';

const preferenceKey='lgmod.minecraftLibrary.v1';
function Glyph({children}: {children: ReactNode}) {return <svg className="icon" width="15" height="15" viewBox="0 0 24 24" aria-hidden="true">{children}</svg>;}
const Search=()=> <Glyph><circle cx="10.5" cy="10.5" r="6.5"/><path d="m16 16 4 4"/></Glyph>;
const Plus=()=> <Glyph><path d="M12 5v14M5 12h14"/></Glyph>;
const Refresh=()=> <Glyph><path d="M20 11a8 8 0 1 0-2 6M20 4v7h-7"/></Glyph>;
const Back=()=> <Glyph><path d="m10 5-7 7 7 7M3 12h17"/></Glyph>;
const Star=()=> <Glyph><path d="m12 3 2.8 5.7 6.2.9-4.5 4.4 1.1 6.2-5.6-3-5.6 3 1.1-6.2L3 9.6l6.2-.9Z"/></Glyph>;
const Sliders=()=> <Glyph><path d="M5 3v18M12 3v18M19 3v18"/><path d="M2 8h6M9 16h6M16 9h6"/></Glyph>;

export function MinecraftLibrary({snapshot,loading,error,onRefresh}: {
  snapshot: MinecraftSnapshot|null; loading: boolean; error: string;
  onRefresh: (root?: string|null)=>Promise<MinecraftSnapshot|null>;
}) {
  const [preferences,setPreferences]=useState<InstancePreferences>(()=>{
    try{return normaliseInstancePreferences(JSON.parse(localStorage.getItem(preferenceKey)||'null'));}
    catch{return normaliseInstancePreferences();}
  });
  const [folderError,setFolderError]=useState('');
  const [query,setQuery]=useState(''),[filter,setFilter]=useState('all'),[loader,setLoader]=useState('all'),[group,setGroup]=useState('none');
  const [selectedKey,setSelectedKey]=useState<string|null>(null);
  const [instanceTab,setInstanceTab]=useState('overview');
  useEffect(()=>setInstanceTab('overview'),[selectedKey]);
  const searchInput=useRef<HTMLInputElement>(null);
  const [choosing,setChoosing]=useState(false);
  const refresh=()=>onRefresh(preferences.root);
  useEffect(()=>{
    try{localStorage.setItem(preferenceKey,JSON.stringify(preferences));}catch{/* Storage failure must not prevent read-only browsing. */}
  },[preferences]);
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
      const directory=await open({directory:true,multiple:false,title:'Choose instances folder'});
      if(typeof directory==='string') {
        if(directory===preferences.root)await refresh();
        else changeRoot(directory);
      }
    } catch(failure){setFolderError(String(failure));}
    finally{setChoosing(false);}
  };
  const instances:MinecraftEntry[]=[...(snapshot?.instances??[]),...(snapshot?.externalInstallations??[])];
  const folderDetected=instances.length>0||(snapshot?.issues.length??0)>0;
  const folderActionLabel=folderDetected?'Change folder':'Find instances';
  const selected=instances.find(instance=>instanceKey(instance)===selectedKey);
  const visible=selectInstances(instances,preferences,{query,filter,loader,group});
  const columns=instanceColumns.filter(column=>preferences.columns.includes(column.id));
  const togglePreference=(key:'pinned'|'archived',instance:MinecraftEntry)=>{
    const identity=instanceKey(instance);
    setPreferences(current=>({...current,[key]:current[key].includes(identity)?current[key].filter(value=>value!==identity):[...current[key],identity]}));
  };
  const archive=(instance:MinecraftEntry)=>{
    const archived=preferences.archived.includes(instanceKey(instance));
    if(!archived&&!window.confirm(`Hide ${instance.name} from this list? Its files, worlds and settings will not be deleted. You can restore it from Archived.`))return;
    togglePreference('archived',instance);
    if(!archived)setSelectedKey(null);
  };
  const sort=(column:InstancePreferences['sort']['column'])=>setPreferences(current=>({...current,sort:{column,direction:current.sort.column===column?(current.sort.direction==='asc'?'desc':'asc'):(column==='lastPlayed'?'desc':'asc')}}));
  const sortHeader=(label:string,column:InstancePreferences['sort']['column'],width?:number)=><th key={column} style={width?{width}:undefined} aria-sort={preferences.sort.column===column?(preferences.sort.direction==='asc'?'ascending':'descending'):'none'}><button onClick={()=>sort(column)}>{label}{preferences.sort.column===column&&<span aria-hidden="true">{preferences.sort.direction==='asc'?'↑':'↓'}</span>}</button></th>;
  const cell=(instance:MinecraftEntry,column:typeof columns[number]['id'])=>column==='lastPlayed'?lastPlayedLabel(instance.lastPlayed):column==='state'?<span className={`mc-status ${instanceState(instance)==='Needs review'?'warning':''}`}>{instanceState(instance)}</span>:column==='javaOverride'?(instance.javaOverride||'Managed externally'):column==='source'?('source' in instance?instance.source:'Prism'):instance[column];
  const missingSelection=selectedKey!==null&&!selected&&snapshot!==null&&!loading;
  let previousGroup='';
  return <div className="minecraft-library" aria-busy={loading}>
    <section className={`mc-banner ${selected?`hero ${instanceTab!=='overview'?'compact':''}`:''}`} aria-label="Minecraft"><MinecraftLandscape/><h1>{selected?.name||'Minecraft'}</h1>{selected&&<button className="button small ghost mc-back" onClick={()=>{setSelectedKey(null);void refresh();}}><Back/>All instances</button>}</section>
    {(error||folderError)&&<div className="mc-error" role="alert"><span>{error||folderError}</span><button className="button small" disabled={loading} onClick={()=>void refresh()}>Retry</button></div>}
    {missingSelection&&<div className="mc-error" role="status"><span>This instance is no longer available in the selected folder.</span><button className="button small" onClick={()=>setSelectedKey(null)}>All instances</button></div>}
    {selected?<>
      {'gameId' in selected
        ? <MinecraftWorkspace key={instanceKey(selected)} instance={selected} instancesDirectory={snapshot?.instancesDirectory||preferences.root||''} tab={instanceTab} onTabChange={setInstanceTab} onArchive={()=>archive(selected)}/>
        : <section className="mc-overview"><p className="muted">This profile is managed externally. Editing and launch through LGMod are unavailable for this profile format.</p><dl className="mc-facts"><div><dt>Source</dt><dd>{selected.source}</dd></div><div><dt>Minecraft</dt><dd>{selected.minecraftVersion}</dd></div><div><dt>Loader</dt><dd>{selected.loader}{selected.loaderVersion?` · ${selected.loaderVersion}`:''}</dd></div><div><dt>Game directory</dt><dd>{selected.gameDirectory}</dd></div></dl></section>}
    </>:<>
      <div className="mc-toolbar"><label className="search"><Search/><input ref={searchInput} aria-label="Search Minecraft instances" placeholder="Search instances" value={query} onChange={event=>setQuery(event.target.value)}/></label><button className="button icon" data-tooltip="Refresh instances" aria-label="Refresh instances" disabled={loading} onClick={()=>void refresh()}><Refresh/></button><select className="mod-filter mc-loader-filter" aria-label="Filter by loader" value={loader} onChange={event=>setLoader(event.target.value)}><option value="all">All loaders</option>{[...new Set(instances.map(instance=>instance.loader))].sort().map(name=><option key={name}>{name}</option>)}</select><span className="spacer"/><button className={`button ${folderDetected?'':'primary'}`} disabled={choosing} onClick={()=>void connect()} data-tooltip="Choose an instances folder">{!folderDetected&&<Plus/>}{choosing?'Choosing…':folderActionLabel}</button></div>
      <nav className="mc-filters" aria-label="Instance filters">{[['all','All instances'],['pinned','Pinned'],['review','Needs review'],['archived','Archived']].map(([value,label])=><button key={value} className={filter===value?'active':''} aria-pressed={filter===value} onClick={()=>setFilter(value)}>{label}</button>)}<span className="spacer"/><select className="mc-group" aria-label="Group instances" value={group} onChange={event=>setGroup(event.target.value)}><option value="none">No grouping</option><option value="loader">By loader</option></select></nav>
      {snapshot&&!!snapshot.issues.length&&<details className="mc-discovery-issues"><summary>{snapshot.issues.length} {snapshot.issues.length===1?'instance needs':'instances need'} review</summary>{snapshot.issues.map(issue=><p key={issue.instanceId}><strong>{issue.instanceId}</strong> · {issue.detail}</p>)}</details>}
      <div className="mc-table-wrap"><table className="mc-table" aria-label="Minecraft instances"><thead><tr><th className="mc-pin-column"><span data-tooltip="Pinned first">★</span></th>{sortHeader('Instance','name')}{columns.map(column=>sortHeader(column.label,column.id,column.width))}<th className="mc-actions-column"><details className="mc-column-options"><summary data-tooltip="Choose instance columns" aria-label="Choose instance columns"><Sliders/></summary><div>{instanceColumns.map(column=><label key={column.id}><input type="checkbox" checked={preferences.columns.includes(column.id)} onChange={event=>{const checked=event.target.checked;setPreferences(current=>({...current,columns:checked?[...current.columns,column.id]:current.columns.filter(value=>value!==column.id)}));}}/>{column.label}</label>)}</div></details></th></tr></thead><tbody>{visible.map(instance=>{
        const key=instanceKey(instance),heading=group==='loader'&&previousGroup!==instance.loader;previousGroup=instance.loader;
        return <InstanceRows key={key} instance={instance} heading={heading?instance.loader:null} columns={columns} pinned={preferences.pinned.includes(key)} archived={preferences.archived.includes(key)} onPin={()=>togglePreference('pinned',instance)} onOpen={()=>setSelectedKey(key)} onArchive={()=>archive(instance)} cell={cell}/>;
      })}</tbody></table>
      {!visible.length&&<div className="empty mc-empty" role="status"><strong>{loading?'Reading instances…':query||loader!=='all'?'No matching instances':filter==='archived'?'No archived instances':filter==='pinned'?'No pinned instances':filter==='review'?'No instances need review':'No Minecraft instances found'}</strong>{!loading&&filter==='all'&&!query&&loader==='all'&&<button className="button" disabled={choosing} onClick={()=>void connect()}>{folderActionLabel}</button>}</div>}</div>
      {snapshot&&<details className="mc-discovery-source"><summary>Instances folder</summary><code>{snapshot.instancesDirectory}</code>{preferences.root&&<button className="button small ghost" onClick={()=>changeRoot(null)}>Use default folder</button>}</details>}
    </>}
  </div>;
}

type InstanceRowProps={instance:MinecraftEntry;heading:string|null;columns:typeof instanceColumns;pinned:boolean;archived:boolean;onPin:()=>void;onOpen:()=>void;onArchive:()=>void;cell:(instance:MinecraftEntry,column:typeof instanceColumns[number]['id'])=>ReactNode};
function InstanceRows({instance,heading,columns,pinned,archived,onPin,onOpen,onArchive,cell}:InstanceRowProps) {
  return <>{heading&&<tr className="mc-group-heading"><td colSpan={columns.length+3}>{heading}</td></tr>}<tr data-minecraft-id={'gameId' in instance?instance.gameId:instance.instanceDirectory}>
    <td><button className={`button icon ghost mc-pin ${pinned?'pinned':''}`} aria-label={`${pinned?'Unpin':'Pin'} ${instance.name}`} aria-pressed={pinned} onClick={onPin}><Star/></button></td>
    <td><button className="mc-instance" onClick={onOpen}><MinecraftCover/><span><strong>{instance.name}</strong><small data-tooltip={instance.instanceId}>{instance.instanceId}</small></span></button></td>
    {columns.map(column=><td key={column.id} data-tooltip={column.id==='lastPlayed'?lastPlayedLabel(instance.lastPlayed,true):column.id==='state'?instanceState(instance):column.id==='javaOverride'?(instance.javaOverride||'Managed externally'):column.id==='source'?('source' in instance?instance.source:'Prism'):instance[column.id]}>{cell(instance,column.id)}</td>)}
    <td><details className="mc-row-menu"><summary aria-label={`Actions for ${instance.name}`}>···</summary><div><button onClick={onOpen}>Open instance</button><button onClick={onPin}>{pinned?'Unpin':'Pin'}</button>{'gameId' in instance&&<button onClick={onOpen}>Manage loadout</button>}<button onClick={onArchive}>{archived?'Restore to list':'Archive from list'}</button></div></details></td>
  </tr></>;
}
