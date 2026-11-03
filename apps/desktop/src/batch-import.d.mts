export const maxBatchArchives: number;
export type BatchPreview = {archivePath: string; suggestedName: string; sha256: string; canImport: boolean; recognizedCount: number; entryCount: number; warnings: string[]; files: {sourcePath: string; destination: string; recognized: boolean}[]};
export type BatchEntry = {path: string; preview?: BatchPreview; status: "ready" | "duplicate" | "error" | "importing" | "imported"; selected: boolean; message: string; updateMatches?: import("./mod-versions.mjs").ModMatch[]; updateModId?: string};
export function previewBatch(paths: string[], installed: {archiveHash: string; name: string}[], inspect: (path: string) => Promise<BatchPreview>, onEntry: (entry: BatchEntry) => void, stopped?: () => boolean): Promise<BatchEntry[]>;
export function importBatch(entries: BatchEntry[], importOne: (entry: BatchEntry) => Promise<void | string>, onEntry: (entry: BatchEntry) => void, stopped?: () => boolean): Promise<void>;
