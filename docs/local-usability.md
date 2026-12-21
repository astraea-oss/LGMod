# Local usability features

Prepare hashes each selected mod payload once and saves private verification
evidence alongside the prepared generation. Play reuses that evidence while
source path, expected SHA-256, size, device/inode and nanosecond mtime/ctime still
match. Changed files are rehashed; unchanged files do not restart the hashing
progress bar. Successful launch verification refreshes the evidence for later
launches of that plan. The evidence is bound to the generation ID, boot, store,
game build, baseline and installation path. Rebooting or missing, malformed,
foreign or insecure evidence falls back to hashing, without requiring re-prepare.
This is a local filesystem metadata cache, not protection against a privileged
process forging the files and evidence together.

The daemon still validates the prepared manifest, registry, baseline and Steam
identity before starting the worker; path confinement, symlink, regular-file and
size checks always run. Explicit **Verify plan** bypasses cached results, hashes
all selected files, and refreshes the evidence only after success. It does not
rehash the whole base game. Older prepared plans without evidence are verified
normally on first launch and then gain evidence automatically.

REDmod launches also keep a private session-bound `verified-sources.json` receipt.
The completion check and gameplay worker reuse verified input files during the
handover; new REDmod output is hashed separately. Session receipts remain bound
to the launch ID/token in addition to boot, store and game/baseline identity.

Steam discovery now invalidates prepared plans whose frozen baseline has a
different Steam build ID or installation path. Status also detects this mismatch
when an older daemon already refreshed the game record. The sidebar shows
**Needs prepare**, Play is disabled, and Overview/the plan bar explain the build
or folder change. Failed plan verification refreshes the displayed status. This
only reads Steam metadata and updates plan state; it does not scan the game,
re-prepare automatically or change imported mods/settings. Active generations
remain pinned until session cleanup, which retires a changed plan rather than
making it prepared again. Returning to an earlier Steam build does not revive a
retired plan. Immutable baseline/generation manifests remain unchanged.

Nexus is intentionally outside this implementation. The existing theme and
decoration-free window are retained.

Overview retains the launch plan, collapsed Steam setup status, retained-settings
compatibility and last-session summary, including healthy results. Only the
miniature mod list is removed; mod management stays in Mods. Active sessions and
operations still appear. When the last report has errors or warnings, a
warning button beside the game actions shows the problem count and opens the
session report drawer; it dims once that report has been opened. The drawer
groups status, frameworks, failed filesystem operations, worker exits and logs,
and full reports also remain accessible from the summary or game actions menu.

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
Files, with Version, Category, State, Source, Archive type, Archive hash, Nexus mod ID and
LGMod ID optional. Installed is the registry's original installation timestamp,
not the Nexus publication date. Missing metadata is shown as unavailable, not
guessed. Preferences and bounded column widths persist in webview local storage
under `lgmod.modColumns.v1`; **Reset columns** restores the defaults.

Column titles can be dragged left/right to reorder, with an insertion marker and
an eight-pixel movement threshold so ordinary clicks still sort. Release outside
a header or press Escape to cancel. Header dividers continue to resize separately.
Alt+Left/Right moves a focused title without sorting. All visible columns,
including Name, can move; the enable toggle and details/gear remain fixed at the
edges. Order persists in the existing column preferences alongside widths and
sort, and is preserved when hiding columns; newly enabled columns append at the
end. Reset columns restores the original defaults. Unit tests cover normalization,
movement, missing/unknown columns and persistence; browser checks simulate pointer
movement and verify the keyboard alternative, aligned cells and unchanged sorting.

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

