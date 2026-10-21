import type {MinecraftSnapshot} from './minecraft-library.mjs';
export function gameLibraryEntries<T extends {gameId: string; name: string}>(games: T[], minecraft: MinecraftSnapshot|null): (
  {kind: "game"; id: string; name: string; game: T} |
  {kind: "minecraft"; id: "family:minecraft"; name: string}
)[];
