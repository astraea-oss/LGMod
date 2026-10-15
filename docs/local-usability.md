# Local usability features

Nexus is intentionally outside this implementation. The existing theme and
decoration-free window are retained.

Overview retains the launch plan, collapsed Steam setup status, retained-settings
compatibility and last-session summary, including healthy results. Only the
miniature mod list is removed; mod management stays in Mods. Active sessions and
operations still appear, errors keep their cross-tab banner, and full reports
remain accessible from the summary or game actions menu.

## Settings

The game-list toolbar has matching Search, Refresh and Add game (+) buttons.
Search expands on click or Ctrl+F (Command+F also works); Escape or its close
button clears the filter and returns focus to Search. Visible scrollbars are
hidden, with scrolling retained and the game list/details available to keyboard
focus. Top/bottom status content is unchanged.

Game section tabs are Overview, Mods, Conflicts and Output without numeric badges.
The Mods filter is a compact dropdown so tabs/filter/Add mod remain on one line.
Library has one service status dot, beside the daemon version; the rail only
shows its service light in Settings, where that library footer is absent.

The game list is 176–184 px wide beside the 54 px icon rail, with square 36 px
cropped thumbnails. Game entries show status without repeating the mod count.

Mods use subtle alternating row backgrounds. The header's **Choose mod columns**
gear selects fields; Name remains mandatory. Defaults are Name, Installed and
Files, with Version, State, Source, Archive type, Archive hash, Nexus mod ID and
LGMod ID optional. Installed is the registry's original installation timestamp,
not the Nexus publication date. Missing metadata is shown as unavailable, not
guessed. Preferences and bounded column widths persist in webview local storage
under `lgmod.modColumns.v1`; **Reset columns** restores the defaults.
Click a column heading to sort; repeat to reverse direction. Installed starts
newest-first, Files/Nexus ID/State start descending and text columns start
ascending. An arrow and accessible `aria-sort` indicate direction. Unknown
metadata stays last; equal values retain installation order. Sorting uses raw
timestamps/numbers and natural text comparison, never formatted date strings.
Sort choice is saved with column preferences and cleared if its column is hidden.
Before a heading is chosen, the daemon's original installation order is retained.
Drag header dividers to resize, or focus a divider and use Left/Right (Shift for
larger steps), Home/End for limits. Double-click resets a divider width. Extra
columns scroll within the table without enlarging the app; its focused scroll
region also supports Left/Right. The column gear stays visible while scrolling.

Identified mod names are mint-coloured Nexus hyperlinks. Clicking opens that
mod's page in the external browser through a native command that resolves the
saved identity; no arbitrary supplied URL is launched. A separate row details
button opens the inspector, including for identified mods. This requires matching
API-12 helpers, which add installation date, source version, Nexus identity and
archive format to mod summaries. No game scan or additional Nexus lookup is
needed to populate these columns. Browser checks cover preferences, keyboard
resize and simulated pointer resize; native pointer/browser-launch smoke testing
remains a user check.

### Restart-delay investigation (2026-10-15)

The desktop launcher invokes `scripts/launch-testing`, then `scripts/dev-desktop`,
then `npm run desktop`. That starts helper compilation and `tauri dev` (Vite plus
desktop compilation/watchers), not a direct launch of the existing binary. The
latest retained launch log recorded 3.38 seconds for helpers and 2.83 seconds for
the desktop build, before the window starts. A read-only timing of the launcher's
full `/proc` executable scan measured 0.829 seconds. Existing-daemon mod-list and
settings RPCs measured 0.005 and 0.313 seconds respectively. These are individual
component measurements, not a complete cold-start benchmark or a guarantee of
all startup delay. No game launch or full game hashing was involved.

This is now addressed: `scripts/launch-testing` directly opens the existing
embedded-frontend binary and invokes no Cargo, Node, Vite or dependency installer.
It checks the desktop/helper executables, reports missing builds, refuses a new
launch while the explicit rebuild lock is held, and focuses an existing instance.
Process lookup now filters by the owning user's process name before checking
exact executable paths, avoiding one subprocess for every `/proc` entry.
The wrapper keeps its single-launch lock out of the child's file descriptors so
the background daemon cannot keep it held after the GUI exits. A distinct lock
name also avoids inheriting the old development launcher's stale-lock problem.

Run `./scripts/rebuild-testing` explicitly after source changes. It builds the
frontend and all four binaries together with `custom-protocol`, so no dev server
is required. Rebuilds do not launch or stop the app, daemon or game; reopen the
app afterward. `scripts/dev-desktop` remains an explicit live-development option.
Isolated launcher tests use temporary trees and stub executables to prove ordinary
launch never runs build tools, missing helpers fail clearly, active rebuilds block
launch and explicit rebuilds select embedded assets without starting programs.

