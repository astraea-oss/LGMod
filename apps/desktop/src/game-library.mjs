// A family entry exists only when discovery returned a readable installation.
// Failed/unfinished scans and arbitrary folders with errors are not games.
export function gameLibraryEntries(games, minecraft) {
  const entries = games.map(game => ({kind: "game", id: game.gameId, name: game.name, game}));
  if (minecraft?.instances.length || minecraft?.externalInstallations?.length) entries.push({kind: "minecraft", id: "family:minecraft", name: "Minecraft"});
  return entries.sort((a, b) => a.name.localeCompare(b.name, undefined, {numeric: true, sensitivity: "base"}) || a.id.localeCompare(b.id));
}
