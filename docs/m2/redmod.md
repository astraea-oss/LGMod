# REDmod two-phase implementation — controlled-test checkpoint

The DLC executable is now installed and detected. Two-phase orchestration is
implemented and verified with isolated production FUSE fixtures and a real
Steam/GE-Proton11-7 deployment of InfiniteWeight. Fresh compilation, validated
cache reuse, final gameplay projection construction and regular cleanup pass
without launching Cyberpunk. The user subsequently confirmed InfiniteWeight's
zero-weight effect in-game. Broader recovery/update acceptance remains; M2 is
not complete.

## User flow

1. Import a REDmod-format ZIP/7z/RAR with `mods/<folder>/info.json` and its payloads
   (standalone `<folder>/info.json` packages are also recognized).
   Existing CET, ArchiveXL and legacy `archive/pc/mod` packages are not REDmods
   and do not trigger deployment.
2. Prepare normally. Inputs and REDmod order are frozen into the immutable
   generation, using the cached baseline for an unchanged game installation.
3. Play modded. Steam's launch wrapper claims the session and provides a hash
   of the actual runtime command/configuration. LGMod checks artifact reuse.
4. If needed, the wrapper replaces only the Cyberpunk executable/arguments in
   Steam's command with REDmod's deploy command. The selected Steam Runtime,
   Proton, prefix and inherited environment remain in use. The installed tool's
   installed tool accepts repeated `-mod`/folder argument pairs and `-force`.
   [CDPR's older documentation](https://cdn-l-cyberpunk.cdprojektred.com/REDmod-docs.pdf)
   describes deployment and the gameplay `-modded` flag, but shows older
   comma-separated mod argument syntax.
5. A tagged process monitor records the tool's identity, projection visibility
   and completion independently of submission-wrapper lifetime. Both the tool
   and wrapper must finish before publication. Their registration is private.
6. Regularly unmount the build view **while retaining the same exclusive
   reservation**, publish validated artifacts, commit a new final generation,
   restore compatible gameplay settings and mount the final gameplay view.
7. Only then run Cyberpunk2077.exe with `-modded` under the same Steam command
   prefix. REDprelauncher.exe is bypassed to prevent a second launcher-driven
   deployment; user game arguments remain, with only `--launcher-skip` removed.
   Existing game
   lifetime/visibility monitoring and normal cleanup still apply.

Read-only Activate remains input inspection, not deployment or proof of health.
Unsupported Steam commands that expose neither Cyberpunk2077.exe nor
REDprelauncher.exe are rejected
for REDmod rather than guessed. No Steam settings, game files, runtime packages
or Proton prefixes are edited by LGMod automatically. Running the user's
selected Proton naturally uses its game-specific prefix.

## Order

The initial default is folder-alphabetical. An explicit order can be frozen with:

```sh
target/debug/lgm prepare --redmod-order 'modB,modA,modC'
```

List every selected REDmod folder exactly once. Duplicate, missing and unknown
names are rejected. Subsequent GUI preparation preserves the previous order,
removes disabled folders and appends newly selected folders alphabetically.
The report displays the actual frozen order. A dedicated GUI order editor
remains UI work; installed-mod list ordering is unchanged.

## Capture and cache boundaries

- Build-only writable targets: `r6/cache/modded/`, exact `mods/mods.json`,
  and exact `REDmodLog.txt` (diagnostics only, never published into cache/gameplay).
  Executables, DLLs, ASIs and input scripts remain immutable. Unknown writes
  produce diagnostics and prevent publication; permissions do not auto-expand.
- Existing underlying/previous compiled cache is masked, not deleted. Gameplay
  receives only the validated artifact set over this masked tree.
- Validated compiler deletion bookkeeping is discarded, not replayed. The
  published set contains only remaining files, not output whiteout records.
- Artifact identity binds recipe version, observed baseline/game build,
  complete selected input hashes, frozen order, REDmod tool/data hashes and
  Steam-provided runtime identity. Runtime identity hashes command-prefix
  programs, prefix config/runtime DLLs and relevant configuration; raw launch
  environment is not retained in the build identity.
- Tool/data hashing covers the local ~105 MB REDmod installation, not a full
  85 GB game rehash. Unchanged valid builds reuse their artifacts. Changed
  inputs/order/tool/runtime produce a different key.
- Publication uses private staging plus atomic directory rename under
  `store/_redmod/<key>`. Each published file has a size/hash record and is made
  read-only. Reuse checks identity, metadata, every file hash and completeness.
- Deployment metadata must be bounded valid JSON identifying selected folders.
  Script/tweak inputs require nonempty final.redscripts/tweakdb.bin outputs.
  This checks the contract, not the semantic correctness of opaque bytecode.
- Limits: 20,000 artifacts, 2 GiB per file and 8 GiB per set. Cache garbage
  collection is not yet implemented. Invalid cache is rejected, not silently
  trusted or overwritten.

The final artifact entries reference an existing selected REDmod owner for
registry foreign-key bookkeeping; the complete build identity records all
contributing inputs. These entries are disposable derived output, never
persistent framework settings or original imported payloads.

## Failures, recovery and diagnostics

Nonzero runtime status, unverified tool lifetime/visibility, logged tool errors,
failed filesystem operations, incomplete metadata/compiled blobs, drift or
artifact tampering prevent the game from starting. Captured output and logs
remain available. Failed builds do not replace valid cache or publish settings.

Recipe/build-policy version 2 fixes the first real deployment test: REDmod's
root-level `REDmodLog.txt` is captured and included in the session report. Only
Steam's explicitly ignored overlay-loader ELF-class warnings are excluded from
runtime error detection; native REDmod errors, other runtime errors, nonzero
exits, filesystem denials and incomplete artifacts still block gameplay.
The previous attempt did not launch Cyberpunk. A real successful deployment
and in-game effect remain to be confirmed.

Recipe 4 passes `-root` and `-mod` values as separate arguments, including paths
and folder names with spaces. Compilation mounts the full game view at the
owned session-local `redmod-view`, while reserving the real game root. Steam
launch parents can retain their game cwd without pinning the private build
mount. After regular unmount and validated publication, the session atomically
records the final generation/output/game mount root before starting its gameplay
worker. The wrapper's cwd stays outside both mounts; only child submissions get
an explicit projected cwd. No lazy/forced unmount is used.
The compiler's `-rttiSchemaPath` is bound explicitly to the installed
`tools/redmod/metadata.json`, already covered by the tool-data identity, instead
of relying on its cwd-relative default. Missing-root, invalid-root and no-mods
messages now block publication even if the tool reports a zero exit status.

`lgm launch --deployment-only` exercises the actual Steam/Proton deployment,
artifact validation, gameplay projection construction and normal cleanup without
launching Cyberpunk. This is a durable session flag returned on launch tickets,
not an environment variable or temporary change to Steam launch options.

The wrapper holds a session build lock. Deactivation/recovery checks the lock,
tagged tools and PID/start-time producer identities before unmounting. A daemon
restart or transition failure therefore cannot treat a wrapper exit as proof
that writers have stopped. Interrupted setup remains fail-closed and recoverable.

The UI shows deployment before gameplay and distinguishes fresh versus reused
artifacts in the report. Tool logs retain a redacted head/tail payload of roughly
1 MiB after execution; live logs can grow. Reports include bounded tool excerpts,
build identity/order and filesystem failures. API 7 prevents older clients from
misinterpreting build or deployment-only tickets.

## Validation and next gate

### Real deployment-only evidence — 2026-10-13

Using the installed game build 20383525, REDmod DLC and Steam-selected
GE-Proton11-7 with InfiniteWeight v2.3 plus the existing framework loadout:

- `41018a53-e91c-4596-b97a-032fb3ff9dab`: fresh five-stage deployment succeeded;
  five derived artifacts validated, gameplay view mounted and regularly
  unmounted; zero filesystem failures and no game process.
- `c6d6c0ad-b440-47c9-9c43-ccf962453db4`: validated cache reused, gameplay view
  mounted and regularly unmounted; zero filesystem failures and no game process.
- Cached preparation reused the existing observed baseline; no full game hash
  rescan was performed. The final derived generation passes the same manifest,
  registry, source-integrity, baseline and installation gate used by activation.

The compiler's nonfatal opcode/control-flow warnings remain in the captured
native log. Successful deployment and complete hashed output do not prove the
semantic behaviour of arbitrary compiled scripts. The user has now confirmed
that inventory weight stayed at zero with InfiniteWeight enabled.

### Isolated regression coverage

Fixtures verify argv replacement without shell interpolation, runtime/tool/input
identity changes, artifact completeness/tampering, exact capture boundaries,
fresh build transition, cached transition, producer observation/visibility,
reservation continuity, failed-build quarantine and unchanged underlying bytes.
They simulate compiler output and do **not** validate actual Windows deployment.

Additional interruption cases kill the isolated build/gameplay workers, or
stop between build unmount and publication, reopen the durable database and
recover the missing projection. All three retain unconfirmed output as
quarantined, publish no settings, release reservations, leave the underlying
fixture unchanged and preserve the previously validated artifact cache. A
running-game guard is also exercised. These simulate crash/reboot consequences;
they do not reboot the PC or interrupt the user's real game.

A registry-backed loadout test covers adding an unrelated archive or second
REDmod, disabling/re-enabling mods, changing frozen order and importing updated
payload bytes. Changed inputs reject the previous cache; restoring identical
inputs permits reuse. Every preparation asserts that no full-baseline progress
callback runs and that the baseline binding remains unchanged.

Run the isolated checks with `./scripts/m2-redmod-check`. Workspace tests,
live production-worker fixtures, frontend build and warnings-as-errors lint
also passed at the initial fixture checkpoint. No real game/tool deployment, runtime install,
Steam configuration change, enabled-loadout change or full game rescan was
performed during implementation.

Next: expanded real-game update/recovery and settings/loadout-change acceptance.
Unexpected real tool output paths or metadata
shapes must be reviewed from diagnostics before widening the contract. No
routine test requires another full baseline scan.
