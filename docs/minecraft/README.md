# LGM Minecraft

Minecraft is the active next integration, within LGMod (not a second launcher).
The [CP77 compatibility checkpoint](../m2/frame-generation-compatibility.md) is
parked with the user's accepted workaround. Do not resume Cyberpunk test loops
as a prerequisite for this work.

An offline [clickable Minecraft UI preview](../design/minecraft-preview.html)
illustrates the proposed instance hub and scoped workspaces. See its
[guide and safety boundaries](../design/minecraft-preview.md). This is sample
data only, not enabled desktop functionality.

Retain the visual game banner and a single game title. Keep the UI task-focused:
controls, instance data and actionable issues, without stacked
eyebrow/title/subtitle blocks, repeated labels or persistent instructional
filler. Explanations belong in help or relevant confirmation dialogs. Removing
copy must not remove the banner or useful Overview information.
Instance workspaces follow Cyberpunk's existing design language: shared game
hero/action-bar/tab-row styles, left-aligned Play modded/unmodded, Prepare beside
it when needed, Add mod and overflow actions. Preparation after the initial plan
lives under Prepare again. Return through All instances; do not add an instance
selection dropdown or a separate right-aligned Play in Prism toolbar.

Java detection, selection and downloads are described in [Java runtimes](java.md),
playing and adopting instances of other launchers in
[Prism and CurseForge instances](external-instances.md), and imports in
[Modpacks](modpacks.md).

## First slice: read-only discovery (implemented)

- Core `GameId` uses explicit `steam:<appid>`, `minecraft:<id>`,
  `prism:<instance folder>` and `curseforge:<instance folder>` strings.
  Legacy numeric Steam IDs require an explicit conversion. The registry/API
  migration is now implemented separately below.
- `lgm prism-instances` reads the Prism and CurseForge instances in one folder, with an optional
  `--instances-dir /absolute/path` override. It runs before daemon startup, does
  not create LGMod state, and does not register games or change the Steam library.
- Reads `instance.cfg` and `mmc-pack.json` for native Prism instances, and bounded
  `minecraftinstance.json` metadata for CurseForge instances in the same root.
  CurseForge instances retain their real names, versions, loaders and directories
  under their own `curseforge:<folder>` identity, never a Prism identity or launch
  path. No
  account/token file, jar, world, Java executable, launcher command or game is
  opened/executed by discovery. No network request or game integrity scan occurs.
- Reports the folder identity separately from display name/optional UUID,
  Minecraft version, Fabric/Forge/NeoForge/Quilt component and version,
  `minecraft/` or legacy `.minecraft/`, and manual Java-location override.
  `AutomaticJava=true` identifies a launcher-owned runtime cache even when Prism
  also persists `OverrideJavaLocation=true`; its cached Java path remains managed
  by Prism rather than being frozen as a manual override.
  Version strings are preserved; snapshots/new release numbering are not coerced
  into semver. A cached-version fallback is explicitly flagged for review.
- Vanilla has no recognized loader component. Custom components are flagged as
  unclassified rather than assumed supported. Missing game directories stay
  missing; LGMod never creates them.
- Metadata reads and instance/component counts are bounded. Instance/metadata/
  game-directory symlinks, special/oversized metadata, ambiguous game roots,
  competing loaders, duplicate keys/components and unsupported formats require
  review. One broken instance does not hide valid instances.
- Flatpak Prism is not auto-discovered; no Flatpak launch/projection support is
  claimed. Custom native data roots can be inspected through the explicit flag.

Usage after explicitly rebuilding:

```sh
cargo build --locked -p lgm
target/debug/lgm prism-instances
target/debug/lgm prism-instances --instances-dir /absolute/PrismLauncher/instances
```

This CLI is a standalone discovery probe; desktop discovery is described below.
Instance management uses the separate `lgm minecraft <instance-id>` command below.
A bare folder name means a Prism instance.
Existing mod configurations still snapshot only the current registry, not Java,
graphics settings or launcher-owned instance metadata.

