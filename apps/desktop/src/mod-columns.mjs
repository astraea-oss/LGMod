export const modColumns = [
  {id: "name", label: "Name", width: 240, min: 140, max: 900},
  {id: "installed", label: "Installed", width: 140, min: 100, max: 360},
  {id: "files", label: "Files", width: 60, min: 50, max: 200},
  {id: "version", label: "Version", width: 110, min: 70, max: 360},
  {id: "updates", label: "Updates", width: 160, min: 130, max: 360},
  {id: "category", label: "Category", width: 170, min: 100, max: 500},
  {id: "state", label: "State", width: 110, min: 80, max: 260},
  {id: "source", label: "Source", width: 110, min: 80, max: 260},
  {id: "format", label: "Archive type", width: 100, min: 80, max: 240},
  {id: "archive", label: "Archive hash", width: 150, min: 100, max: 600},
  {id: "nexus", label: "Nexus mod ID", width: 110, min: 90, max: 240},
  {id: "id", label: "LGMod ID", width: 220, min: 100, max: 600},
];

export function columnWidth(id, value, columns=modColumns) {
  const column = columns.find(column => column.id === id);
  if (!column) return 0;
  return Number.isFinite(value) ? Math.round(Math.max(column.min, Math.min(column.max, value))) : column.width;
}

export function normaliseModColumns(value, columns=modColumns, defaults=["name", "installed", "files"]) {
  const visible = Array.isArray(value?.visible) ? value.visible : defaults;
  const selected = [...new Set(visible.filter(id => columns.some(column => column.id === id)))];
  if (!selected.includes("name")) selected.unshift("name");
  const sort = selected.includes(value?.sort?.column) && ["asc", "desc"].includes(value?.sort?.direction)
    ? {column: value.sort.column, direction: value.sort.direction} : null;
  return {
    sort,
    fixedName: value?.fixedName === true,
    visible: selected,
    widths: Object.fromEntries(columns.map(column => [column.id, columnWidth(column.id, value?.widths?.[column.id], columns)])),
  };
}

export function reorderModColumns(preferences, from, target, after = false, columns=modColumns, defaults) {
  const current = normaliseModColumns(preferences, columns, defaults);
  if (from === target || !current.visible.includes(from) || !current.visible.includes(target)) return current;
  const visible = current.visible.filter(id => id !== from);
  visible.splice(visible.indexOf(target) + (after ? 1 : 0), 0, from);
  return {...current, visible};
}

export function nextModSort(current, column) {
  return {column, direction: current?.column === column ? current.direction === "asc" ? "desc" : "asc"
    : ["installed", "files", "nexus", "state"].includes(column) ? "desc" : "asc"};
}

const collator = new Intl.Collator(undefined, {numeric: true, sensitivity: "base"});
export function sortMods(items, sort) {
  if (!sort) return items;
  const value = item => {
    switch (sort.column) {
      case "name": return item.name;
      case "installed": return item.installedAt > 0 ? item.installedAt : null;
      case "files": return item.fileCount;
      case "version": return item.sourceVersion || item.versionLabel || null;
      case "updates": return ({update_available: 0, needs_review: 1, current: 2})[item.nexusUpdate?.state] ?? null;
      case "category": return item.nexusCategory || null;
      case "state": return item.enabled ? 1 : 0;
      case "source": return item.nexusModId > 0 ? "Nexus Mods" : "Manual";
      case "format": return item.archiveFormat || null;
      case "archive": return item.archiveHash || null;
      case "nexus": return item.nexusModId > 0 ? item.nexusModId : null;
      default: return item.id;
    }
  };
  return sortModRows(items, sort, value);
}

export function sortModRows(items, sort, value) {
  if (!sort) return items;
  return items.map((item, index) => ({item, index})).sort((left, right) => {
    const a = value(left.item), b = value(right.item);
    // Unknown dates/versions/identities always remain at the bottom.
    if (a == null || b == null) return a == null && b == null ? left.index - right.index : a == null ? 1 : -1;
    const result = typeof a === "number" && typeof b === "number" ? a - b : collator.compare(String(a), String(b));
    return (sort.direction === "desc" ? -result : result) || left.index - right.index;
  }).map(entry => entry.item);
}
