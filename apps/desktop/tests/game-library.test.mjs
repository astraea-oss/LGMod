import {test} from 'node:test';
import assert from 'node:assert/strict';
import {gameLibraryEntries} from '../src/game-library.mjs';

test('the game library contains no Minecraft before discovery or after an empty/failed scan', () => {
  const game = {gameId: 'steam:1091500', name: 'Cyberpunk 2077'};
  for (const scan of [null, {instances: [], issues: []}, {instances: [], issues: [{instanceId: 'unknown', detail: 'Invalid metadata'}]}]) {
    assert.deepEqual(gameLibraryEntries([game], scan).map(entry => entry.id), [game.gameId]);
    assert.deepEqual(gameLibraryEntries([], scan), []);
  }
});

test('discovered Minecraft joins the same sorted library once, independently of mod state', () => {
  const games = [{gameId: 'steam:20', name: 'Zoo'}, {gameId: 'steam:1091500', name: 'Cyberpunk 2077'}];
  const scan = {instances: [{gameId: 'prism:a'}, {gameId: 'prism:b'}], issues: []};
  const entries = gameLibraryEntries(games, scan);
  assert.deepEqual(entries.map(entry => entry.name), ['Cyberpunk 2077', 'Minecraft', 'Zoo']);
  assert.equal(entries.filter(entry => entry.kind === 'minecraft').length, 1);
  assert.equal(entries[0].game, games[1]);
  assert.deepEqual(games.map(game => game.name), ['Zoo', 'Cyberpunk 2077']);
});

test('a genuine external Minecraft profile is visible without native Prism metadata', () => {
  const scan = {instances: [], externalInstallations: [{name:'Existing pack', source:'CurseForge'}], issues: []};
  assert.deepEqual(gameLibraryEntries([], scan).map(entry => entry.id), ['family:minecraft']);
});
