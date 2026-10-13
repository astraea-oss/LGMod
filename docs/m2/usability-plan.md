# M2: make modded gameplay usable

This is an implementation backlog, not a statement that these features already
work. Complete this gate before expanding into Nexus integration or REDmod.
REDmod remains a separate M2 deliverable, not removed from the project scope.

## Evidence and current gaps — 2026-10-09

### Current evidence — 2026-10-13

The historical failures below were resolved for the tested loadout. All seven
tracked frameworks have positive startup evidence, reports contain zero
filesystem failures, and normal unmount succeeds. The user confirmed CET layout
persistence and Virtual Atelier in-game. Recovery and settings/loadout-change
fixtures are now covered; see the [reliability checkpoint](reliability-2026-10-13.md)
for exact evidence, remaining user-controlled gates and the REDmod boundary.
The checklists below remain acceptance requirements, not a claim that every
staged real-game or crash/update test has passed.

### Implementation checkpoint — ready for a controlled gameplay retest

The subsequent [2026-10-10 checkpoint](retest-2026-10-10.md) records actual
first-retest failures, runtime repair with backup, Codeware preparation, and
additional reviewed output/diagnostic coverage for the second test.

The backlog below preserves the acceptance gates. The implementation now has a
shared frozen policy, RED4ext exact-file configuration writes, reviewed CET
settings/log rules, bounded filesystem diagnostics, retained session reports,
framework health from positive log evidence, one-launch Proton diagnostics,
owner-compatible hashed settings/whiteout replay, quarantine of failed or
unconfirmed sessions, explicit retained-state reset, and clearer launch gating.
Malformed diagnostic records prevent healthy publication. Live FUSE fixtures
exercise atomic replacement and open handles; a production worker-kill fixture
checks identity-safe recovery and unchanged underlying inputs.

These are implementation results, not proof that the real loadout works. The
historical gaps below describe the failing pre-fix session. CET error 998, staged
framework/dependency tests, settings persistence in the actual game and broader
daemon crash-injection coverage still need evidence. Unknown database/WAL state,
directory renames and automatic schema migrations remain explicitly unsupported.
See [the updated retest instructions](README.md). No routine task requires a new
85 GB content scan.

- Native Steam/Proton launched Cyberpunk and the recorded game process saw a
  projected mod file. Session cleanup completed after exit.
- The user reported CET error 998, RED4ext failure to save `red4ext/config.ini`,
  RED4ext loading failure, and a Virtual Atelier/ArchiveXL dependency error.