Add game scans Steam's known libraries and lists installed titles that are not
already in the game library. Search, select a title and choose **Add game**;
nothing is preselected. **Scan again** refreshes discovery, including the native
instance integration, without asking the user to locate launcher data. Compatibility
tools and shared redistributables are excluded from the detected game list.
Detected titles use compact, single-line **Game** and **Source** columns.
**Browse for game…** remains available for an installation outside the detected
libraries. Its folder is identified from the matching Steam app manifest; scanning
and registration never execute a game or write into its installation.
Registrations persist in `~/.config/lgmod/library.json` (or the
XDG config equivalent). Existing installs cannot be silently replaced.
Game-specific capabilities determine which management actions are available;
listing an installation does not enable unsupported modding or launch actions.
Non-Steam manual registration and selecting a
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
report's saved-file timestamp (not a claimed game-start time). The drawer shows
the recorded policy version and current build policy version only when they
differ or either is unknown; when both are known and equal the line is hidden.
Missing timestamps/versions are shown as unavailable/unknown. An older-policy report stays visibly historical and is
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

### Cleanup and process exit handling — 2026-10-16

The previous session's matching game PID crashed with SIGSEGV; normal unmount
failed just after process disappearance and succeeded during later recovery.
The old code discarded fusermount stderr, so a busy mount during Proton/core-dump
shutdown is plausible but not retrospectively proven. This pass hardens cleanup;
it does not claim to fix the cause of that game crash.

Cleanup is serialized per session with an exclusive lock. Normal unmount gets a
two-second helper-shutdown grace period and bounded retries (15-second window,
each unmount subprocess limited to two seconds). Every attempt verifies the
session/token mount identity. No lazy/forced unmount, game/helper termination or
permission widening is introduced. Remaining holders leave the view in recovery
with a useful error rather than permitting unsafe settings publication.

`cleanup.json` retains attempt timings, exit codes, bounded command output and
same-user mount-holder observations (PID/name and reference kinds, not environment
or command lines). FD matches use the kernel mount ID; cwd/mapped-path matches are
explicitly path observations, not proof that a process blocked unmount. Collection
is best-effort and bounded. `cleanup-first-failure.json` preserves the first failed
attempt sequence if a later successful recovery replaces the current report;
`unmount-command.log` holds the latest command's stdout/stderr. These files remain
local; do not share paths/process details without review.

Worker Child handles are now reaped after FUSE exits, including startup/transition
paths. The launch monitor records observable game signals/core-dumping and the
launcher exit status, checks PID start time against reuse, and waits for the exact
tracked game PID to disappear even if its command line no longer matches during
shutdown. It allows up to 15 seconds for a known launcher to report its exit;
a still-live launcher beyond that deadline leaves recovery/ambiguous evidence,
not successful cleanup. A
nonzero/signal/core-dump observation overrides a successful wrapper; if neither
game nor launcher exit evidence is available, the outcome stays unknown. A zero
launcher exit is intermediary evidence, not proof against an unobserved game fault.
No journal availability or parsing is assumed by the runtime monitor.

Reports distinguish abnormal, clean and unconfirmed exits, separately from
framework loading and mount cleanup. Abnormal/unknown exits retain captured files
without promoting settings. Existing reports are not rewritten and past
quarantined settings are not automatically promoted. Legacy/adopted registrations
without exit evidence are conservative/unknown on cleanup.

Fixtures cover a real busy temporary FUSE mount, holder reporting, failed and
successful retries, foreign-identity refusal, unchanged base contents, process
reaping, signal observation, PID reuse, legacy/unknown exit evidence, and crash
evidence overriding wrapper success. No real Cyberpunk launches are required.

#### Thread-group shutdown and targeted diagnostics

Checkpoint: the user accepted the frame-generation-off workaround and moved the
active implementation priority to Minecraft. See the
[parked compatibility investigation](m2/frame-generation-compatibility.md) for
evidence and the deferred reporting gap. Do not repeat real-game comparisons or
rescan Cyberpunk to continue unrelated development.

