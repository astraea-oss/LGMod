import {normaliseModColumns,sortModRows} from './mod-columns.mjs';
export const minecraftModColumns=[
 {id:'name',label:'Name',width:240,min:140,max:900},
 {id:'version',label:'Version',width:140,min:70,max:360},
 {id:'type',label:'Type',width:110,min:80,max:260},
 {id:'source',label:'Source',width:110,min:80,max:260},
 {id:'state',label:'State',width:110,min:80,max:260},
 {id:'filename',label:'Filename',width:220,min:100,max:600},
 {id:'modId',label:'Mod ID',width:180,min:100,max:600},
];
export const defaultMinecraftModColumns=['name','version','type','source'];
export const normaliseMinecraftModColumns=value=>normaliseModColumns(value,minecraftModColumns,defaultMinecraftModColumns);
const loaders={neo_forge:'NeoForge',forge:'Forge',fabric:'Fabric',quilt:'Quilt'};
export function minecraftModRows(snapshot) {
 const imports=new Map((snapshot?.managedMods||[]).map(mod=>[mod.source,mod]));
 const rows=[...(snapshot?.inventory.jars||[]).map(jar=>({...jar,id:imports.get(jar.path)?.id||`external:${jar.filename}`,kind:'mods',managed:imports.has(jar.path)})),...(snapshot?.managedMods||[]).filter(mod=>mod.kind!=='mods').map(mod=>({...mod,managed:true,issues:[]}))];
 return rows.map(row=>{
  const primary=row.mods.find(mod=>!mod.bundled)||row.mods[0];
  const legacy=primary?.legacyForge;
  const hook=legacy?.kind==='coremod'||legacy?.kind==='tweaker';
  const issues=[...new Set([...(row.issues||[]),...row.mods.flatMap(mod=>mod.legacyForge?.warnings||[])])];
  const modrinth=snapshot?.modrinthSources?.[row.id]||null;
  const sourceStatus=modrinth?.version?'identified':modrinth?.error?'unavailable':modrinth?.checkedAt?'unmatched':'unchecked';
  const source=row.kind!=='mods'?'Local file':({identified:'Modrinth',unavailable:'Unavailable',unmatched:'Unidentified',unchecked:'Not checked'})[sourceStatus];
  return {...row,issues,name:primary?.name||row.filename,version:primary?.version==='unresolved'?'':primary?.version||'',type:row.kind==='mods'?(hook?(legacy.kind==='tweaker'?'Forge tweaker':'Forge core plugin'):loaders[primary?.loader]||'Unclassified'):row.kind==='resourcepacks'?'Resource pack':'Shader pack',source,owner:row.managed?'LGMod':'Prism',sourceStatus,modrinth,modId:row.mods.filter(mod=>(!mod.bundled||mod===primary)&&!['coremod','tweaker'].includes(mod.legacyForge?.kind)).map(mod=>mod.id).join(', ')};
 });
}
export function selectMinecraftMods(rows,sort,{query='',filter='all'}={}) {
 const search=query.trim().toLocaleLowerCase();
 const selected=rows.filter(row=>(filter==='enabled'?row.enabled:filter==='disabled'?!row.enabled:filter==='unidentified'?row.kind==='mods'&&row.sourceStatus!=='identified':true)&&[row.name,row.filename,row.modrinth?.version?.projectTitle,row.modrinth?.version?.versionNumber,...row.mods.flatMap(mod=>[mod.name,mod.id])].join(' ').toLocaleLowerCase().includes(search));
 return sortModRows(selected,sort,row=>sort.column==='state'?Number(row.enabled):row[sort.column]||null);
}
