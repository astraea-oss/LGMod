export const maxBatchArchives = 100;

// Archive hashes, never names, determine exact duplicates. A different version
// or repacked archive must remain a separate, explicitly reviewed candidate.
export async function previewBatch(paths, installed, inspect, onEntry, stopped = () => false) {
  if (!paths.length || paths.length > maxBatchArchives) throw new Error(`Choose between 1 and ${maxBatchArchives} archives.`);
  const seen = new Map(installed.map(mod => [mod.archiveHash, `Already installed: ${mod.name}`]));
  const entries = [];
  for (const path of [...new Set(paths)]) {
    if (stopped()) break;
    let entry;
    try {
      if (!/\.(zip|7z|rar)$/i.test(path)) throw new Error("Not a ZIP, 7z or RAR archive");
      const preview = await inspect(path);
      const duplicate = seen.get(preview.sha256);
      entry = {path, preview, status: duplicate ? "duplicate" : preview.canImport ? "ready" : "error", selected: !duplicate && preview.canImport,
        message: duplicate || (preview.canImport ? "New archive — ready to import" : "No supported destinations; import individually to edit mappings")};
      seen.set(preview.sha256, duplicate || `Repeated archive in this batch: ${path.split(/[\\/]/).pop()}`);
    } catch (error) {
      entry = {path, status: "error", selected: false, message: String(error)};
    }
    entries.push(entry);
    onEntry(entry);
  }
  return entries;
}

export async function importBatch(entries, importOne, onEntry, stopped = () => false) {
  for (const entry of entries) {
    if (stopped()) break;
    if (entry.status !== "ready" || !entry.selected) continue;
    onEntry({...entry, status: "importing", message: "Importing…"});
    try {
      const message = await importOne(entry);
      onEntry({...entry, status: "imported", selected: false, message: typeof message === "string" && message ? message : "Imported"});
    } catch (error) {
      onEntry({...entry, status: "error", selected: false, message: String(error)});
    }
  }
}
