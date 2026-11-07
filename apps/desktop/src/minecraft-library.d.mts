import type {GameId} from './game-id.mjs';
export type MinecraftInstance = {
  gameId: GameId; instanceId: string; name: string; instanceDirectory: string;
  gameDirectory: string; minecraftVersion: string; loader: string; loaderVersion: string;
  javaOverride: string; warnings: string[]; canImport: boolean; canLaunch: boolean;
  lastPlayed?: number;
};
export type ExternalMinecraftInstallation = Omit<MinecraftInstance, 'gameId'> & {source: string};
export type MinecraftEntry = MinecraftInstance | ExternalMinecraftInstallation;
export type MinecraftSnapshot = {
  instancesDirectory: string; instances: MinecraftInstance[];
  externalInstallations?: ExternalMinecraftInstallation[];
  issues: {instanceId: string; detail: string}[];
};
export type InstanceColumnId = "minecraftVersion" | "loader" | "lastPlayed" | "state" | "instanceId" | "javaOverride" | "source";
export type InstanceResizableColumnId = "name" | InstanceColumnId;
export type InstanceColumn = {id: InstanceResizableColumnId; label: string; width: number; min: number; max: number};
export type InstancePreferences = {
  root: string | null; pinned: string[]; archived: string[]; columns: InstanceColumnId[];
  lastPlayedColumnKnown: boolean;
  widths: Record<InstanceResizableColumnId, number>; fixedName: boolean;
  sort: {column: "name" | InstanceColumnId; direction: "asc" | "desc"};
};
export const instanceNameColumn: InstanceColumn & {id: "name"};
export const instanceColumns: (InstanceColumn & {id: InstanceColumnId})[];
export function instanceColumnWidth(id: InstanceResizableColumnId, value: number): number;
export function instanceKey(instance: MinecraftEntry): string;
export function instanceState(instance: MinecraftEntry): "External" | "Needs review";
export function lastPlayedLabel(value?: number, precise?: boolean): string;
export function normaliseInstancePreferences(raw?: unknown): InstancePreferences;
export function selectInstances(instances: MinecraftEntry[], preferences: InstancePreferences, filters?: {query?: string; filter?: string; loader?: string; group?: string}): MinecraftEntry[];
