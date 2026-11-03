# M3 first slice: identify installed archives

The follow-on [Nexus update checks](nexus-updates.md) use confirmed file identities
to check for newer downloads in the same Nexus update group (API 18).

## Selectable Nexus category column — 2026-10-16

The anonymous v2 identification query also requests `Mod.category` (the category
name, not a file's main/optional download classification). The live schema and a
known TweakXL hash lookup confirmed this field without authentication. Category
is retained per candidate in the existing supplemental `nexus_sources` JSON;
legacy records without it still deserialize and become eligible for refresh on
the next Identify Nexus sources operation rather than waiting for the ordinary
24-hour cache expiry. New data must pass the same bounded-text validation.

API 13 adds `Mod.nexus_category` (field 11). Desktop **Mods → Choose mod columns →
Category** exposes it as an optional, resizable, persisted and sortable column;
default columns are unchanged. Missing/unavailable or cross-mod-ambiguous sources
show a dash. Confirmed source selection determines the category; unselected
same-mod candidates may supply it only when their category values agree. There
is no inference from names/extensions or mixing classifications across games.

Changing column visibility/sort reads cached local metadata only. Identification
refresh reads retained mod archives, never the game baseline. It preserves source
selection, enabled state, installation dates, custom names and prepared loadouts.
The category reflects Nexus metadata at lookup time, not a claim about the
archive's historical classification. CLI, daemon and desktop must be rebuilt
together. Tests cover parsing/legacy data, ambiguous categories, registry
enrichment, visibility/persistence and ascending/descending sorting with unknowns
last. See the [official Mod schema](https://graphql.nexusmods.com/#definition-Mod).

Implemented: library-wide anonymous Nexus identification from the game's **… →
Identify Nexus sources** action (also **Identify all mods** in mod details),
and `lgm identify-all`. This is not browsing, update detection, downloading,
account integration, dependency resolution or acceptance of the outstanding M2
performance/recovery gates.

## Behaviour

- Opening LGMod, mod details, or an archive preview makes no Nexus requests.
  Normal desktop/CLI imports automatically identify just the imported archive
  after saving it, including when adding a version of an existing mod. The import
  dialog explains that its archive hash is sent to Nexus. **Identify Nexus sources**
  remains available for older imports and retries. Both paths use the same official
  v2 GraphQL lookup and persisted per-archive results. No file contents, local paths
  or credentials are sent.
- The offline update suggestion compares download names and file destinations;
  it does not verify a Nexus file identity. A new archive hash requires its own
  lookup: the previous version's Nexus file ID is never copied across. A unique
  hash match is selected automatically; multiple matches still need a source choice.
  Existing matches (including pending or revoked selections) are reused without
  hashing or requesting them again. Unmatched results are retried after a day.
- Post-import identification is part of the durable import operation, with shared
  request pacing and cancellable hashing/waiting/network access. The payload is
  already saved at that point: offline errors or cancellation leave the import
  successful, retain its result ID, and show a retry notice. Single and batch import
  results preserve identification summaries and offer source review when needed.
  The legacy synchronous `ImportArchive` RPC remains an offline import primitive;
  desktop and CLI use `StartImport` for the full workflow.
- The daemon reads only `archives/<registered SHA-256>.<format>`, not the game
  installation or the original Downloads path. The file must be regular,
  non-symlink and at most 8 GiB. SHA-256 must match the registry before lookup.
  A missing/pruned cache reports an actionable error; filenames are never used
  to guess identity. Re-import is currently needed if the cache is gone.
- Only Cyberpunk matches (Nexus game 3333 and domain `cyberpunk2077`) are accepted.
  Duplicate identical results are deduplicated. Conflicting identities,
  malformed responses and GraphQL errors fail without replacing prior metadata.
- A single match is recognised automatically. Multiple matches remain unselected
  until **Use this source**; selection must be one of the saved hash matches.
  No match is a valid result, not a network error or evidence of an unsafe mod.
- The original import record and custom mod name are preserved. Provenance is
  supplemental per installed version and archive SHA-256 in migration 12's
  `nexus_sources` table. Selection and negative results survive daemon restart.
  These actions never alter enabled state, conflicts, generations or settings.
- The mod list/details use the selected Nexus mod title (not its download
  filename), or the common title when every candidate identifies the same mod.
  Different-mod ambiguity retains the original name until a source is chosen.
  Migrations 13/14 preserve existing custom import/edited names; legacy imports
  without import history use matching Nexus archive basenames to distinguish
  default download filenames from custom names. Subsequent custom
  renames also take priority. Original archive names remain in import history.
  Display-name resolution is read-only and does not retire the prepared plan.
- A selected source hides other candidates. **Change source** explicitly clears
  that selection and reveals all matches. Selection zero is persisted; later
  identification does not silently pick it again, including when one match
  remains. No alternative candidates or provenance are deleted.
- Identification uses the existing durable operation system: progress, cancel,
  GUI reconnection and daemon-restart interruption reporting. It processes all
  installed mods, including disabled ones, in groups of at most 50, deduplicates
  identical archive hashes per request, and reuses saved matches without expiry
  unless refreshed; empty results are reused for 24 hours.
  Missing/invalid cached archives are counted as unavailable without preventing
  other files from being identified. The final saved summary reports recognised,
  ambiguous, unmatched and unavailable counts, with up to eight failure details.
  It names up to eight mods needing a source choice so they can be found directly.
- One identification/selection at a time; network attempts are spaced at least
  five seconds apart. `lgm identify-all --refresh` requeries, but reuses results
  less than one minute old. There is no automatic network retry loop. Network
  failures fail the operation and preserve prior results. Cancellation interrupts
  hashing between bounded reads and drops an in-flight HTTP request; already
  saved matches remain. Individual CLI/RPC lookup is retained for diagnostics,
  not required as the normal UI workflow.
- Requests have a 20-second timeout, a 1 MiB response limit and no redirects.
  The source adapter is isolated in `crates/lgmd/src/nexus.rs`. Upstream error
  text is not passed through. Future authenticated endpoints need their own
  credential, redaction and rate-limit handling.
- **Open on Nexus** opens a URL constructed natively from saved numeric IDs and
  the supported game domain, not an arbitrary API-provided URL.
- MD5 is a source lookup/matching mechanism, not a security endorsement. Local
  SHA-256 identity is retained. Identifying a version does not claim it is the
  latest or compatible with the rest of the loadout.

## Contracts and verification

Daemon API 11 supports revoking source selection with `SelectModSource.file_id=0`.
API 12 adds existing installation/source metadata to mod summaries for configurable
table columns and direct mod-page links; it introduces no additional lookup.
API 10 added `StartIdentifySources` to the API-9 individual lookup,
selection and optional Nexus metadata on `GetMod`. CLI, daemon and desktop helpers must be updated together;
never replace a daemon while it has a game session or operation in progress.

Local tests also cover post-import identification of new version hashes, cached
identities shared with library identification, revoked/ambiguous source selection,
unmatched caching, and successful import completion after offline errors or
cancellation (including while waiting for the shared lookup lock).

Local tests cover SHA mismatch, links, invalid paths, empty/unique/ambiguous and
cross-game results, duplicate identities, GraphQL/HTTP failures, redirects,
response limits, additive database migration, persistence, rejected selection,
stale/deleted versions and preservation of manual provenance/custom names.
UI interaction checks use a simulated bridge; native browser opening still
needs a manual smoke test.

The explicitly opted-in network test is:

```sh
cargo test --locked -p lgmd live_anonymous_known_archive_lookups -- --ignored
```

On 2026-10-15, live anonymous queries correctly matched these cached archives:

| Archive | Nexus mod | Nexus file | Version |
|---------|-----------|------------|---------|
| Native Settings UI | 3518 | 63684 | 1.96 |
| Codeware | 7780 | 161780 | 1.20.5 |
| InfiniteWeight | 9450 | 114378 | 2.3 |

The all-zero MD5 returned an empty result. These checks did not launch the game,
scan the baseline or mutate the user's installed mods. Network tests remain
ignored in ordinary CI so outages cannot break the offline suite.

The rebuilt API-9 daemon was then tested end to end through `lgm identify` on
the installed Codeware archive. It saved mod 7780/file 161780/version 1.20.5 and
`lgm info` read that provenance back. Desired mod names/enabled states/update
timestamps and all generation IDs/states/manifest hashes were unchanged. The
idle daemon was replaced only after verifying no active session, import or game;
a private SQLite backup was retained before the additive migration.

The API-10 library operation subsequently identified the nine installed mods in
one operation: seven recognised, two ambiguous, none unmatched/unavailable. One
fresh cached result was reused and eight distinct archive hashes were queried
in one request. Desired-state and generation records were unchanged. Browser
interaction checks covered progress, cancellation, completion, cleared pending
operation state and a single service dot. Constrained layouts at 880, 983 and
1168 pixels kept all toolbar controls on one line without overflow; viewport
resize automation timed out, so these were container-width layout checks.

Manual test: reopen the rebuilt app, choose the game's **… → Identify Nexus
sources** action. Check the progress and final counts; mod details show source
names/versions/IDs and any ambiguous choices. Open a Nexus page and reopen details
to confirm persistence. The prepared plan should be unchanged. Cancel a running
operation to confirm saved results remain and the operation stops.

References: [GraphQL schema](https://graphql.nexusmods.com/#query-fileHashes),
[official client](https://github.com/Nexus-Mods/node-nexus-api).
