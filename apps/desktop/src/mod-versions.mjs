// Presentation rules for mod versions and update-target suggestions. The daemon
// ranks matches; these helpers only decide what the UI preselects and says.

const confidenceLabels = {certain: "Matches the found update", likely: "Likely update", possible: "Possible match"};
export function confidenceLabel(confidence) {
  return confidenceLabels[confidence] ?? "Possible match";
}

// Preselect "add as new version" only when one installed mod is clearly meant:
// a found update, or a single likely match. Anything else stays a separate mod.
export function defaultUpdateTarget(matches) {
  const [top, next] = matches ?? [];
  if (!top) return "";
  if (top.confidence === "certain") return top.modId;
  if (top.confidence === "likely" && !["certain", "likely"].includes(next?.confidence)) return top.modId;
  return "";
}

export function fileChangeSummary(match) {
  const parts = [`${match.sharedFiles} same ${match.sharedFiles === 1 ? "file" : "files"}`];
  if (match.addedFiles) parts.push(`${match.addedFiles} new`);
  if (match.removedFiles) parts.push(`${match.removedFiles} no longer included`);
  return parts.join(" · ");
}

export function versionLabel(mod) {
  return mod.sourceVersion || mod.versionLabel || "";
}

// Labels read from a download name are hints until Nexus confirms the file.
export function versionTitle(version) {
  return version.version || version.originalFilename || `Imported ${new Date(version.importedAt * 1000).toLocaleDateString()}`;
}

export const dismissedDuplicatesKey = "lgmod.dismissedDuplicates.v1";
export function duplicateKey(pair) {
  return `${pair.sourceModId}:${pair.target.modId}`;
}

export function visibleDuplicates(pairs, mods, dismissed) {
  const ids = new Set(mods.map(mod => mod.id));
  const hidden = new Set(dismissed);
  return pairs.filter(pair => ids.has(pair.sourceModId) && ids.has(pair.target.modId) && !hidden.has(duplicateKey(pair)));
}

export function readDismissed(storage) {
  try {
    const value = JSON.parse(storage.getItem(dismissedDuplicatesKey) ?? "[]");
    return Array.isArray(value) ? value.filter(item => typeof item === "string").slice(-500) : [];
  } catch { return []; }
}

// Orders merge targets: daemon suggestions first, then every other mod by name.
export function mergeTargets(source, mods, suggestions, query = "") {
  const term = query.trim().toLowerCase();
  const suggested = new Map(suggestions.map(match => [match.modId, match]));
  const others = mods.filter(mod => mod.id !== source.id && !suggested.has(mod.id))
    .sort((left, right) => left.name.localeCompare(right.name, undefined, {sensitivity: "base", numeric: true}));
  return [...suggestions.filter(match => match.modId !== source.id).map(match => ({id: match.modId, name: match.modName, match})),
    ...others.map(mod => ({id: mod.id, name: mod.name, match: null}))]
    .filter(item => !term || item.name.toLowerCase().includes(term));
}