## Desktop discovery slice (implemented on `feature/minecraft-instances`)

- The desktop uses one alphabetically sorted game library, without Modded or
  Available groups. Minecraft appears once only after discovery returns a readable
  Prism or CurseForge instance. Its hub shares that discovery result with the sidebar,
  through the daemon's `ListMinecraftInstances` RPC and desktop bridge (API 21).
- Minecraft's grass-block icon and title-screen landscape are original game
  assets bundled locally, with provenance in `src/assets/minecraft/README.md`.
- Search/Ctrl+F, sortable optional columns, loader filtering/grouping, pinning,
  archive/restore, custom native instances-folder selection and instance navigation
  operate on real discovery records. Archiving only hides a row in LGMod.
- Instance columns have draggable dividers, keyboard width controls and saved
  widths, including the Instance name column. Double-click a divider to reset it,
  or use **Reset column widths** in the column chooser. Hidden columns retain
  their widths. A horizontal scroller preserves readable names in narrow windows;
  row/column menus remain outside it so edge controls are not clipped.
- Last played reads Prism's persisted `lastLaunchTime` (milliseconds converted to
  Unix seconds in discovery), including launches made outside LGMod when Prism
  records game time. The column sorts newest first on its first click, preserves
  the chosen sort across restarts, and keeps unrecorded history last. Returning
  from an instance refreshes the list. Discovery never writes launcher metadata.
- Mod rows show one display name and the primary mod version. The filename and
  top-level IDs remain available in the name's hover/focus hint and in search;
  bundled library versions do not expand the row.
- Cyberpunk and Minecraft render mod rows through the same `ModTable` component:
  full-width rows, switches, a mixed-state master toggle, sortable/reorderable/
  resizable optional columns, and shared context-menu styling and keyboard
  controls. Minecraft column/sort preferences are saved per canonical instance.
  Search and enabled filters match the Cyberpunk toolbar; configurations expand
  from its compact toolbar instead of occupying permanent rows.
- Minecraft's default columns are Name, Version, Type and Source. Filename, Mod ID
  and State are optional; installation dates and Nexus categories are not known
  for discovered Prism files. No dates are inferred from file modification times.
  Nexus review actions are unavailable because the Minecraft workspace does not
  implement Nexus identification. Resource/shader packs use the Add mod dropdown.
- Overview shows actual Minecraft/loader metadata, Java override, canonical
  identity and directories. Warnings and malformed sibling instances are surfaced
  without hiding good instances. Unknown custom components are not called vanilla.
- Only view preferences are persisted in webview storage. Their keys include the
  canonical instance directory as well as `prism:<folder>` so changing native data
  roots cannot reuse another instance's pin/archive state.
- Discovery runs during library refresh and after choosing a Prism folder, without
  polling or a game-file scan. Stale requests cannot replace a later folder's results.
- Opening an instance enables the real Mods, Dependencies and Output workspace
  below. Discovery itself remains read-only. Generic Steam operations still deny
  Prism identities; only the dedicated instance workspace may manage them.

Validation: workspace tests and clippy, frontend tests and production build, API
contract checks, direct daemon RPC fixture tests (including rejected Prism
requests to Steam import/prepare/launch), and browser interaction checks of the
real component against isolated RPC fixtures. Native CLI discovery found three
instances; all six launcher metadata files had identical before/after checksums.
No real game or Prism launch, baseline scan or account-file access was used.

## Registry identities and integration boundaries (implemented)

- SQLite migration 16 converts existing Steam game keys and all owner references
  to `steam:<appid>` in one transaction. Existing canonical Prism identities stay
  distinct, including numeric folder names. Invalid platforms, identity collisions
  and foreign-key failures abort the migration rather than guessing or merging.
- Existing registries get a private, uniquely named
  `lgmd.db.before-identity-v16-<uuid>.db` backup beside the database before
  migration. SQLite's backup API includes committed WAL data; the result is a
  standalone database, not a partial filesystem copy. Failed attempts keep their
  backup. No old backup is overwritten.
