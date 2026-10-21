export type GameId = `steam:${string}` | `prism:${string}`;
export function isGameId(value: unknown): value is GameId;
