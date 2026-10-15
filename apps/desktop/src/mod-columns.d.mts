export type ColumnId = "name" | "installed" | "files" | "version" | "state" | "source" | "format" | "archive" | "nexus" | "id";
export type ModSort = {column: ColumnId; direction: "asc" | "desc"};
export type ColumnPreferences = {visible: ColumnId[]; widths: Record<ColumnId, number>; fixedName: boolean; sort: ModSort | null};
export const modColumns: {id: ColumnId; label: string; width: number; min: number; max: number}[];
export function columnWidth(id: ColumnId, value: number): number;
export function normaliseModColumns(value?: unknown): ColumnPreferences;
export function nextModSort(current: ModSort | null, column: ColumnId): ModSort;
export function sortMods<T extends {id: string; name: string; installedAt: number; fileCount: number; sourceVersion: string; enabled: boolean; nexusModId: number; archiveFormat: string; archiveHash: string}>(items: T[], sort: ModSort | null): T[];