- Rowids, installation order, timestamps, names, enabled/deleted state, provenance,
  saved configurations, conflict choices, settings reset floors, session pins and
  launch/mount tokens are preserved. File paths, payloads, captured settings,
  baselines and hashed generation manifests are not rewritten. There is no full
  game scan. A narrowly scoped reader accepts old numeric IDs in immutable
  manifests and compares their normalized owner against the canonical registry.
- API 16 requires namespaced identities, including explicit preview context.
  Historical protobuf/SQL names such as `game_app_id` retain their spelling but
  carry canonical values. Tauri validates `GameId` on input; desktop actions pass
  their selected game context. Mixed API versions fail the compatibility check.
- `GameIntegration` supplies root layouts, capabilities, launch mode, discovery,
  archive preview, executable/launch arguments, write policy and load order.
  Cyberpunk retains its existing Steam arguments and policy. Unsupported Steam
  games and Prism instances cannot inherit those actions, settings or Nexus domain.
  Minecraft state roots remain separate from prospective payload roots.
- Per-mod mutations derive the authoritative game owner from the registry.
  Generations cannot reference another game's baseline or providers; sessions
  cannot pin another game's generation. Exact-archive deduplication is per game,
  not shared mutable mod state. Output inventories and file previews use the
  selected game's daemon-owned session IDs, not all sessions on disk.

Validation includes rollback/collision/WAL fixtures, preserved frozen manifests,
cross-game action rejection, scoped retained output, unchanged CP77 launch/policy
fixtures, workspace tests/clippy and the desktop production build. An opt-in test
migrated a **disposable SQLite backup of this machine's actual v15 registry**:
all 15 data tables kept every rowid and non-owner value, with intact foreign keys.
It did not run startup recovery or open the original database for writing.
Browser checks of the real App with isolated IPC fixtures confirmed canonical
Steam context for Output and no CP77 actions/output requests when switching to
a numeric-named Prism instance. Unsupported instance controls stayed disabled;
the completed interaction run recorded no browser errors. Temporary fixtures
were removed afterwards.

## Instance origins (implemented)

- One `MinecraftInstance` describes native, Prism and CurseForge instances. Its
  origin is derived from its identity, so existing `prism:` workspaces and frozen
  session plans load unchanged. Each origin states whether LGMod can edit
  metadata, launch directly, launch through Prism, or adopt the instance.
- CurseForge instances have a full workspace: mods can be inspected, imported,
  toggled, saved in configurations, prepared and [played in
  place](external-instances.md). LGMod starts them itself; Prism cannot.
  `minecraftinstance.json` is never written.
- `minecraft:<id>` identities belong to [native instances](native-instances.md),
  which LGMod [starts itself](direct-launch.md).
- Schema 20 widens `minecraft_workspaces` to all three namespaces and copies
  existing records unchanged. API 21 adds `ListMinecraftInstances`;
  `ListPrismInstances` still returns Prism instances only.

## Mod inventory and management (implemented)

- API/schema 17 adds a dedicated `MinecraftWorkspace` RPC and a SQLite
  `minecraft_workspaces` table. Existing Steam tables and their ownership stay
  unchanged. Each document belongs to one canonical Minecraft identity and instance
  directory; another data root cannot silently reuse that folder ID's loadout.
- Mods and Dependencies read Fabric, Quilt, Forge and NeoForge descriptors,
  Forge manifest version substitutions and declared bundled jars. Inspection is
  bounded by metadata size, entry count, nested depth and total nested bytes;
  jars are never executed. Disabled `.jar.disabled` files remain visible.
- Multi-loader jars select the active instance loader's descriptor. The same
  selection applies to imported jars and nested libraries. Descriptor-less
  Jar-in-Jar containers are supported without loading any bytecode.
- Enabled, version-compatible NeoForge Connector + Forgified Fabric API records
  allow Fabric metadata through the bridge. Connector's declared embedded loader
  version and Fabric ID normalization inform dependency lookup. A review warning
  remains because static metadata cannot verify runtime compatibility.
