import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {minecraftModRows,normaliseMinecraftModColumns,selectMinecraftMods,minecraftModColumns,defaultMinecraftModColumns} from '../src/minecraft-mods.mjs';
import {reorderModColumns,nextModSort} from '../src/mod-columns.mjs';
const mod=(name,id,version,bundled=false)=>({name,id,version,bundled,loader:'neo_forge',dependencies:[]});
const fixture={inventory:{jars:[{path:'/prism/a.jar',filename:'a.jar',enabled:true,issues:[],mods:[mod('Nested','lib','999',true),mod('Alpha','alpha','2')]},{path:'/store/b.jar',filename:'b.jar',enabled:false,issues:[],mods:[mod('Beta','beta','10')]}]},managedMods:[{id:'managed-b',source:'/store/b.jar',filename:'b.jar',enabled:false,kind:'mods',mods:[mod('Beta','beta','10')]},{id:'pack',source:'/store/pack.zip',filename:'pack.zip',enabled:true,kind:'resourcepacks',mods:[]}]};
test('one row per file uses primary metadata and preserves Prism versus LGMod ownership',()=>{
 const rows=minecraftModRows(fixture);
 assert.equal(rows.length,3);
 assert.equal(rows[0].name,'Alpha');assert.equal(rows[0].version,'2');assert.equal(rows[0].type,'NeoForge');assert.equal(rows[0].modId,'alpha');
 assert.equal(rows[0].managed,false);assert.equal(rows[0].owner,'Prism');assert.equal(rows[0].source,'Not checked');assert.equal(rows[0].id,'external:a.jar');
 assert.equal(rows[1].id,'managed-b');assert.equal(rows[1].managed,true);assert.equal(rows[1].owner,'LGMod');assert.equal(rows[1].source,'Not checked');
 assert.equal(rows[2].type,'Resource pack');assert.equal(rows[2].name,'pack.zip');
});
test('Modrinth source states are separate from ownership and never replace local mod names or versions',()=>{
 const snapshot=structuredClone(fixture);
 snapshot.modrinthSources={
  'external:a.jar':{checkedAt:100,version:{projectTitle:'Official project title',versionNumber:'published-3',projectId:'Project1'},error:null},
  'managed-b':{checkedAt:100,version:null,error:null},
 };
 const before=JSON.stringify(snapshot),rows=minecraftModRows(snapshot);
 assert.equal(rows[0].source,'Modrinth');assert.equal(rows[0].owner,'Prism');assert.equal(rows[0].name,'Alpha');assert.equal(rows[0].version,'2');
 assert.equal(rows[1].source,'Unidentified');assert.equal(rows[1].owner,'LGMod');
 assert.deepEqual(selectMinecraftMods(rows,null,{filter:'unidentified'}).map(row=>row.id),['managed-b']);
 assert.equal(selectMinecraftMods(rows,null,{query:'Official project title'})[0].id,'external:a.jar');
 assert.equal(selectMinecraftMods(rows,null,{query:'published-3'})[0].id,'external:a.jar');
 assert.equal(JSON.stringify(snapshot),before);
 snapshot.modrinthSources['managed-b'].error='HTTP 503';
 assert.equal(minecraftModRows(snapshot)[1].source,'Unavailable');
 snapshot.modrinthSources['external:a.jar'].error='Refresh failed';
 assert.equal(minecraftModRows(snapshot)[0].source,'Modrinth');
});
test('Minecraft uses shared natural sorting with enabled filters and technical-name search',()=>{
 const rows=minecraftModRows(fixture),before=JSON.stringify(rows);
 assert.deepEqual(selectMinecraftMods(rows,{column:'version',direction:'asc'}).map(row=>row.id),['external:a.jar','managed-b','pack']);
 assert.deepEqual(selectMinecraftMods(rows,{column:'version',direction:'desc'}).map(row=>row.id),['managed-b','external:a.jar','pack']);
 assert.equal(selectMinecraftMods(rows,null,{filter:'disabled'})[0].id,'managed-b');
 assert.equal(selectMinecraftMods(rows,null,{query:'lib'})[0].name,'Alpha');
 assert.equal(selectMinecraftMods(rows,null,{query:'b.jar'})[0].name,'Beta');
 assert.equal(JSON.stringify(rows),before);
});
test('Minecraft column order, widths and sorting use the same saved preference rules',()=>{
 let prefs=normaliseMinecraftModColumns({visible:['name','filename','state'],widths:{filename:310},sort:{column:'filename',direction:'desc'}});
 prefs=reorderModColumns(prefs,'state','name',false,minecraftModColumns,defaultMinecraftModColumns);
 const reloaded=normaliseMinecraftModColumns(JSON.parse(JSON.stringify(prefs)));
 assert.deepEqual(reloaded.visible,['state','name','filename']);assert.equal(reloaded.widths.filename,310);assert.deepEqual(reloaded.sort,{column:'filename',direction:'desc'});
 assert.deepEqual(nextModSort(null,'name'),{column:'name',direction:'asc'});
 assert.deepEqual(normaliseMinecraftModColumns().visible,defaultMinecraftModColumns);
 assert(!minecraftModColumns.some(column=>['installed','category','files'].includes(column.id)));
});
test('both mod screens use the same table component and Minecraft uses atomic bulk IPC',()=>{
 const app=readFileSync(new URL('../src/App.tsx',import.meta.url),'utf8');
 const minecraft=readFileSync(new URL('../src/MinecraftWorkspace.tsx',import.meta.url),'utf8');
 assert(app.includes('<ModTable '));assert(minecraft.includes('<ModTable '));
 assert(!minecraft.includes('mc-installed-mods'));assert(!minecraft.includes('className="mc-configurations"'));
 assert(minecraft.includes("action('enable_all',{enabled:enabledCount!==allRows.length})"));
});
test('legacy metadata keeps review warnings visible and does not present synthetic hook keys as mod IDs',()=>{
 const snapshot={inventory:{jars:[{path:'/old/opti.jar',filename:'opti.jar',enabled:true,issues:[],mods:[{id:'legacy_tweaker.example.Tweak',name:'OptiFine',version:'HD_U_C5',loader:'forge',dependencies:[],legacyForge:{kind:'tweaker',warnings:['Runtime compatibility requires review']}}]},{path:'/old/plain.jar',filename:'plain.jar',enabled:true,issues:[],mods:[{id:'plain',name:'Plain',version:'unresolved',loader:'forge',dependencies:[],legacyForge:{kind:'metadata_only',warnings:['No verified entry point']}}]}]}};
 const rows=minecraftModRows(snapshot);
 assert.equal(rows[0].name,'OptiFine');assert.equal(rows[0].type,'Forge tweaker');assert.equal(rows[0].modId,'');assert.deepEqual(rows[0].issues,['Runtime compatibility requires review']);
 assert.equal(rows[1].modId,'plain');assert.equal(rows[1].version,'');assert.equal(rows[1].type,'Forge');
 assert.deepEqual(snapshot.inventory.jars[0].issues,[],'presentation must not mutate retained diagnostics');
});
