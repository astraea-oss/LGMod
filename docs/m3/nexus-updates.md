# Nexus update checks — first slice

Implemented on `feature/nexus-mod-updates`: explicit anonymous update checks for
identified Cyberpunk 2077 archives. The daemon, CLI and desktop share API 18.
Rebuild them together; restart the service only after any game session and active
operation have finished.

## Using it

1. Choose **Identify Nexus sources** in the game's **…** menu if needed. Confirm
   any ambiguous source matches in mod details.
2. In **Mods**, choose **Check updates** (also in the game menu). Disabled mods
   are included. The operation supports cancellation and reconnection after the
   desktop closes. A daemon restart marks unfinished operations interrupted.
3. Updated rows show **Update available**. The optional **Updates** column is
   resizable, sortable and persisted like the existing columns. Existing column
   choices and defaults are preserved. The filter offers **Updates available**
   and **Updates need review**.
4. Open a mod's details for installed/available versions, the upload date,
   release notes and **View update on Nexus**, which opens the matching file.
   **Check all mods** in the details panel performs the same library-wide check.

CLI: `lgm check-updates`, or `lgm check-updates --refresh` to bypass the ordinary
one-hour cache. Desktop checks request refresh. Both reuse results less than one
minute old. `lgm info <mod-id>` reports cached update metadata and the candidate
download link. Opening the app or details, sorting and filtering make no remote
requests.

## Matching and states

The daemon queries `modFiles(gameId: "3333", modId: ...)` through Nexus's official
v2 GraphQL API. It reads the confirmed installed file's `groupId`, then considers
available files within that same group with a later upload timestamp. It chooses
the unique latest timestamp. File identity and group membership determine the
candidate; version strings are display labels, so hotfix names and reuploads
with unchanged version strings work without a semantic-version assumption.

- **Update available:** a newer available file exists in the same group.
- **Current in group:** the installed file remains available and no newer
  available upload was found in that group.
- **Needs review:** the installed file is missing, lacks a group, has multiple
  equally recent candidates, or is old/archived/removed with no available
  replacement in its group.
- **Not checked:** no result is saved for this installed archive and selected
  source. Archives without a selected source are skipped and counted in the
  operation summary. A shared mod title alone is insufficient.

Other groups, optional variants in other groups and archived/removed candidates
are excluded. The current-in-group state does not rule out author releases in
other groups. Group metadata is authored upstream and is not proof of game-patch
compatibility; details explicitly ask users to review the author's notes.

## Persistence and network behavior

Migration 18 adds supplemental `nexus_updates` rows bound to the installed version
ID, archive SHA-256 and selected Nexus file ID. Reads also verify the Nexus mod ID
and installed version label. Choosing or revoking a source clears the old update
result, and saving rejects deleted mods or changed archive/source identities.
Update checks never change enabled state, names, installed dates, configurations,
conflict choices, prepared generations, cached archives or game files.

One Nexus identification/update operation runs at a time. Requests share the
identification adapter's five-second pacing, 20-second timeout, one-MiB response
limit, no-redirect policy and application headers. One remote file list is reused
for multiple installed files from the same mod during an operation. IDs, game
domain, categories, text, release notes and duplicate file records are validated.
Release notes render as text, including any HTML/BBCode markup.

Cancellation drops in-flight requests and retains already saved results. A
network/HTTP/GraphQL/invalid-response failure stops further requests, fails the
operation and retains previous results; the last-checked timestamp stays visible.
There is no automatic retry or polling schedule. No API key, user account, file
upload or installed archive read is required for this slice.

This slice supplies update discovery and a browser handoff. It does not download,
replace or enable updated archives automatically. Installing a second archive
through the existing import flow creates its ordinary import record; review the
old/new enabled selection and file conflicts before preparing a loadout. A future
replacement flow must handle configuration changes and retain rollback versions.

## Verification

- Offline daemon tests cover grouping, other variants, timestamps, same-version
  uploads, ambiguity, missing files/groups, malformed and partial responses,
  persistence/restart, stale identities, source revocation, skipped/unselected
  sources, deduplicated requests, cache reuse, cancellation and failure retention.
- Existing RPC ownership tests cover the new endpoint's rejection of unsupported
  games, Prism identities and bare Steam IDs before any lookup.
- Desktop tests cover optional update-column persistence and sorting with
  unchecked rows last. Browser interaction checks with a simulated native bridge
  cover checking, filtering, details, escaped release notes, download handoff,
  cancellation, failed-check cache retention and widths 880/1000/1280.
- The opt-in live contract test succeeded anonymously on 2026-10-25:
  `cargo test --locked -p lgmd live_anonymous_codeware_update_check -- --ignored`.
  Codeware file 161780 (1.20.5) resolved to a newer available file within its
  update group. Live tests remain excluded from ordinary offline runs.

References: [GraphQL modFiles](https://graphql.nexusmods.com/#query-modFiles),
[Nexus API policy](https://help.nexusmods.com/article/114-api-acceptable-use-policy).
