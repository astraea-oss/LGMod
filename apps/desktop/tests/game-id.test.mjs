import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {isGameId} from '../src/game-id.mjs';
test('UI accepts canonical namespaces and never aliases numeric Prism folders to Steam',()=>{
 for(const id of ['steam:1091500','steam:18446744073709551615','prism:1091500','prism:My pack 日本語','prism:26.3(1)'])assert(isGameId(id),id);
 for(const id of [1091500,'1091500','steam:0','steam:01','steam:18446744073709551616','prism:','prism:..','prism:../escape','prism:-option','prism:a:b','prism:a\\b','prism:a\u0085b','prism:'+'界'.repeat(67),'family:minecraft'])assert(!isGameId(id),String(id));
});
test('desktop actions pass their game context and scoped output uses daemon-owned sessions',()=>{
 const app=readFileSync(new URL('../src/App.tsx',import.meta.url),'utf8');
 for(const command of ['preview_archive','start_import','prepare_mods','activate_mods','launch_modded','set_all_mods_enabled','apply_mod_configuration','reset_owner_settings','retained_outputs','preview_retained_file','verify_generation']){
  const calls=app.split('\n').filter(line=>line.includes('"'+command+'"'));
  assert(calls.length>0,command);assert(calls.every(line=>line.includes('gameId: actionGameId')),command+' lacks context');
 }
 const bridge=readFileSync(new URL('../src-tauri/src/lib.rs',import.meta.url),'utf8');
 assert(bridge.includes('inventory_for_sessions(&paths, &ids)'));
 assert(bridge.includes('ids.contains(&session_id)'));
 assert(bridge.includes('game_id: GameId'));
});