- Shared bundled libraries are distinguished from duplicate top-level mods.
  Dependencies with ambiguous bundled-version selection remain review warnings.
  Required missing/disabled dependencies, duplicate top-level IDs, wrong-loader payloads
  and unreadable descriptors block preparation. Declared version mismatches and
  unsupported range syntax remain explicit warnings requiring a per-preparation
  override. Optional dependencies and declared incompatibilities are distinguished.
  Native instances compare a mod's Java requirement with the Java LGMod will
  choose. On Quilt, a required Fabric Loader is a warning, not a missing mod.
  What LGMod deliberately accepts is listed [below](#looser-metadata-checks).
  Complex Quilt dependency alternatives need review, not an invented success.
- **Refresh Minecraft versions** retrieves Mojang's public version manifest only,
  without sending instance data. Snapshot ordering uses that cached manifest;
  unavailable/unknown ordering stays uncertain. Stable numeric releases and the
  supported Fabric/Quilt comparator, wildcard, OR, caret/tilde and Forge Maven
  interval forms are checked locally. Arbitrary nonnumeric author version formats
  remain reviewable rather than guessed.
- Local `.jar` imports and resource/shader `.zip` packs show their destination
  before import. Copied bytes are validated in private staging, then stored once
  by content hash. Each instance owns its enabled states and import IDs. Removing
  an import retains shared immutable bytes; it never removes a Prism file.
- Existing Prism jars can be enabled/disabled in LGMod's projected view without
  renaming or editing the originals. Saved loadouts snapshot imported and external
  jar selections; restore validates the complete selection before changing it.
  A removed import or missing/changed external jar rejects restoration atomically.
- The master switch calls one `enable_all` workspace operation for every mod and
  imported pack, including filtered-out rows, and invalidates preparation. It
  persists the selection together without touching Prism originals. Row menus
  offer details, enable/disable, and confirmed deletion for LGMod imports. Delete
  is disabled with an explanation for Prism-owned files; originals are removed
  through Prism. Mutation remains locked during live or unresolved sessions.
- Preparation freezes payload hashes, selected destinations, root baselines,
  Minecraft/loader identity and the explicit warning decision. Launch revalidates
  that reusable loadout and creates a separate plan with a fresh session ID,
  mount token and directory for each play. Preparation survives completed sessions
  and app/daemon restarts while the loadout remains unchanged. Original file,
  payload-folder, loader/identity or loadout changes invalidate it; changed
  dependency warnings require review again. Warning acknowledgement covers the
  recorded issues, rather than future warnings. Loadout edits are blocked during
  a live or uncertain session. These are named mod selections, not full isolated
  settings profiles.

### Looser metadata checks

Real modpacks were blocked by errors that the loaders themselves do not raise. So
for every Minecraft instance, also those of Prism:

- `fabric.mod.json` may contain raw line breaks and other control characters in
  its texts, as Fabric Loader allows.
- A version bound such as `<0.6.0-` is understood: it excludes the pre-releases of
  0.6.0 too.
- A `breaks` entry that cannot be decided, because a version is not comparable, is
  a warning to review. One that certainly applies still blocks preparation.
- On Forge and NeoForge, a jar without a mod descriptor is accepted when it says
  that it is a library, or provides a service of the loader.
- On Quilt, a required `fabricloader` that is not installed is a warning. Quilt
  provides it, but in a version LGMod only learns when the game runs.

Warnings still need the player's explicit approval when preparing.

## Prism projection and Play (implemented)

This describes Prism's instances while Prism starts them: by the user's choice,
or automatically while [no account is signed in](external-instances.md).

- One independent `lgmfs --minecraft-session` process owns a session's mounts
  and lifetime monitor. It reserves the full instance before mounting the existing
  `mods/`, `resourcepacks/` and `shaderpacks/` roots; every required view must be
  verified before Prism is submitted. A setup failure rolls back its mounted roots.
- Absent payload directories are not created, and there is no fallback over the
  Minecraft directory. Importing into an absent root is allowed in LGMod storage,
  but preparation explains which folder must first be initialized in Prism.
  Native custom data roots must retain Prism's `instances/` layout for launch.
- Payload roots are read-only. Worlds, `config/`, `options.txt`, logs, crash reports
  and other game state remain native, writable instance files outside the mounts.
  Settings therefore persist normally between launches. Per-loadout settings
  isolation/captured settings replay belongs to the later full profile work.
- Prism receives `--dir <native-data-root> --launch <folder-id>`. Account selection,
  loader installation and Java remain Prism-owned. LGMod never reads account files
  or treats submission-process exit as proof that Minecraft finished.
- Running requires a Java executable whose `--gameDir` or working directory
  matches the instance, plus verification that Java's mount namespace sees every
  expected session/token-bound view. Process identity includes PID, boot ID and
  start ticks; a zombie leader with live threads is not completion.
- The worker survives an abrupt daemon restart, retains a heartbeat and durable
  session state, and exposes the frozen inventory while play is active. Prism's
  ordinary playtime/last-launch bookkeeping and automatic Java selection do not
  invalidate the integration identity. A manual Java override, Minecraft/loader
  version or instance-identity change does. Metadata failures identify the changed
  fields. During launch/play a mismatch is confirmed after a one-second settling
  window, since Prism saves its Java-selection flags in separate writes; changes
  before launch still invalidate preparation immediately.
- After Java exits, regular, identity-checked unmount reveals the original tree.
  Underlying file metadata is monitored through retained directory descriptors,
  with full baseline hashes checked again after unmount. Ambiguous launch timeout,
  changed metadata, lost monitor, disconnected mount or busy unmount retains a
  recovery state and reservation. No forced or lazy unmount is used.
- **Cancel launch** / **Recover session** requires acknowledging that the instance is closed and any
  pending Prism launch is cancelled. It still refuses while matching Java lives
  and refuses foreign mount identities. Repeated recovery is safe. A missing
  Java exit status is not presented as a clean exit or framework-health evidence.

CLI equivalents (folder IDs, not display names):

```sh
target/debug/lgm minecraft '26.3(1)'
target/debug/lgm minecraft '26.3(1)' import --path /absolute/mod.jar --kind mods
target/debug/lgm minecraft '26.3(1)' save_configuration --name 'My loadout'
target/debug/lgm minecraft '26.3(1)' prepare
# Only after reviewing any reported warnings:
# target/debug/lgm minecraft '26.3(1)' prepare --override-warnings
target/debug/lgm minecraft '26.3(1)' launch
# Only after closing the instance and cancelling pending Prism launches:
# target/debug/lgm minecraft '26.3(1)' recover --override-warnings
```

The app/service need to be rebuilt and restarted together to apply API 17.
The v16 identity migration still creates its complete pre-migration backup.
The local app/service were upgraded together to API/schema 17 after the checks;
the retained pre-v16 backup remains beside the database.
Do not run API-15/16 binaries against an upgraded registry. Downgrade/restore is
an explicit operation with the service stopped and the retained backup, not a merge.

## Next implementation order

1. **Complete:** transactional identities and instance/Steam ownership separation.
2. **Complete:** game integration boundaries and explicit capability checks.
3. **Complete:** local four-loader jar inventory and dependency views.
4. **Complete:** per-instance local mod/pack management, named selections, frozen
   plans and safe projection of existing payload roots.
5. **Complete:** native Prism handoff, Java directory/mount/lifetime verification,
   daemon-restart survival and explicit interrupted-session recovery.
6. **Complete:** explicit Modrinth hash identification of installed JARs, cached
   source/version details and browser links. See [Modrinth identification](modrinth.md).
7. **Next:** reviewed Modrinth downloads/updates and `.mrpack` imports. CurseForge,
   official-launcher support and loader/Java management remain outside this slice.

## Implementation verification — 2026-10-17

- Workspace tests/clippy, frontend tests/production build and API-17 contract checks.
- Four-loader descriptor, bundled dependency, range, snapshot-catalog, invalid
  metadata, symlink and unchanged-file fixtures; transactional saved-loadout and
  cross-instance ownership/store fixtures.
- Live FUSE fixtures over three disposable roots: correct projected additions and
  whiteouts, read-only payloads, writable worlds/settings, automatic normal cleanup,
  killed-worker recovery blocked by live Java, and ambiguous launch recovery.
- `python3 scripts/tests/minecraft-session-smoke.py` exercises the real daemon,
  CLI and worker together with a native fixture executable named `java` and a fake
  Prism command. It proves imported bytes are projected, active edits are blocked,
  an abrupt daemon kill preserves the session, and killed-monitor recovery waits
  for Java, and verifies explicit pending-launch cancellation. No actual Java runtime or mod payload is executed by this fixture.
- Browser interaction checks use the real React components and a disposable
  daemon/database: destination review/import, missing-dependency blocking, external
  toggles, saved-loadout restoration, preparation and removal. No browser errors
  or horizontal overflow at the checked 1000/1280 pixel widths.

## Native launch acceptance — 2026-10-17

The existing vanilla `26.3` instance was launched through the real native Prism
installation using disposable LGMod state. Java was registered against the
expected game directory; both `mods/` and `resourcepacks/` mounts were visible in
its mount namespace, and the real `Minecraft 26.3` window appeared. After sending
SIGTERM to that verified Java identity, the session reached `finished`, regular
unmount removed both views, and the post-unmount baseline hashes matched. No
world was opened. This verifies native handoff/lifetime/cleanup, not modded
Minecraft gameplay or a clean JVM exit status.

The first isolated attempt could not reach the desktop display because the
fixture used a private `XDG_RUNTIME_DIR`. Its pending launch and mounts were
retained, then explicitly recovered. The successful retry used the desktop's
absolute Wayland socket. No launcher account file was read or edited by LGMod.

## Validation

Core fixtures cover canonical game identities, loader variants, duplicate display
names, modern/legacy/absent game directories, broken siblings, symlinks, invalid
formats, special/oversized metadata, custom components/cached versions and
unchanged fixture contents. Verify actual native instances through the read-only
CLI, checking that metadata bytes remain unchanged. Full workspace tests and
lint checks guard existing CP77 code; no game launch is needed for discovery.

References: [Prism command-line interface](https://prismlauncher.org/wiki/getting-started/command-line-interface/),
[Prism component metadata](https://github.com/PrismLauncher/meta-launcher).
The concrete `instance.cfg`/`mmc-pack.json` layout was also checked against this
machine's native Prism instances on 2026-10-17.

## Deleting instances

The instance table's **…** menu and right-click menu include **Delete instance…**.
The keyboard context-menu key or Shift+F10 opens the same actions. A native
confirmation names the instance and its exact directory, and explains that its
worlds, mods and settings will move to the system Trash. **Archive from list**
remains a separate action that only hides a row.

Deletion supports discovered native Prism instances and recognized external
profiles in the selected instances folder. The daemon rechecks the exact direct
child directory and launcher metadata, rejects symlinks and stale/mismatched
paths, and refuses a running Java game, an unresolved LGMod session, or an
overlapping filesystem reservation. There is no permanent-delete fallback when
Trash is unavailable. Successful deletion refreshes discovery and removes that
row's pin/archive preferences. Stored LGMod archives and workspace records are
retained so restoring the original folder from Trash can reuse its loadout.

This endpoint uses API 20; rebuild the desktop, daemon and CLI together, then
restart the service after active sessions finish. Tests use temporary fixtures,
an isolated Trash environment, and a temporary Java-named process; no real
instance or user Trash contents are touched.

## Legacy Forge mods

Pre-1.13 Forge instances can use legacy `mcmod.info`, static `@Mod` annotations,
and verified core-plugin/tweaker declarations in the metadata inspector. See
[legacy Forge inspection](legacy-forge.md) for supported forms, review warnings,
limits, and preparation behavior. Unknown metadata is not treated as a verified
runtime success.
