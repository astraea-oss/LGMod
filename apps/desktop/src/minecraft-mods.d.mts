import type {ModColumn,ColumnId,ColumnPreferences,ModSort} from './mod-columns.mjs';
export type MinecraftMod={bundled?:boolean;id:string;name:string;version:string;loader:string;dependencies:{id:string;range:unknown;kind:string}[]};
export type MinecraftModRow={id:string;name:string;filename:string;version:string;type:string;source:string;modId:string;enabled:boolean;kind:string;managed:boolean;mods:MinecraftMod[];issues:string[]};
export const minecraftModColumns:ModColumn[];
export const defaultMinecraftModColumns:ColumnId[];
export function normaliseMinecraftModColumns(value?:unknown):ColumnPreferences;
export function minecraftModRows(snapshot:unknown):MinecraftModRow[];
export function selectMinecraftMods(rows:MinecraftModRow[],sort:ModSort|null,filters?:{query?:string;filter?:string}):MinecraftModRow[];
