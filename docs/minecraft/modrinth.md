# Modrinth identification

Implemented on `feature/minecraft-instances`: identify existing native Prism
and LGMod-imported mod JARs, including disabled files. From the instance's **…**
menu choose **Identify Modrinth sources**, or identify/refresh one file from its
right-click menu or details drawer. Opening the app, instance or drawer makes
no Modrinth requests. Resource/shader pack identification is outside this slice.

The existing Source column distinguishes Modrinth matches, unidentified files,
unavailable results and files not checked yet. An **Unidentified** filter groups
JARs without confirmed sources. Local names and versions remain authoritative in
the list; source metadata supplements them in the drawer. **Managed by** preserves
Prism/LGMod ownership independently of the source. Browser buttons open the
confirmed project or exact installed version, never a guessed latest release.
Declared loader/game-version labels are source information, not a compatibility
assessment, update suggestion or dependency override.

Identification reads bounded regular files without following symlinks and computes
SHA-256 plus SHA-512 in one pass. Imported payloads must retain their recorded
SHA-256. Only SHA-512 hashes are sent to Modrinth's `POST /v2/version_files`;
project IDs from validated matches go to `GET /v2/projects` for titles. No file
contents, filenames, local paths, credentials or account data are sent. Each
response must refer only to requested hashes/projects, and the matched version
must contain a file with that exact SHA-512. No name or filename search occurs.
Missing projects leave an exact version match with an explicit metadata warning.
Unmatched files can be modified or hosted elsewhere; they are not labelled broken.

Results live in the instance's existing workspace document, keyed by local row
identity and bound to the file's content hashes and filesystem identity. Normal
inspection checks device/inode, size, modification and change timestamps, hiding
stale matches without rehashing the whole library. Explicit identification hashes
new/changed/expired files. Positive and negative results are cached for 24 hours;
single-file refresh bypasses that expiry with a one-minute request cooldown.
Failed refreshes retain any previous confirmed match and last-success timestamp,
with a visible error. File identity is checked again before results are merged.

The network phase releases the workspace lock. Publication reloads the workspace,
preserves concurrent enabled-state/preparation changes, ignores changed/removed
files and refuses to inspect a newly active session. No mod bytes, enable states,
saved configurations, warning acknowledgements or prepared plans are changed.
Metadata additions use serde defaults in API/schema 17's existing JSON workspace
contract; older documents remain readable without a database migration.

Requests use the LGMod project User-Agent, batches of at most 100 deduplicated
hashes, bounded 8 MiB responses, no redirects, 20-second HTTP timeouts and a
120-second network-phase deadline. Rate-limit headers defer subsequent requests;
there is no automatic retry loop. One identification runs at a time, capped at
2,000 JARs and 16 GiB of file reads. This first slice is a bounded request with
busy feedback; an interrupted request is rerun explicitly, rather than claiming
durable operation resumption. Completed results survive app/daemon restarts.

Verification covers hash-only HTTP requests, mismatches and unrequested results,
negative caching, unavailable/partial metadata, rate limits, response bounds,
symlinks, changed files, duplicate bytes, cross-instance isolation, concurrent
edits, unchanged originals/preparation, restart persistence and frontend states.
Browser checks cover bulk/row actions, source links, filtering, retained matches
on refresh failure, active-session locks and the existing shared mod-table layout.

References: [hash lookup](https://docs.modrinth.com/api/operations/versionsfromhashes/),
[project metadata](https://docs.modrinth.com/api/operations/getprojects/),
[API conventions](https://docs.modrinth.com/api/).
