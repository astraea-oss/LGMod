// View preferences only. No mod selection, game settings or session data belongs
// here; those need the server's per-instance storage and lifecycle guarantees.
export const instanceColumns = [
  {id: "minecraftVersion", label: "Minecraft", width: 86},
  {id: "loader", label: "Loader", width: 96},
  {id: "lastPlayed", label: "Last played", width: 148},
  {id: "state", label: "Status", width: 102},
  {id: "source", label: "Source", width: 94},
  {id: "instanceId", label: "Instance ID", width: 140},
  {id: "javaOverride", label: "Java", width: 160},
];
export function instanceKey(instance) {
  // Names may repeat; different native data roots may also reuse folder IDs.
  // Discovery resolves the root before preferences are associated with it.
  return JSON.stringify(["gameId" in instance ? instance.gameId : instance.source, instance.instanceDirectory]);
}
export function instanceState(instance) {
  return instance.warnings.length || !instance.gameDirectory ? "Needs review" : "External";
}
export function normaliseInstancePreferences(raw) {
  const keys = value => Array.isArray(value) ? [...new Set(value.filter(key => typeof key === "string" && key.length < 8192))].slice(0,4096) : [];
  const known = instanceColumns.map(column => column.id);
  const columns = Array.isArray(raw?.columns) ? [...new Set(raw.columns.filter(column => known.includes(column)))] : ["minecraftVersion", "loader", "lastPlayed", "state"];
  // Add the new column once for existing libraries; preserve later choices to hide it.
  if (!raw?.lastPlayedColumnKnown && !columns.includes('lastPlayed')) columns.push('lastPlayed');
  return {
    root: typeof raw?.root === "string" && raw.root.startsWith("/") && raw.root.length < 4096 ? raw.root : null,
    pinned: keys(raw?.pinned), archived: keys(raw?.archived), columns,
    lastPlayedColumnKnown: true,
    sort: {column: ["name", ...known].includes(raw?.sort?.column) ? raw.sort.column : "name", direction: raw?.sort?.direction === "desc" ? "desc" : "asc"},
  };
}
export function selectInstances(instances, preferences, {query="", filter="all", loader="all", group="none"}={}) {
  const text=query.trim().toLocaleLowerCase();
  const pinned=new Set(preferences.pinned), archived=new Set(preferences.archived);
  const value = instance => preferences.sort.column === "state" ? instanceState(instance) : preferences.sort.column === "source" ? instance.source || "Prism" : instance[preferences.sort.column];
  const compare = (a,b) => {
    if (preferences.sort.column === 'lastPlayed') {
      const left=playedTimestamp(a.lastPlayed),right=playedTimestamp(b.lastPlayed);
      // Unknown history stays at the bottom in either direction.
      return Number(!left)-Number(!right) || (left-right)*(preferences.sort.direction==='desc'?-1:1);
    }
    return String(value(a) || "").localeCompare(String(value(b) || ""),undefined,{numeric:true,sensitivity:"base"}) * (preferences.sort.direction === "desc" ? -1 : 1);
  };
  return instances.filter(instance => filter === "archived" ? archived.has(instanceKey(instance)) : !archived.has(instanceKey(instance)))
    .filter(instance => filter !== "pinned" || pinned.has(instanceKey(instance)))
    .filter(instance => filter !== "review" || instanceState(instance) === "Needs review")
    .filter(instance => loader === "all" || instance.loader === loader)
    .filter(instance => [instance.name,instance.instanceId,instance.minecraftVersion,instance.loader,instance.source||"Prism"].join(" ").toLocaleLowerCase().includes(text))
    .sort((a,b) => (group === "loader" ? a.loader.localeCompare(b.loader) : 0) || Number(pinned.has(instanceKey(b))) - Number(pinned.has(instanceKey(a))) || compare(a,b) || instanceKey(a).localeCompare(instanceKey(b)));
}

function playedTimestamp(value) {
  return Number.isSafeInteger(value) && value>0 && value<=253402300799 ? value : 0;
}
export function lastPlayedLabel(value, precise=false) {
  const timestamp=playedTimestamp(value);
  if (!timestamp) return precise?'No play history recorded':'—';
  return new Date(timestamp*1000).toLocaleString(undefined,precise
    ? {dateStyle:'full',timeStyle:'short'}
    : {day:'numeric',month:'short',year:'numeric',hour:'2-digit',minute:'2-digit'});
}
