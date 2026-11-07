import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {instanceKey,instanceState,lastPlayedLabel,normaliseInstancePreferences,selectInstances,instanceColumns,instanceNameColumn,instanceColumnWidth} from '../src/minecraft-library.mjs';
const pack=(id,name,extra={})=>({gameId:`prism:${id}`,instanceId:id,name,instanceDirectory:`/prism/instances/${id}`,gameDirectory:`/prism/instances/${id}/minecraft`,minecraftVersion:'26.3',loader:'Fabric',loaderVersion:'0.19.5',javaOverride:'',warnings:[],canImport:false,canLaunch:false,...extra});
test('Prism identities, not display names or bare numeric IDs, scope view state',()=>{
  const a=pack('1091500','Same name'),b=pack('b','Same name'),other=pack('1091500','Same name',{instanceDirectory:'/another/instances/1091500'});
  assert.notEqual(instanceKey(a),instanceKey(b));assert.notEqual(instanceKey(a),instanceKey(other));
  const prefs=normaliseInstancePreferences({archived:[instanceKey(a)]});
  assert.deepEqual(selectInstances([a,b,other],prefs),[other,b]);
  assert.deepEqual(selectInstances([a,b,other],prefs,{filter:'archived'}),[a]);
});
test('view preferences tolerate corrupt/old storage and cannot enable import or launch',()=>{
  assert.deepEqual(normaliseInstancePreferences(null),normaliseInstancePreferences());
  const prefs=normaliseInstancePreferences({root:'relative',columns:['not-a-column','loader','loader'],pinned:[2,'a','a'],sort:{column:'unknown',direction:'arbitrary'},canImport:true,canLaunch:true});
  assert.equal(prefs.root,null);assert.deepEqual(prefs.columns,['loader','lastPlayed']);assert.deepEqual(prefs.pinned,['a']);assert.deepEqual(prefs.sort,{column:'name',direction:'asc'});
  assert.equal('canLaunch' in prefs,false);assert.equal('canImport' in prefs,false);
});
test('search, loader, review, pinning and archive filters compose without mutating discovery',()=>{
  const a=pack('a','Zoo'),b=pack('b','Alpha',{loader:'NeoForge'}),c=pack('c','Review',{gameDirectory:'',warnings:['Missing game directory']});
  const input=[a,b,c],before=JSON.stringify(input),prefs=normaliseInstancePreferences({pinned:[instanceKey(a)]});
  assert.deepEqual(selectInstances(input,prefs).map(p=>p.name),['Zoo','Alpha','Review']);
  assert.deepEqual(selectInstances(input,prefs,{query:'26.3',loader:'NeoForge'}),[b]);
  assert.deepEqual(selectInstances(input,prefs,{filter:'review'}),[c]);
  assert.deepEqual(selectInstances(input,prefs,{filter:'pinned'}),[a]);
  assert.equal(instanceState(a),'External');assert.equal(instanceState(c),'Needs review');
  assert.equal(JSON.stringify(input),before);
});
test('headers sort actual metadata naturally in either direction within pin/group boundaries',()=>{
  const instances=[pack('2','Pack 2',{minecraftVersion:'1.20.1'}),pack('10','Pack 10',{minecraftVersion:'26.3'})];
  const prefs=normaliseInstancePreferences();
  assert.equal(selectInstances(instances,prefs)[0].name,'Pack 2');
  prefs.sort={column:'minecraftVersion',direction:'desc'};
  assert.equal(selectInstances(instances,prefs)[0].name,'Pack 10');
  prefs.sort={column:'minecraftVersion',direction:'asc'};
  assert.equal(selectInstances(instances,prefs)[0].name,'Pack 2');
});
test('last played sorts timestamps chronologically, keeps missing history last and respects pinning',()=>{
  const old=pack('old','Old',{lastPlayed:1792535226}),recent=pack('recent','Recent',{lastPlayed:1792621626});
  const unknown=pack('unknown','Unknown'),zero=pack('zero','Zero',{lastPlayed:0});
  const prefs=normaliseInstancePreferences({sort:{column:'lastPlayed',direction:'desc'}});
  assert.deepEqual(selectInstances([unknown,old,zero,recent],prefs),[recent,old,unknown,zero]);
  prefs.sort.direction='asc';
  assert.deepEqual(selectInstances([unknown,old,zero,recent],prefs),[old,recent,unknown,zero]);
  prefs.pinned=[instanceKey(unknown)];
  assert.deepEqual(selectInstances([old,recent,unknown],prefs),[unknown,old,recent]);
});
test('existing column choices gain Last played once, and hiding it survives restart',()=>{
  const prefs=normaliseInstancePreferences({columns:['loader'],sort:{column:'name',direction:'desc'}});
  assert.deepEqual(prefs.columns,['loader','lastPlayed']);
  prefs.columns=['loader'];
  assert.deepEqual(normaliseInstancePreferences(JSON.parse(JSON.stringify(prefs))).columns,['loader']);
  assert.deepEqual(prefs.sort,{column:'name',direction:'desc'});
});
test('instance widths survive restart and hidden columns without altering library choices',()=>{
  const input={root:'/custom/instances',columns:['loader'],lastPlayedColumnKnown:true,pinned:['chosen'],archived:['old'],sort:{column:'lastPlayed',direction:'desc'},fixedName:true,widths:{name:375,loader:165,lastPlayed:210}};
  const prefs=normaliseInstancePreferences(input);
  assert.equal(prefs.widths.name,375);assert.equal(prefs.widths.loader,165);assert.equal(prefs.widths.lastPlayed,210);
  assert.equal(prefs.fixedName,true);
  assert.deepEqual(normaliseInstancePreferences(JSON.parse(JSON.stringify(prefs))),prefs);
  for(const key of ['root','columns','pinned','archived','sort'])assert.deepEqual(prefs[key],input[key]);
  const legacy=normaliseInstancePreferences({columns:['loader'],lastPlayedColumnKnown:true});
  assert.equal(legacy.widths.name,instanceNameColumn.width);assert.equal(legacy.fixedName,false);
  for(const column of instanceColumns)assert.equal(legacy.widths[column.id],column.width);
});
test('instance widths reject invalid storage and stay within usable bounds',()=>{
  const prefs=normaliseInstancePreferences({fixedName:'true',widths:{name:-1,loader:9999,lastPlayed:'200',state:Infinity,source:null,unknown:500}});
  assert.equal(prefs.fixedName,false);assert.equal(prefs.widths.name,instanceNameColumn.min);
  assert.equal(prefs.widths.loader,instanceColumns.find(column=>column.id==='loader').max);
  for(const id of ['lastPlayed','state','source'])assert.equal(prefs.widths[id],instanceColumns.find(column=>column.id===id).width);
  assert.equal('unknown' in prefs.widths,false);
  assert.equal(instanceColumnWidth('name',245.7),246);
  assert.equal(instanceColumnWidth('name',NaN),instanceNameColumn.width);
});
test('missing or invalid play history has no fabricated date',()=>{
  for(const value of [undefined,0,-1,NaN,Infinity,253402300800]) {
    assert.equal(lastPlayedLabel(value),'—');
    assert.equal(lastPlayedLabel(value,true),'No play history recorded');
  }
  assert.match(lastPlayedLabel(1792535226),/2026/);
});
test('external profile view state stays distinct from a native Prism instance at the same path',()=>{
  const native=pack('existing','Pack');
  const {gameId,...external}=native;
  external.source='CurseForge';external.canImport=false;external.canLaunch=false;
  assert.notEqual(instanceKey(native),instanceKey(external));
  assert.deepEqual(selectInstances([external],normaliseInstancePreferences(),{query:'Pack'}),[external]);
});
test('Minecraft has its own workspace and cannot inherit CP77 drag/import actions',()=>{
  const app=readFileSync(new URL('../src/App.tsx',import.meta.url),'utf8');
  assert.match(app,/const integrated = !minecraftSelected &&/);
  assert.match(app,/if \(minecraftSelected\) return <MinecraftLibrary/);
  assert.match(app,/const allowed = section === "library" && integrated && healthy/);
  assert.match(app,/section === "library" && selectedGameId === "family:minecraft"\) return/);
  const view=readFileSync(new URL('../src/MinecraftLibrary.tsx',import.meta.url),'utf8');
  assert(!/invoke[^\n]*(?:import_archive|prepare_mods|launch_modded|activate_mods|set_mod_enabled)/.test(view));
  assert.match(view,/<MinecraftLandscape\/><h1>\{selected\?\.name\|\|'Minecraft'\}<\/h1>/);
  assert(!view.includes('One game. Many instances.'));
  assert(!view.includes('Your packs, side by side.'));
});