- The worker permits CET's directory, RED4ext logs, and `r6/cache`, but not
  `red4ext/config.ini`. This is a confirmed policy gap: [RED4ext documents that
  it creates that file when absent](https://docs.red4ext.com/getting-started/configuration).
- CET error 998 is unresolved. Configuration access, loader/runtime dependencies,
  and filesystem semantics need evidence; do not assume the RED4ext policy fix
  also solves CET. [CET documents its runtime prerequisites and log location](https://wiki.redmodding.org/cyber-engine-tweaks/getting-started/installing).
- Worker permission rules and output classification are separate hard-coded
  lists. CET JSON/INI/TOML files are classified by extension, and settings replay
  is restricted to an identical generation. Neither is the intended final policy.
- Framework health and denied filesystem operations are not surfaced. A finished
  launch currently proves process completion, not a successful modded session.
- Routine preparation now reuses the recorded baseline. Measured cached prepare
  and plan verification were 1.48 s and 1.29 s on this installation. These are
  local observations, not launch-performance benchmarks or full content checks.

## 1. Capture diagnostic evidence first

- [ ] Record denied/failed filesystem operations: session, canonical game-relative
  path, operation, errno, rule ID, and declared owner if known. Do not infer the
  calling mod's identity solely from a process ID; unknown attribution stays
  unknown. Include create/open/write, setattr, rename, unlink, directory operations,
  and relevant unsupported calls. Avoid payloads and environment secrets.
- [ ] Deduplicate events by path/operation/error with counts and first/last times;
  bound disk usage and make dropped-event counts visible. Diagnostic failures
  must not crash the worker or change an authorization decision.
- [ ] Persist a session report independently of the mount: generation, game build,
  selected mod/framework versions and hashes, policy version, visibility/lifetime
  evidence, framework health, failures, output categories, and cleanup result.
- [ ] Collect framework/compiler logs from the private output layer. Empty or
  missing logs are `Unknown`/unconfirmed, not proof of health or absence of errors.
- [ ] Offer explicit one-launch Proton logging with retention limits, redaction,
  and a preview before diagnostic export. Do not modify the Proton prefix or
  install runtimes automatically during diagnosis.

Acceptance: an attempted RED4ext config write produces a concrete denied-path
event visible after exit; reports survive daemon restart; a healthy game process
cannot by itself mark frameworks healthy. Export omits tokens and secrets.

## 2. One reviewed policy shared by enforcement and replay

- [ ] Define serializable, versioned CP77 policy rules in `lgm-core`; include owner,
  path matcher, allowed operations, category, schema compatibility and provenance.
- [ ] Resolve game-relative rules into the selected mount prefix, freeze them with
  the session, and reject ambiguous overlaps. `lgmfs` serves/enforces the result
  without deciding game rules. Sealing/replay use that same policy version.
- [ ] Define exact-file versus subtree rules separately. An exact configuration
  file must not accidentally become a writable directory or authorize siblings.
- [ ] Permit captured creation/update of `red4ext/config.ini` as RED4ext-owned
  settings. Review bounded staging names needed for atomic saves; do not permit
  the entire RED4ext tree, DLLs, or plugin payloads just to make config writable.
- [ ] Review CET config, bindings, persistent state, logs and mod-owned data
  separately. Imported fonts/scripts/assets are not automatically mutable state.
- [ ] Classify RED4ext/framework logs as retained disposable output. Classify
  script caches as rebuildable session output until reviewed build reuse exists.
- [ ] Keep undeclared writes denied and diagnosed. Never auto-expand permissions
  based on observed failures; preserve base files and immutable mod-store bytes.

Initial policy targets:

| Target | Owner/category | Review boundary |
| --- | --- | --- |
| `red4ext/config.ini` | RED4ext / persistent settings | Exact file and explicitly supported atomic-save staging |
| `red4ext/logs/` | RED4ext / disposable logs | Bounded subtree; rotation operations tested |
| CET `config.json`, `bindings.json`, `persistent.json` | CET / persistent settings | Exact files; verify against imported framework version |
| CET mod-owned state | Declared mod / persistent state | Explicit owner and schema; unknown paths denied |
| CET/framework logs | Declared framework / disposable logs | Reviewed paths, not all files with a log extension |
| `r6/cache/` | CP77 compiler / rebuildable output | No automatic cross-build replay |
| DLLs, ASIs, scripts, game assets | Immutable inputs | No ordinary gameplay writes |

Acceptance: all three consumers—worker, sealer and replay—agree on each tested
path and operation; config creation and atomic replacement work, while sibling
DLL writes remain blocked. File content hashes under the base and store are
unchanged in fixture tests.

## 3. Prove filesystem semantics on small fixtures

- [ ] Exercise first creation, reopening, repeated writes, append, truncate,
  flush/fsync, timestamp changes, atomic replacement, log rotation and deletion.
- [ ] Preserve open-file/inode behavior across rename/replacement; test supported
  directory operations and fail unsupported semantics explicitly.
- [ ] Test policy boundaries, traversal/symlink rejection, missing directories,
  denied writes, and persistent deletion whiteouts.
- [ ] Inject worker/daemon failure while output is being written or published;
  recover without partial promotion or touching an unrelated mount.

Acceptance: supported save patterns pass real FUSE fixtures, all rejected
operations produce useful diagnostics, and unmount reveals unchanged originals.
No fixture or ordinary development rebuild scans the real game installation.

## 4. Owner-compatible persistent state

- [ ] Publish atomic, versioned state revisions with owning integration/mod,
  schema, game/baseline compatibility, source provenance, file hashes and whiteouts.
- [ ] Freeze selected revisions into a generation; unrelated loadout changes reuse
  compatible state instead of requiring the exact previous generation ID.
- [ ] Disable/remove an owner by excluding its state without deleting it. Retain
  incompatible state and expose migration/reset choices; never silently merge it.
- [ ] Separate process/mount safety from framework health. Failed or unconfirmed
  initialization retains session output without automatic settings publication;
  a crash must not partially replace the previous successful revision.

Acceptance: a setting survives restart and an unrelated mod addition; disabling
its owner hides it, re-enabling a compatible owner restores it; failed publication
leaves the last successful revision intact.

## 5. Controlled real-game verification

Keep imported mods; use temporary enabled selections, record them, and restore
the user's selection afterward. Framework dependencies remain enabled for each
test; do not mistake an intentional incomplete selection for a product defect.

1. RED4ext alone: config save, initialized log, normal exit and safe cleanup.
2. RED4ext with ArchiveXL/TweakXL: confirm each plugin's initialization evidence.
3. CET alone: verify first-run bindings and a working overlay, then persistence.
4. Add redscript and each dependent mod with its full required framework set;
   verify compilation and one observable mod behavior before testing all eight.
5. Repeat with a changed unrelated mod selection and a restarted daemon.

Request user-controlled launches at these gates; do not launch games or change
Steam/Proton settings without appropriate authorization. For error 998, collect
evidence before recommending or performing runtime installation.

Acceptance: no framework startup dialogs, positive initialization evidence,
successful dependency/compilation checks, one working dependent mod, persisted
settings and unchanged underlying fixture/game inputs after cleanup. A mount
visibility probe alone does not satisfy this gate. Game-wide byte verification,
when desired, is an explicit expensive check rather than a per-test prerequisite.

## 6. Clear everyday UI

- [ ] Prominent Steam setup confirmation and inline explanations for disabled Play.
- [ ] Visible Prepare/Prepare again and distinct cached-plan versus full-base-check
  language. Never display historical baseline bytes as freshly checked this launch.
- [ ] Separate game-start, projection-visible, and per-framework health indicators.
  Preserve `Unknown` when evidence is missing; report warnings without claiming
  all mods failed or all succeeded.
- [ ] Show last-session outcome after automatic unmount, including an actionable
  primary error, dependency fallout, logs, denied paths and retained settings.
- [ ] Provide safe retry/recovery and explicit state reset/migration actions without
  asking users to inspect SQLite, mountinfo, or terminal logs for routine failures.

## Completion boundary

Call this usability slice complete only after the fixture gates and staged
real-game tests pass. Broader crash/update recovery, REDmod artifact integration,
performance benchmarks, and M2 acceptance criteria in `PLAN.md` still remain.
Do not present Nexus integration or visual polish as substitutes for these gates.