The previous recorder treated a zombie Linux main thread as process completion.
A temporary fixture reproduced a leader-only exit code 5 while another thread
remained alive and later ended the process with code 0. The monitor now uses
process pidfds (flags 0, not `PIDFD_THREAD`; see the
[Linux process-pidfd polling contract](https://man7.org/linux/man-pages/man2/pidfd_open.2.html))
before reading a terminal status, and
re-reads `/proc/PID/stat` after whole-process completion. A leader-only exit is
not retained as an abnormal game outcome and cannot authorize early unmount.
Unavailable pidfd evidence stays conservative until the process disappears.
This fixes a reproduced recorder bug; it does not retroactively establish the
meaning of an older Cyberpunk code-5 report.

`launch.json` retains up to 24 token-free exit observations: game/launcher role,
observation source, PID/start time, timestamp, thread count, raw wait status and
interpreted outcome. Leader-with-live-threads, final process exit and launcher
shutdown timeout are separate events. Reports expose these under **game and
Proton exit observations**. Real nonzero exits, signals and core-dump observations
still block settings publication. Historical reports/settings are not rewritten.

Use the arrow beside **Play modded → Play with shutdown diagnostics** for one
opt-in test. Only that launch gets Proton process, DLL-loading and exception
channels with timestamps/PID/TID. Existing Steam launch options and graphics
settings are unchanged. Live Proton logs can grow; cleanup retains at most the
existing 8 MiB startup/tail budget (plus its small header), with secret/token
redaction. CET diagnostics also record raw log size and whether the final line
is complete, without equating a buffered/truncated log to failed initialization.
Missing initialization markers remain unknown, never inferred success.

Validation uses clean/nonzero/signalled multithreaded fixtures and the adopted
monitor itself: a leader-only exit must leave monitoring active, and the final
record must match the parent's actual wait status. No Steam/game launch or
baseline scan is involved. The next real-game check is one diagnostic launch to
the main menu followed by **Quit Game**.

### Worker startup supervision

Worker verification/index construction no longer shares the eight-second FUSE
mount deadline. Each worker publishes an atomic, session/PID-bound `startup.json`
and phase/progress lines in its per-attempt `stderr.log` (legacy sessions used
`worker.log`). Source verification reports bytes after
each 1 MiB read; indexing reports directory entries, without hashing base game
contents. Disk updates are throttled to 250 ms except phase changes/completion.
Hash, size, symlink, generation and mount-identity checks remain enforced.

The supervisor permits verification/indexing while real progress advances, fails
after 60 seconds without progress, and retains a 30-minute total safety ceiling.
The eight-second mount deadline begins only after indexing completes and the
worker announces the mount attempt. The same rules cover initial activation and
the post-REDmod gameplay worker. Stale/wrong-worker, malformed and oversized
progress records cannot extend the deadline. Timeout errors include the last
observed phase, counters and path; normal identity-checked cleanup remains.

Desktop session polling starts during launch/activation, not only after mounting.
A startup status card shows mod-only byte progress, indexed entry count and the
mounting stage. Slow work can still take time; this does not skip verification or
trigger a full baseline rescan. No Steam launch command or graphics setting is
changed.

Regression tests simulate 120 seconds of progressing startup followed by the
independent mount deadline, missing/stalled/regressing progress, safety ceilings,
progress identity validation, chunked source hashing and same-size tampering.
Isolated live FUSE worker/recovery and REDmod-transition fixtures pass. Browser
simulation verifies the startup byte-progress card. Real Cyberpunk launch with
the larger loadout remains the user's confirmation test.

### Durable worker lifetime evidence

Every new inspection, REDmod-build and gameplay worker has an independent
`lgmfs --supervise` parent. The parent detaches from the launching process group;
GUI/daemon exit does not drop worker ownership. It waits for the actual worker,
not a shell or launcher. Restarted daemons adopt evidence rather than spawning a
replacement or automatically unmounting a running session.

`sessions/<session>/workers/<attempt UUID>/` retains separate `intent.json`,
`status.json`, `startup.json`, `shutdown.json`, `stdout.log`, `stderr.log` and
`supervisor.log`. The session's `worker-current.json` points to the current
attempt; REDmod handoffs create another attempt instead of overwriting the old
record. Intent is written before spawning the observer. Records bind the role,
session, generation, worker/supervisor PID, boot ID and process start ticks, and
include readiness/end timestamps, last startup progress, requested shutdown,
actual exit code/signal and core-dump flag. No launch token, environment dump or
full command line is stored in these records.

Status updates are atomic and fsynced. Worker stdout/stderr each retain at most
256 KiB (startup prefix plus recent tail), independently of GUI/daemon lifetime;
capture cannot hang indefinitely on inherited pipes after the worker exits.
Attempt directories are private (0700), files are 0600, metadata reads are bounded
and refuse symlinks/nonregular files, and inventory is limited to 32 attempts per
session. Reports include bounded 16 KiB log tails with launch/mount tokens
redacted. A failed evidence write does not abandon waiting for the worker.

Normal requested exit, unexpected zero/nonzero exit, signals, spawn failure,
lost observer and unknown exit are distinguished. SIGKILL is **not** labeled OOM
without independent evidence. If both worker and observer disappear, the outcome
is unknown, never inferred success. Evidence/capture failures block settings
promotion. Legacy sessions remain supported, but their missing historical exit
reason cannot be reconstructed.

The daemon checks worker health before Steam discovery, so a disconnected FUSE
mount is not misreported as a changed Steam installation. Recovery retains output
and requires the existing identity-checked regular deactivation; no forced/lazy
unmount, automatic restart, permission widening or game verification is added.
The report drawer shows worker lifetimes separately from game exit and framework
initialization.

Tests cover exact nonzero/SIGTERM/SIGKILL outcomes, clean requested unmount,
bounded separate logs, spawn/log-path failures, PID/boot identity, unsafe metadata,
parent-process death with observer survival, loss of observer/worker as unknown,
retained REDmod handoff attempts, and disconnected-worker diagnosis before Steam
discovery. Live tests use temporary FUSE fixtures only: no installed game launch
or baseline rescan is needed.

### Batch archive imports and exact duplicate detection


Drop up to 100 ZIP/7z/RAR archives into the selected integrated game, or use
**Add mod** and multi-select files. Multiple archives open one batch review with
per-archive destination previews, exclusions, errors and checkboxes. Choose
**Import selected** once to import the selected new archives sequentially. Single
new archives retain the editable destination preview. Single duplicates show the
same skip result as a batch.

Duplicates use SHA-256 archive bytes, not filenames or display names. Installed
archives (including disabled mods) and repeated archives within a batch are
skipped. Names, enabled state, source choices, retained settings and installation
dates are left untouched. Removed mods can be imported again. Different archive
bytes, including other versions or repacks, remain new candidates: there is no
automatic update/replacement or extracted-content deduplication in this pass.

The daemon independently prevents duplicate registry publication, including a
transactional check for competing clients. Re-importing an installed archive
validates its actual bytes without extracting another store copy or retiring the
prepared generation. No game baseline scan or Nexus access is required.

Stop finishes the current check/import and leaves the rest unsubmitted. The queue
is held in the UI, not persisted; after closing the app, only the submitted import
can resume via the existing operation record. Re-dropping the remaining batch
safely skips anything installed already. A failed import stops further submission.

Tests cover installed/renamed/disabled duplicates, repeated batch hashes, new
versions, unchecked items, corrupt inputs, limits, stop behavior, unchanged store
and preparation, byte validation and reinstall after removal. An isolated browser
simulation checked the review and confirmed that only the selected new archive
was submitted. Native multi-file drag/drop remains the user smoke test.

To test with the game closed, drop a mixture of installed archives and a new
archive. Check the skipped entries, expand the new archive's destinations, then
import. Dropping that same batch again should offer no already-installed entries
for import. This does not require launching Cyberpunk.

#### Deferred import issue: The Community Palette Project

User-reported screenshot, 2026-10-17; recorded for later, **not a Minecraft
blocker**. Archive: `The Community Palette Project-10437-1-1-1710101546.zip`.

In batch import, this archive is unchecked/unavailable for selection and shows
`No supported destinations; import individually to edit mappings`. Its preview
reports `0 / 1 files`, while neighboring archives in the same batch have mapped
destinations and are ready to import.

Root cause is not investigated yet. Do not assume the ZIP is corrupt or that the
mod itself is unsupported. The UI suggests individual import with edited
mappings, but that workaround has not been verified for this archive.

When revisited: inspect the archive's internal path/layout without installing it,
determine the correct destination from authoritative mod instructions, verify
whether automatic layout recognition or batch mapping is missing, and add a
sanitized regression fixture. Preserve destination/path safety checks; do not
guess a destination or silently import the excluded file. No import or game
launch was performed to record this issue.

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

## CET sandbox database defaults (gameplay policy 6)

CET creates `db.sqlite3` when opening a mod sandbox, even when the Lua mod does
not explicitly use SQLite. The default gameplay policy now permits that exact
file and `-journal`, `-wal`, `-shm` companions in every uniquely owned CET mod
directory from the frozen loadout, provided CET itself is present. This replaces
the Native Settings-only exception; newly installed CET mods need no individual
policy patch. Unknown/shared folders, database-shaped directories, arbitrary
database names, backups and payload replacement remain denied.

Writes stay in the private session capture, never in the Steam installation.
After a clean, confirmed session, the complete captured database family is sealed
as owner-compatible settings. Replay verifies all selected files before copying
any, including sidecar hashes, then restores the family before mounting. A
changed/missing sidecar aborts activation rather than restoring a partial family.
Changed mod payload, ownership, game build or baseline prevents automatic replay;
crashed/unconfirmed sessions remain quarantined. Existing owner-level Use defaults
also resets these databases on the next activation.

Policies 4/5 may carry forward unchanged configuration contracts into policy 6,
but old disposable/quarantined SQLite files are not promoted. Historical session
reports are left intact; an old denial is not evidence that a new launch failed.
No baseline rehash or Steam launch-command change is needed for this policy.

Tests cover the four reported folders, ambiguous/missing ownership and absent
CET, exact suffix/operation boundaries, clean retention, incompatible/crashed
rejection and tampered-sidecar preflight. The isolated production-worker FUSE
fixture exercises actual SQLite create/update/rollback/WAL/multiple connections,
unmounts without changing the lower tree, and checks replayed checkpointed and
uncheckpointed WAL databases (including `PRAGMA integrity_check`). It never
launches Cyberpunk or reads the installed game's contents.

## Saved mod configurations and master toggle (API 14)

In Mods, open Configurations, name the current setup and choose Save current.
Saved configurations live in the daemon's SQLite registry and survive app/PC
restarts. Each captures all installed mod identities/versions, enabled/disabled
states and explicit file-conflict choices. Saving does not change preparation,
mod names, retained framework settings, Nexus sources or game files. This is a
registry loadout snapshot, not an export of saves, binary payloads or in-game
settings; full version-switching/profile environments remain future work.

The first table header now has a master toggle directly above the per-mod
toggles. It shows all-on, all-off or mixed. Clicking a mixed/off toggle enables
all installed mods; clicking all-on disables all. This affects the entire game,
including rows hidden by the table filter, and submits one transactional RPC,
not a sequence of per-mod requests. Deleted mods and other games are untouched.
No filter, table ordering, conflict choices or saved configuration is changed.

Restore asks for confirmation, validates every saved mod/version and file choice,
then atomically restores the exact enabled set and explicit choices. Newly added
mods are disabled; removed/changed mods cause the entire restore to stop with a
clear error instead of reviving/substituting/installing them. Saving uses a new
name (case-insensitive uniqueness, 80 characters, 100 configurations per game).
Delete asks for confirmation and deletes only the snapshot, never installed mods.
Changes invalidate prepared mod generations through the existing cached-baseline
workflow; saving does not. The Steam wrapper is unchanged and no game rescan,
download, mod extraction or game launch is needed to save/restore configurations.

Save/restore/bulk mutation are blocked during active/recovering sessions and
running operations in the daemon, independently of UI locking. Database tests
cover persistence, exact mixed-state/conflict restoration, later additions,
missing/changed inputs with no partial changes, scope, names and busy guards.
An isolated browser fixture exercised save, mixed→all-on→all-off while filtered,
restore confirmation and restoration of the original mixed selection. No real
loadout was toggled for these tests.

All-off launch regression: an empty generation is a valid unmodded loadout,
not a reason to reject Steam's wrapper claim. Claiming uses the original
`bin/x64/Cyberpunk2077.exe` as its device/inode visibility probe when there is
no mod entry, retaining nonce mount verification and the process-namespace
visibility check. Modded subtree mounts and private REDmod build views retain
their appropriate game-relative probes; missing/out-of-mount/symlink probes
are rejected and surface a recovery error instead of leaving a known failed
handoff pending. The primary button says Play unmodded when all mods are off.
An isolated live-FUSE RPC test verifies that a zero-entry generation claims
an unmodded ticket and regularly unmounts with the lower tree unchanged. It
never submits Steam or executes the dummy game executable.

## Hover hints and XWayland focus

LGMod uses `data-tooltip` hints rendered by `AppTooltip` inside the webview,
including disabled controls. Avoid native HTML `title` tooltips in the desktop:
GTK/XWayland can create a popup surface for them, interacting with compositor
focus-restoration hooks and causing a delayed pointer jump. No global Hyprland
configuration is changed by the app workaround.

The shared hint keeps disabled actions disabled, preserves keyboard focus and
existing `aria-describedby` references, supports Escape dismissal, and stays
inside the viewport. Browser checks cover disabled hover, blocked activation,
keyboard hints, viewport placement and no new browser window. Actual compositor
pointer behavior still needs confirmation on the user's desktop.

## Installed mod context menu

Right-click a Cyberpunk mod row, use its ellipsis button, or press Shift+F10
while a row control is focused to open the same in-webview menu. It offers
details, enable/disable, and Delete mod. Arrow keys, Home/End, Escape, and Tab
work without opening native popup windows; menus remain inside the viewport
and dismiss on outside clicks, scrolling, resizing, or window blur.

Delete names the selected mod in a confirmation, focuses Cancel first, and
keeps errors in the dialog for retry. It uses the existing removal RPC, which
removes the installed registry entry and retires its prepared launch plan.
Cached files and prior session data remain available for recovery; deletion
does not purge shared content or touch the original downloaded archive.
Delete and enable/disable are unavailable during active sessions or operations.
The details drawer uses the same delete confirmation. Browser fixtures exercise
cancel, filtered exact-ID deletion, failure/retry, focus, keyboard navigation,
viewport placement, dismissal, and active-session locking without modifying a
real loadout.

## Nexus source review

Each mod's context menu includes Review Nexus source, opening the cached source
choices directly with keyboard focus in that section. Unselected cached matches
also show a Review source button on their installed row. Completed identification
results include Review source choices with the current unresolved count, using
mod IDs and cached candidates rather than parsing names from the operation text.

The source review drawer keeps the mod name visible, offers Open on Nexus and
Use this source for each match, and can advance to the next unresolved mod.
Choosing a source refreshes names/categories and removes its review marker;
Change source restores the alternatives. Unchecked and unmatched archives are
not presented as ambiguous matches. Identify this mod / Recheck source performs
an explicit lookup for only that archive. Opening review and collecting the queue
read cached metadata without contacting Nexus or changing enabled mods.

## Startup skeleton

The initial library read keeps the navigation, sidebar tools and single Games
heading visible. Neutral game-row and page placeholders remain until the service
snapshot and Minecraft discovery settle. Sidebar placeholders use the same row,
thumbnail and responsive sidebar classes as loaded games; they do not introduce
game names or installation identities. The startup Overview uses banner/card
placeholders, with a compact row layout available for the Mods view.

Placeholders use a soft pulse, disabled by `prefers-reduced-motion`. Real empty,
offline and partial-discovery error states replace loading when a request settles.
Subsequent refreshes retain the existing content. Only the latest library request
may publish a result or finish loading, so an old failure cannot replace a newer
successful snapshot. Placeholder content is hidden from assistive technology;
the page exposes a loading status and busy state instead of fake controls.