Add game registers an installed folder under a Steam library's `steamapps/common`
by matching its app manifest; it never executes the selected game or writes into
the installation. Registrations persist in `~/.config/lgmod/library.json` (or the
XDG config equivalent). Existing installs cannot be silently replaced. Other
Steam games can be listed, but remain explicitly unsupported for modding/launch;
Cyberpunk is still the only integration. Non-Steam registration and selecting a
different copy of an already-known game are not yet supported. Added Steam
libraries participate in discovery without taking priority over default roots.

The rail's Settings button opens storage and detected game paths, managed-folder
shortcuts, and a saved renderer preference. Preferences live in
`$XDG_CONFIG_HOME/lgmod/desktop.json` (normally `~/.config/lgmod/desktop.json`).
Renderer changes apply when the desktop is reopened, not while a game is running.
Automatic remains the default. Native Wayland is experimental; if it prevents
startup, launch the desktop with `LGM_RENDERER_APPLIED=1 GDK_BACKEND=x11`, then
select Automatic or XWayland here.

Storage relocation and manual game-path overrides are **not implemented**. Paths
are explicitly read-only: migrating the registry, generations and retained
snapshots needs a separately tested migration, not a path-only setting. No Nexus
account controls are shown while that integration is unavailable.

## Archive import

Drop one ZIP, 7z or RAR onto the selected supported game, or use Add mod.
There is no full-window hover overlay: pathless native hover/enter events are
ignored, so a missing drag-leave event cannot leave the library obscured. Only
an actual drop with one supported archive path opens the existing import preview.
Drops are refused while a session, import dialog or other operation is active.
Native drag events require a real Tauri window; browser previews retain the picker.

Edit destinations in the preview to resolve flat/ambiguous layouts or exclude an
entry with an empty destination. Search and Show another 100 files expose larger
archives. Validate destinations before importing. The backend independently
revalidates mappings and the original archive SHA during extraction. Unsupported
roots, game executable destinations, traversal, duplicate source mappings and
case-insensitive/file-directory destination collisions are rejected. There is no
arbitrary destination-folder permission and no write to the original game tree.

The additive mapping request uses daemon API 8. An API 7 daemon must be replaced
with the matching helper build only when its session/operations are idle.

## Captured output

Game → Captured output lists recent retained sessions with settings, generated/
disposable output and quarantine categories from sealed manifests. Unsealed or
invalid snapshots are explicitly unavailable, not assumed healthy. Current-owner
compatibility/reset decisions are shown separately from historical captures.
Use defaults keeps its explicit confirmation and retains prior revisions.

Browsing does not hash the game, replay output, promote quarantine, or delete
files. It reads at most 200 recent session manifests, each bounded to 8 MiB and
20,000 entries; the UI inventory includes at most 500 files per session and says
when truncated. The capture folder contains the full retained set. Filtering
shows at most 200 rows at once. Text/configuration previews are read-only and
bounded to 64 KiB; binary data and deletion markers are not previewable. A sealed
manifest is provenance, not a new verification of every backing file's bytes.

Historical diagnostic summaries and the report drawer display the retained
report's saved-file timestamp (not a claimed game-start time), recorded policy
version and current build policy version. Missing timestamps/versions are shown
as unavailable/unknown. An older-policy report stays visibly historical and is
never relabelled successful merely because the current policy is newer.

The reviewed gameplay policy 4 → 5 transition changes disposable runtime-output
coverage, not settings schemas. Status and replay share an owner compatibility
check permitting that forward transition only when the snapshot format, game
build, baseline and full owner settings contracts match (rule IDs, game-relative
paths, compatibility identity, extensions, subtree scope and operations).
Unconfirmed/unpublished owners, changed schemas/permissions and other policy
version transitions remain excluded. No snapshots are rewritten, settings reset,
or failed-session files promoted by this compatibility check.

The live disposable FUSE regression
`live_cp77_runtime_writes_are_captured_without_base_changes` reproduces the
previously denied numeric Cyberpunk diagnostic filename and vkd3d cache staging/
rename at both the game root and `bin/x64`. It confirms capture outside the base,
zero diagnostic failures for those operations, and continued denial of arbitrary
text/executable writes. This is filesystem evidence, not a new Cyberpunk launch.

## Validation and manual checks

Workspace tests, strict lint, frontend tests/build and the API contract checker
cover the backend paths. New fixtures verify mapped ZIP extraction, unsafe mapping
rejection, preference persistence, bounded previews and symlink rejection. A
simulated browser check verifies Settings navigation, output preview and import
gating; it is not a native drag/drop or renderer smoke test.

In the native app, with the game closed:

1. Open Settings and inspect the paths. Leave Automatic selected unless testing
   a renderer change deliberately.
2. Drop an archive, inspect Edit destinations and cancel. For a flat archive,
   map one payload into its documented mod root, validate, then import only if
   desired. An invalid path must never enable Import.
3. Open Captured output, choose a finished session, filter categories and inspect
   a text/configuration file. Nothing should be replayed or changed.

No game launches or full baseline scans are needed for these checks. Storage
migration, manual game-path overrides, binary previews and output deletion/
promotion remain outside this pass.
