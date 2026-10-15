# LGMod — Project Plan

> A Linux-first game modding app: "beam mods into your games"
>
> LGMod = **L**inux **G**ame **Mod**, and **LGM** — little green man.

Repo: https://github.com/astraea-oss/LGMod (MIT)

## Vision

A native-feeling mod manager for Linux that treats Proton/Wine games and
native games as first-class citizens. From v0.1, a clean virtual-filesystem
projection gives the same user-visible outcome as MO2/USVFS—without claiming
the same injection mechanism—so mods work without being mixed into the game
directory, profiles can be switched without permanent copies, and conflicts
remain fully reversible.

## Decisions Log

| Topic            | Decision                                              | Rationale |
|------------------|-------------------------------------------------------|-----------|
| Stack            | Rust + Tauri (GUI), Rust daemon + CLI                 | Owner comfort; Rust is ideal for file/archive work |
| Target games     | Cyberpunk 2077, Baldur's Gate 3, Minecraft (FF14 deferred) | Primary personal use cases; very different modding models |
| Runtime focus    | Native Linux + Proton/Wine from the start             | Both matter for the chosen games |
| Mod sources      | Manual/local archives + Nexus Mods (v1 REST, v2 GraphQL, selected v3) | v3 lacks download links, search and update feeds; free-user flows first, Premium later |
| Nexus discovery UX | Use the user's web browser; defer in-app browse/search | Little added value for the current free-account workflow; reconsider only alongside tested Premium direct downloads and a clear benefit |
| Deployment       | Immutable `ProjectionGeneration` + session-scoped FUSE view | Keeps the real game tree clean while making conflicts, switching, and rollback deterministic |
| Architecture     | `lgmd` daemon + frontends (Tauri GUI, `lgm` CLI)      | Shared state across UIs; matches the LGM/`lgmd` branding |
| IPC              | gRPC (tonic/prost) for daemon clients; typed Tauri bridge | Versioned `.proto` daemon API plus first-class progress streaming |
| State storage    | SQLite                                                | Mod registry, manifests, profiles, load orders |
| v0.1 scope       | CP77 only, polished                                   | One vertical slice done well |
| Distribution     | GitHub Releases first; Flatpak/AppImage later         | Flatpak will later bundle WebKitGTK, dodging distro fragmentation |

## Architecture

Cargo workspace:

```
lgmod/
├── crates/
│   ├── lgm-core/     # Detection, parsing, projection resolution, registry (SQLite)
│   ├── lgm-proto/    # Generated tonic/prost daemon API types
│   ├── lgmd/         # Daemon binary: gRPC server (tokio), owns all state
│   ├── lgmfs/        # Supervised FUSE worker; presents one frozen projection
│   └── lgm/          # CLI binary: thin tonic client (clap)
├── apps/
│   └── desktop/      # Tauri app; Rust side = gRPC client, bridges to webview via Tauri IPC
└── proto/            # Source of truth for daemon RPC: lgmd.proto
```

Notes:

- The webview cannot speak raw gRPC, so the Tauri **Rust** shell is the gRPC
  client; the JS frontend talks to it through a separate Tauri command/event
  contract. Protobuf is canonical for `lgmd` RPC, while `tauri-specta`
  generates TypeScript only for bridge DTOs. Explicit adapters connect the two
  contracts, with serialization/contract tests preventing accidental drift.
- `lgmd` lifecycle: started on demand by a race-safe launcher (or a user
  systemd socket where available), then contacted over its Unix domain socket.
  A process lock, atomic socket publication, readiness timeout, stale-socket
  recovery, and API-version handshake make concurrent GUI/CLI startup safe.
- The socket lives below a mode-`0700` directory in `$XDG_RUNTIME_DIR` (with a
  secure, ownership-checked per-user fallback when it is unavailable); peer
  credentials and socket permissions restrict it to the owning user. The daemon
  has a documented idle-shutdown policy and drains in-flight operations before
  exit. A mounted or recovering session prevents idle shutdown.
- All desired-state resolution and mutation planning lives in `lgm-core` so it
  is unit-testable without any frontend, daemon, or live FUSE mount. `lgmfs` is
  a deliberately small worker that serves an already-resolved generation; it
  does not make conflict or load-order decisions.

## Projection strategy (the core abstraction)

LGMod separates **what the game should see** from **how that view is exposed**.
Reconciliation resolves the complete desired state for a game (the implicit
default loadout in v0.1, a selected profile from v0.2 onward) into an immutable
`ProjectionGeneration`. Each normalized virtual path identifies exactly one
winner and backing object: an original game file, mod-store file, generated
output, or whiteout. Directories, metadata, conflict provenance, and the write
policy for each projected root are recorded as part of the generation.

```
trait ProjectionResolver {
    fn resolve(&self, desired: &DesiredGameState) -> Result<ProjectionPlan>;
    fn commit(&self, plan: &ProjectionPlan) -> Result<ProjectionGeneration>;
}

trait SessionProjector {
    fn mount(&self, generation: &ProjectionGeneration) -> Result<MountedSession>;
    fn verify(&self, session: &MountedSession) -> Result<SessionDriftReport>;
    fn unmount(&self, session: MountedSession) -> Result<SessionReport>;
}
```

`resolve` is read-only: it normalizes destinations, chooses conflict winners,
validates backing content and generated files, checks permissions and FUSE
capabilities, and produces a reviewable path map. `commit` stores that map
atomically; a committed generation never changes. A store version, generated
output, or baseline referenced by a live or retained generation is pinned
against garbage collection.

Generation immutability covers the manifest and LGMod-owned content. Original
game bytes remain in the installation: v0.1 does not snapshot or retain them.
Each generation records its baseline identity and may be activated or replayed
only against a matching underlying tree. Revalidate before mounting; drift
requires reconciliation and a new generation. A pre-opened descriptor preserves
access to the hidden tree, but does not freeze its bytes against external
writers. Detected drift during a session enters the recovery protocol below.

The v0.1 implementation is **FuseSessionProjector** (using the `fuser` crate):

1. `lgmd` reserves the installation and all projected roots, opens the
   underlying roots as directory descriptors, revalidates their identities and
   baseline, and freezes the selected generation before mounting.
2. A supervised `lgmfs` worker mounts directly over the same non-empty root.
   Original files remain underneath and are served through descriptor-relative
   operations; mod and generated files are read from immutable LGMod storage.
3. Writes never leak into the underlying tree or mod-store objects. Each
   projected root is either read-only or copy-on-write to profile/session
   output in v0.1. Deletions in copy-on-write roots create whiteouts.
4. The game and integration tools run while the frozen view is active. New
   desired-state changes create a new generation for the next session rather
   than mutating the live view beneath a process.
5. On session end, writers are quiesced and output is flushed and sealed. The
   exact mount identity is verified and the view is unmounted; sealed output is
   then classified, hashed, and published according to the output policy below.
   Unmounting reveals the underlying tree; external drift is reported separately.

A session that spans multiple roots uses a durable state machine
(`Preparing` → `Mounted` → `Launching` → `Running` → `Draining` → `Unmounted` or
`RecoveryRequired`). LGMod launches nothing until every required root is
mounted and verified. If setup fails partway, it unmounts the successfully
mounted subset in reverse order. Normal shutdown waits for the registered game
session, integration tools, and open filesystem users to exit, flushes output,
and uses a regular unmount; an `EBUSY` result reports the holding processes
instead of forcing a lazy unmount. Bare activation stays in `Mounted` until
explicit deactivation moves it to `Draining`.

Reservations are exclusive per installation and across overlapping roots,
including ancestor/descendant paths and aliases of the same directory. Acquire
the complete set atomically before opening backing descriptors; revalidate
identities afterward. A second activation or launch reports the owning session
instead of stacking mounts. Coalesce nested roots within a plan into one
approved ancestor projection. A REDmod build-to-gameplay operation retains its
reservation between phases. Durable reservations survive daemon restart and
remain held through uncertain recovery until mount absence and operation
completion are established; recovery runs before accepting new activations.

Mount the smallest game-specific roots that give complete behavior; do not
overlay an entire prefix or library when a mod directory is sufficient. The
projector is mount-based, not USVFS-style process injection. The mount must be
created before launch and visible inside Steam Runtime/Pressure Vessel. Flatpak
Steam is a separate compatibility target because its private mount namespace
may require a host daemon plus explicit filesystem/socket exposure.

If a mod destination directory is absent, select the nearest existing ancestor
that the integration explicitly permits, and synthesize missing directories
inside the projection. Never create mountpoint directories in the underlying
tree. The destination preview shows expanded roots and their write policies;
reject the layout if no approved existing ancestor covers it. A missing
installation still enters `Missing`/`NeedsReattach`, rather than triggering
ancestor fallback outside that installation.

`lgmfs` receives only a read-only generation descriptor and narrowly scoped
directory descriptors from `lgmd`. Each worker has a unique session ID, mount
token, and filesystem name. Cleanup checks `/proc/self/mountinfo` and the token
before unmounting, never unmounts a path based only on its name, and fails
closed if identity is uncertain. Worker death may leave a disconnected FUSE
mount, but cannot alter the hidden tree; the supervisor or next startup removes
it only after validating its identity. Recovery reconciles session records with
actual mounts instead of assuming that database state proves a mount exists.
If `lgmd` exits while a healthy worker is serving a running game, the worker
continues serving its frozen generation. A restarted daemon authenticates and
re-adopts it through its per-session control socket. The launch monitor must
survive independently of the daemon and remain reachable by the worker. After
the registered session ends, an orphaned worker flushes and attempts its normal
identity-checked unmount. Lost or ambiguous lifetime evidence retains the mount
in recovery rather than treating a launcher exit as game completion.

### Captured output and replay

Every writable path has an integration-defined category and owner. In v0.1,
persistent state belongs to the game's default loadout; v0.2 scopes it to the
selected profile.

The CP77 integration defines one versioned write-policy manifest in `lgm-core`.
Each rule declares exact paths or bounded subtrees, an owner, allowed operations,
output category, compatibility key, and temporary-file/atomic-replacement
behavior. `lgmfs` enforces that frozen manifest; sealing, replay, preflight, and
diagnostics consume the same rules. Do not maintain separate worker allowlists
and extension-based replay rules. A JSON/INI/TOML extension alone is not evidence
that a captured file is persistent user state. Framework binaries, mod scripts,
and assets remain immutable unless an explicitly reviewed build step produces
them. Undeclared operations are denied and recorded, not silently written through
or automatically authorized after a failure.

Persistent-state compatibility is owner/schema/game-bound, not tied solely to
one projection generation. Adding an unrelated mod must not reset compatible
settings. Removing or disabling an owner hides its retained state; updates with
incompatible schemas require an explicit migration/reset decision. Ownership
must be attached when resolving the starting view and recorded with captured
files and whiteouts. A clean game exit proves lifetime completion, not framework
health; failed or unconfirmed framework sessions retain output without silently
publishing new persistent-state revisions.

| Category | Next-session behavior | Invalidation and retention |
|----------|-----------------------|----------------------------|
| Persistent user state (settings and mod-owned state) | Publish a versioned state revision after a clean session; include compatible revisions in the next generation | Associate paths and whiteouts with their owning mod/integration and compatibility version; disabling the owner excludes its state without deleting it. Incompatible updates require an explicit migration or reset decision |
| Disposable session output (logs, temporary files, caches declared disposable) | Excluded from the next generation | Retain for inspection until an explicit purge under the output retention policy |
| Derived build artifacts (including REDmod output) | Include only a complete, successfully published artifact set whose build identity matches | Changed inputs invalidate the entire set; failed or interrupted builds never replace the last successful set |
| Undeclared or compromised-session writes | Quarantined and excluded from automatic replay | Report for inspection; never automatically promote or merge |

The frozen starting view resolves baseline → selected mod winners → valid
derived artifacts → compatible persistent state, with later layers taking
precedence only at paths authorized for that category. During play, the mutable
session output layer is uppermost. Whiteouts follow the same ownership,
precedence, and invalidation rules as files. Category overlaps without an
explicit integration rule fail resolution. A manifest remains immutable while
its session output evolves; replay of the starting view also pins the selected
persistent-state revision. Output publication is journaled and atomic so crash
recovery can finish or quarantine a sealed set without partially promoting it.

### External update and drift recovery

Before activation, check Steam update/verification state and baseline identity,
then recheck after mounting and before launch. These checks and monitoring do
not prevent external races: an updater may touch the projection while changing
Steam metadata outside it, or mutate backing files through existing handles.

On detected update activity or backing-tree drift during preparation or play:

1. Durably mark the operation/session compromised and the installation
   `ReconciliationRequired`; block new launches and output promotion.
2. Cancel any pending launch, request that active games/tools and the external
   updater stop, and wait for writers and launch activity to quiesce. Do not
   force an unmount under active users; uncertain ownership or `EBUSY` retains
   `RecoveryRequired` with actionable diagnostics.
3. Seal and quarantine captured output, then perform identity-checked unmount
   of the mounted subset. Keep installation reservations throughout recovery.
4. Inspect the exposed installation and Steam metadata. If an update may have
   targeted the projection, require Steam verification/repair while unmounted;
   otherwise reconcile the observed drift explicitly. Only after reconciliation
   succeeds record a new baseline, invalidate dependent generations/builds, and
   release the launch block and reservations. Reservations here block LGMod
   operations, not the external repair tool.

The unchanged-tree guarantee applies to LGMod writes. External writers can
invalidate a live view; v0.1 detects and recovers from that condition but does
not promise isolation from arbitrary same-user filesystem access.

### Future materialization backends

`Materializer` is a separate, later compatibility interface, not the core
deployment model. A future copy or symlink materializer may consume the same
`ProjectionGeneration` for systems or games where FUSE cannot be used, but no
materializer is required for the v0.1 success path:

```
trait Materializer {
    fn plan(&self, generation: &ProjectionGeneration) -> Result<MaterializationPlan>;
    fn apply(&self, plan: &MaterializationPlan) -> Result<MaterializationReport>;
    fn revert(&self, report: &MaterializationReport) -> Result<RevertReport>;
}
```

Every projection goes through a per-game `GameIntegration` that knows the
destination layout, safe mount roots, write policy, generated outputs, and
load-order mechanism (see matrix below).

## Game support matrix

| Game            | Runtime        | Mod types                                   | Load order mechanism                      | Status |
|-----------------|----------------|---------------------------------------------|-------------------------------------------|--------|
| Cyberpunk 2077  | Proton (Steam) | Archive (.archive), REDmod, CET (lua), RED4ext (dll), TweakXL/ArchiveXL | REDmod deploy order; CET none | v0.1 |
| Baldur's Gate 3 | Proton         | .pak mods (+ Script Extender)               | modsettings.lsx (XML) edit                | v0.2 |
| Minecraft        | Native (Java)  | Fabric/Forge/NeoForge/Quilt jars, resource packs, shader packs | Per-instance, loader-managed           | v0.3 |
| Final Fantasy XIV | Proton       | Dalamud plugins, Penumbra .pmp packs        | Managed by Dalamud/Penumbra               | Deferred |

### CP77 specifics (v0.1)

- Game discovery: Steam library parsing (`steamlocate`-style), then resolve
  both the game installation and its Proton prefix via compatdata;
  GOG/Heroic later.
- Steam launch uses a session-token handshake with a monitor/wrapper in the
  actual game launch path. The Steam command submitting the request is not
  the lifetime authority: an existing client may accept it and outlive that
  command. Record the session token, installation, generation, and process
  identities including start times; keep enough durable evidence for daemon
  re-adoption without trusting a reused PID. Enter `Running` only after the
  monitor acknowledges the expected game and projection. M0a must prove how
  the wrapper receives the token, preserves user launch options and Proton
  selection, and tracks the game after intermediate launchers exit. Timeout
  or ambiguous launch status blocks further launches and enters recovery until
  a late game start is ruled out. Bare `activate` remains mounted until explicit
  deactivation and must not infer lifetime from a Steam submission command.
- CP77 integrations receive distinct typed roots: the native game-install
  root, Proton-prefix root, Windows user/AppData root, and the Steam/Proton
  runtime needed to invoke Windows tools. Game files are not routed through
  `dosdevices`; prefix mappings are used only for Windows-side paths.
- Install flow: import archive (zip/7z) → detect mod type from structure →
  register files + hashes in registry → resolve a projection generation →
  expose it through a FUSE session over the required game or prefix roots.
- Conflict detection = normalized destination-path overlap across the complete
  enabled set. Winner choices are inputs to the projection plan, so disabling
  one winner automatically reveals the next selected provider.
- REDmod support includes invoking the game-provided `redmod.exe` under the
  selected Proton prefix where required, using the Proton version and launch
  environment selected for that Steam game. Expected REDmod outputs are
  declared by the integration, captured in a copy-on-write output layer,
  ingested into a derived-output store, and included in the next immutable
  generation. This is a two-phase flow: a short build session projects REDmod
  inputs and captures its output, then LGMod unmounts, ingests that output,
  resolves a final gameplay generation, and mounts that frozen view for CP77.
  Undeclared writes are reported rather than silently promoted.
- REDmod's build identity includes the baseline/game version, tool content
  hash, selected mod input hashes and load order, relevant configuration,
  Proton/runtime identity, and integration recipe version. Reuse requires an
  exact match and a complete validated output manifest. Enable/disable,
  upgrades, and tool/configuration changes invalidate affected builds; final
  gameplay resolution cannot retain stale artifacts from disabled inputs.

### BG3 specifics (v0.2)

- .pak management + `modsettings.lsx` load-order editing; validation of mod
  metadata (author, version, dependencies) from pak contents.

### Minecraft specifics (v0.3)

- Simplest projection model: jars in a per-instance `mods/` view — a good
  validation of generation resolution across very different game shapes.
- Instance discovery: Prism Launcher instance directories (primary), vanilla
  launcher profiles, and manual instance registration.
- Loader awareness: Fabric/Forge/NeoForge/Quilt — respect loader + MC version
  compatibility when installing; per-instance config in `config/`.
- Natural fit for **Modrinth** (auth-free read API) and CurseForge — the most
  frictionless mod-source integration in the lineup; likely lands here before
  Nexus-style flows for other games.
- Projection over the instance `mods/` directory; resource/shader packs follow
  the same generation model. A launcher-native instance integration may be a
  simpler future compatibility backend without changing conflict resolution.

## Safety invariants

Non-negotiable rules for anything that touches game directories:

1. **The underlying tree stays clean.** A FUSE session does not replace, move,
   link, or copy mod files into the game installation. Original content is
   exposed read-only through the projection; permitted writes go to a declared
   copy-on-write output layer, never through to the hidden tree by accident.
2. **Inventory before first projection.** LGMod records an observed baseline
   of paths, metadata, and hashes in every root it may overlay. This is not a
   byte snapshot or proof of a pristine installation. Label content as verified
   original only where a trusted reference supports that conclusion; an initial
   inventory alone cannot identify all pre-existing mods. Record reference
   provenance and verification scope separately, and compare against the
   observed baseline before activating a generation.
3. **Reversible by construction.** Enable/disable/uninstall never requires
   re-downloading or reconstructing overwritten bytes. Unmounting reveals the
   underlying tree. Retained generations and immutable store/state content
   reproduce a previous starting view only while its original baseline bytes
   remain available and match. v0.1 rejects replay against a changed baseline;
   restoring historical game versions is outside its scope.
4. **No live-view mutation.** A mounted session is pinned to one immutable
   generation. Conflict or load-order changes prepare another generation and
   take effect only after the current session ends or the user explicitly
   restarts it.
5. **Writes are explicit data.** Each root has a reviewed write policy.
   Captured writes and whiteouts are attributed to a session, visible to the
   user, and promoted to derived output only according to the integration.
   Undeclared writes are never silently merged into the base or mod store.
6. **Mount cleanup is identity-safe.** LGMod unmounts only a mount whose token,
   filesystem name, root, and recorded session all match. If uncertain, it
   reports a recovery action instead of touching an unrelated mount.
7. **Precise recovery language.** "Deactivate" unmounts LGMod's live view.
   "Discard session output" removes only captured writes after confirmation.
   "Baseline check" inspects the underlying tree and reports external drift;
   Steam verification may be recommended for drift LGMod cannot reconstruct.
8. **Version-aware baselines.** Steam updates and verification are blocked
   in LGMod-owned flows while a session is mounted, but an external Steam action
   cannot be prevented. Detected activity invokes the external-update recovery
   protocol: block launches, quarantine output, quiesce users, unmount safely,
   and reconcile/repair before recording a new baseline. Old generations and
   derived artifacts cannot silently reuse changed backing content.
9. **Exclusive root ownership.** Installation and overlapping-root reservations
   cover setup, build-to-gameplay transitions, play, and recovery. Missing mod
   directories exist only in an approved ancestor projection; LGMod never
   creates underlying mountpoints to satisfy an install layout.

## Security model

- All mod content is **untrusted input**:
  - Archive extraction with zip-slip / symlink-escape protection (reject
    absolute paths, `..` components, traversal through existing symlinks,
    special files, hardlinks, and device nodes).
  - Entry-count, total-size, per-file, compression-ratio, nesting, and
    disk-space limits are enforced while extracting into a private staging
    directory. Encrypted or unsupported entries fail closed.
  - Archive formats are decoded in-process; filenames are never interpolated
    into a shell command.
- LGMod always computes a local SHA-256 content identity. Downloads are also
  checked against source metadata using whatever hash algorithm that source
  actually supplies (MD5 for Nexus); the UI distinguishes source verification from a purely
  local integrity hash.
- `lgmd` listens only on a Unix domain socket in the user's runtime dir —
  no TCP, no root. Frontend auth via socket peer credentials.
- `lgmfs` also runs unprivileged. It receives pre-opened, least-privilege
  descriptors and validates every virtual path component; backing-file access
  is descriptor-relative and constrained beneath its declared root. FUSE
  control options do not grant other users access to the mount.
- Nexus credentials (a user-supplied personal API key; an SSO key or OAuth
  token once Nexus registers LGMod) are stored in the desktop secret
  service/keyring, with an explicitly selected mode-`0600` file fallback for
  systems without one; they are never written to logs or debug bundles.
- LGMod never executes mod payloads. CET lua / RED4ext dlls / Minecraft jars
  run inside the game, not LGMod. The narrowly allowed process launches are
  trusted system/game integrations such as the `nxm://` browser handler and the
  game-provided `redmod.exe`; arguments are structured and never shell-expanded.

## Storage layout & data model

```
~/.local/share/lgmod/
├── lgmd.db                      # SQLite (WAL mode)
├── store/<mod-id>/<version>/    # extracted mod payloads (source of truth)
├── generations/<id>/manifest    # immutable projection manifests
├── outputs/<game-id>/<id>/      # sealed output, state revisions, build artifacts
├── archives/<sha256>            # original archive cache; format in DB
├── baseline/<game-id>/          # observed manifests + verification provenance
└── backups/<sha256>             # future materializer/transformation backups
$XDG_RUNTIME_DIR/lgmod/
└── sessions/<id>/                # tokens/control data; no durable payloads
~/.config/lgmod/lgmd.toml        # settings
~/.local/state/lgmod/log/        # rotating logs
```

Core tables (sketch): `games` (including discovery/lifecycle state), `mods`,
`mod_versions`, `files` (per-version source path, normalized destination, hash,
size), `desired_items` (the v0.1 default loadout), `conflict_choices`,
`projection_generations`, `projection_roots`, `projection_entries`, `sessions`,
`root_reservations`, `launch_registrations`, `session_outputs`, `state_revisions`,
`build_artifacts` (build identity + complete output manifest),
`operations` and `operation_steps` (import/resolution/output
recovery journal), `backups`, `dependencies`, `sources` (Nexus / Modrinth /
manual, provenance, ids, last-checked), `profiles` (v0.2), and `profile_items`
(v0.2).

SQLite is owned by `lgmd`; frontends never open it directly. Migrations are
provided by the selected database layer, embedded into `lgmd`, applied
transactionally, and backed up before incompatible changes; schema changes are
not hand-rolled at runtime. Long-running gRPC operations carry an operation ID,
support cancellation, and can be queried after a client reconnects; retrying an
operation ID is idempotent.

A previously registered game transitions among `Found`, `Missing`,
`PathChanged`, and `NeedsReattach`, with an independent
`ReconciliationRequired` launch block for drift or interrupted updates.
A missing installation or selected mount root is never treated as an empty
directory or recreated. Verify/deactivate report the target as unavailable
while retaining manifests and journals; the user can reattach the installation
and reconcile, or explicitly forget it with a warning that cleanup could not
be verified.

## UX outline (GUI)

- **Library** — games grid with detection status (found/missing/runtime).
- **Game detail** — installed mods with enable/disable toggles, update badges,
  conflict summary, generation status, "Play modded"/"Deactivate", captured
  output by category, persistent-state compatibility decisions, and "check
  underlying tree" with observed/verified baseline status and recovery actions.
- **Install flow** — drag-drop archives, a destination preview for ambiguous
  layouts, Nexus browser-to-LGMod download handoff, source identification,
  and per-file streaming progress. Discover mods in the user's web browser;
  an in-app Nexus catalogue/search UI is not a v0.1 requirement. Validate
  downloaded archives and show destination/conflict previews before import.
- **Conflict report** — destination-path overlap with per-winner choice.
- **Launch diagnostics** — separate game-process, projection-visibility, and
  per-framework health states; initialization without evidence is `Unknown`,
  never healthy. Keep the last-session summary visible after unmount, with
  actionable policy failures and links to retained logs. Explain disabled Play
  actions inline and make Steam setup confirmation prominent. Optional
  one-session Proton diagnostics have bounded retention and redact secrets.
- **Settings** — store location, game paths, Nexus account/authentication,
  renderer fallback.
  The [local usability pass](docs/local-usability.md) implements renderer
  preferences, read-only storage/game paths and managed-folder shortcuts;
  relocation and manual path overrides still need implementation. It also adds
  native archive drops, validated destination edits and read-only sealed-output
  browsing. Nexus account controls remain deferred with M3.

CLI mirror: `lgm import|list|enable|disable|prepare|launch|activate|deactivate`,
plus `verify|search|install`. `prepare` commits a generation without mounting
it, `launch` mounts and starts the supported game flow, and `deactivate`
verifies mount identity before unmounting. Changing desired state while mounted
prepares the next generation and reports that a restart is required.
Cache management is exposed as `lgm cache status|gc`, with `--dry-run` support.

## Testing & CI

- `lgm-core`: unit tests for parsing/detection + integration tests against
  **fixture game trees** (fake Steam library, fake Proton prefix, fake Prism
  instance) exercising generation resolution without requiring FUSE.
- Linux integration tests, gated on `/dev/fuse`, exercise direct overmount of a
  non-empty fixture, hidden-base reads, replacement/new files, directory
  merging, whiteouts, copy-on-write, executable files, memory-mapped reads,
  flush/unmount, and restoration of an unchanged underlying tree.
- Generation ↔ view consistency tests: resolve → mount → verify → unmount
  exposes the exact winners and leaves zero underlying-tree drift.
- Baseline tests distinguish observed inventory from trusted verification,
  reject replay after backing bytes change, and exercise drift between resolve,
  commit, mount, and launch. Retaining hashes alone must not authorize replay.
- Output tests cover settings surviving two sessions, owner disable/re-enable,
  incompatible mod upgrades, whiteout precedence, REDmod build invalidation,
  and interrupted publication without partial or stale artifact reuse.
- Reservation tests race GUI/CLI activation and build/launch requests across
  identical, aliased, and ancestor/descendant roots, including daemon restart
  between REDmod phases. Missing-destination fixtures start with every
  mod-specific directory absent and prove approved ancestor selection without
  underlying directory creation; unsupported layouts fail before mounting.
- Failure-injection tests cover cancellation and `lgmfs`/`lgmd` crashes at each
  session transition, stale database/runtime state, permission failures, disk
  exhaustion in the output layer, store moves, game updates, and simultaneous
  GUI/CLI operations. After killing `lgmfs`, an identity-checked recovery
  unmount must reveal the unchanged base tree without cleanup code writing into
  it.
- Adversarial archive tests cover traversal, links and special files, extreme
  compression ratios, excessive entry counts, malformed metadata, and
  ambiguous/multi-root layouts.
- Lifecycle tests cover an unmounted Steam library, game uninstall/reinstall,
  path changes, reattachment, refusal to recreate a missing game root, and
  refusal to update or verify the game while LGMod has an active mount.
- Launch tests cover Steam already running, submission-command exit, an
  intermediate launcher exiting before the game, failed/delayed handshakes,
  daemon restart during play, and a lost monitor. Update-race tests inject
  writes into both projection and backing tree while Steam-like metadata
  changes outside it, during setup and gameplay; verify quarantine, launch
  blocking, safe unmount, and mandatory reconciliation before reuse.
- Benchmarks cover lookup-heavy startup, large sequential reads, random reads,
  and CP77 launch/load time versus the unmounted game.
- Contract tests cover protobuf ↔ Tauri bridge adapters and representative
  serialization round-trips.
- GitHub Actions: rustfmt, clippy `-D warnings`, tests, builds,
  `cargo deny check`; versioned protobuf contract snapshot and breaking-change
  check against the base revision; Linux Debian/tarball packaging and isolated
  helper/installer smoke tests. AppImage remains deferred.
- Per-milestone manual smoke checklist for the GUI, kept in `docs/`.

## Operations

- `tracing` structured logging with rotation in `~/.local/state/lgmod/log/`;
  "copy debug info" bundles versions + detection results + recent errors.
- The archive cache has a configurable byte cap and LRU pruning. Automatic GC
  removes only cache blobs: it never touches extracted store versions,
  baselines, backups, pinned archives, captured outputs, or artifacts referenced
  by a retained generation, live session, or in-flight operation. GUI/CLI show
  a dry-run summary before manual purges.
- `lgmd` supervises `lgmfs` workers and records session transitions durably.
  Shutdown first stops new launches, asks games/tools to exit where LGMod owns
  them, flushes outputs, and unmounts; it never treats process termination alone
  as proof that a mount disappeared.
- App self-update via Tauri v2 updater against GitHub Releases — **v0.2**;
  v0.1 is manual download.
- No telemetry. Crash handling is local-only.

## Milestones

- **M0a — Disposable FUSE and launch feasibility spike**: a minimal projection
  worker, supervisor/launch monitor, and fixture harness. Defer production
  workspace structure, Tauri, database migrations, and full daemon IPC until
  this gate passes. Prove all of the following on fixtures and a real CP77
  Steam install:
  unprivileged direct overmount of a non-empty root; hidden-base access through
  a pre-opened directory descriptor; replacement, addition, whiteout,
  copy-on-write, executable, and mmap behavior; safe recovery when either
  worker or daemon is killed (including a disconnected mount); mount visibility
  through the selected Proton/Steam Runtime; Archive, REDmod, CET, RED4ext,
  TweakXL, and ArchiveXL loading from the projected view; and REDmod execution
  with captured output. Prove launch-token delivery and lifetime tracking with
  Steam already running, intermediate launcher exit, failed/delayed launch,
  and supervisor restart during play. Fixtures must also prove missing-root
  ancestor selection, overlap exclusion, and external-update recovery during
  setup and play, including metadata changed outside the projected roots.
  Record the concrete supported root/write-policy map and launch-monitor
  mechanism as spike deliverables; a successful file overlay alone is
  insufficient evidence for the gate.
  Record launch/load overhead against the unmounted game using at least five
  paired runs under the same cache/shader conditions. The provisional budget is
  no more than 10% regression in median time-to-main-menu and no more than 15%
  throughput loss in the fixture's large sequential and lookup-heavy workloads;
  any revised budget requires a documented decision before product work
  continues. This is a hard go/no-go gate: correctness failures, unsafe
  cleanup, missing launcher visibility, or performance outside that budget stop
  the FUSE-first plan for redesign rather than being deferred into polish.
- **M0b — Application skeleton**: after M0a passes, scaffold the Cargo
  workspace and CI; add `lgmd` health/ping over UDS, lifecycle/version
  handshake, embedded SQLite migrations, Tauri connection status, and
  `lgm ping`. Carry forward the spike's validated contracts and fixtures;
  disposable implementation code need not become production code.
- **M1 — Import & registry**: game detection (Steam/CP77), archive import
  through private staging (zip/7z), mod type detection with destination preview,
  registry CRUD, observed baselines and verification provenance, immutable
  `ProjectionGeneration` resolution with baseline matching, conflict winners,
  CLI verbs (`import`, `list`, `info`, `prepare`), resumable operation IDs, and
  progress events streaming over gRPC.
- **M2 — Project & launch**: production `FuseSessionProjector`/`lgmfs`, CP77
  safe-root selection and exclusive reservations, launch handshake/monitor and
  activate/launch/deactivate lifecycle, persistent-state and output policies,
  REDmod build/output integration with build identity and invalidation,
  generation/view verification, crash and external-update recovery,
  failure-injection tests, and GUI mod list + "Play modded" flow.
  The immediate implementation order and real-game usability gate are in
  [`docs/m2/usability-plan.md`](docs/m2/usability-plan.md). Framework loading,
  write diagnostics, and compatible settings persistence are M2 requirements,
  not deferred polish. The tested loadout now passes framework startup, CET
  persistence and Virtual Atelier gameplay; see the
  [2026-10-13 checkpoint](docs/m2/reliability-2026-10-13.md). M2 remains
  incomplete: expanded real-game recovery/update injection and
  real-game settings/loadout-change acceptance still require evidence.
  The two-phase REDmod implementation, fixture results and successful real
  deployment/cache-reuse checks, user-confirmed InfiniteWeight gameplay and
  isolated interruption/loadout-invalidation tests are recorded in
  [`docs/m2/redmod.md`](docs/m2/redmod.md); M2 as a whole is not yet accepted.
  Recovery/update fixture coverage, clearer launch gating, GitHub checks and
  Debian/tarball packaging are implemented. The
  [2026-10-14 performance checkpoint](docs/performance.md) records lookup
  throughput outside budget and incomplete paired game timings; these remain
  explicit acceptance gates, not waived by successful builds.
- **M3 — Nexus**: no single Nexus API version covers a mod manager.
  First slice: library-wide anonymous archive identification as a durable,
  cancellable operation, persistent provenance
  and source details are implemented; see
  [`docs/m3/nexus-identification.md`](docs/m3/nexus-identification.md).
  Accounts, downloads and update detection remain unimplemented. In-app Nexus
  browsing/search is deliberately deferred, not the next implementation step:
  the user's browser handles discovery better for the current free-account
  workflow. Reconsider only when Premium direct downloads are available to
  test and an integrated browser offers a clear benefit; Premium alone does
  not make it a requirement.
  API coverage: v3 is
  mostly an author/publishing API with no download-link, search or update-feed
  endpoints, so use v1 REST for account validation and download links, v2
  GraphQL for search, metadata, MD5 lookup and archive contents, and v3 only
  for file version chains and dependencies. Most useful v3 endpoints are
  Experimental and v1 is labelled legacy: keep every call behind one isolated
  client with per-endpoint contract tests. Work in order of value to a free
  (non-Premium) account:
  1. Anonymous (no login): identify manually imported archives by MD5 via v2
     `fileHashes` (filter by game; one hash can match several files) and record
     Nexus provenance in `sources`; cache metadata for identified files.
     General search/catalogue UI and pre-download archive-content/conflict
     previews are deferred with in-app browsing. Downloaded archives still
     receive authoritative local destination and conflict validation.
  2. Personal API key (pasted by the user, validated with v1
     `users/validate.json`): free-user download through the website's "Mod
     Manager Download" button, with LGMod as an opt-in, reversible
     `x-scheme-handler/nxm` handler (`lgm nxm <url>` forwards to `lgmd`; only
     one system handler can exist) and v1 `download_link.json` using the link's
     `key`/`expires`; MD5 source verification; progress; update checks via v1
     `updated.json` per game, refined by v3 file version chains.
  3. Dependency and DLC suggestions from v3 materialized dependency ranges,
     shown as advisory because only adopting authors publish them.
  4. Deferred until a Premium account is available to test: Premium direct
     downloads via v1 `download_link.json` without an `nxm://` link.
  In parallel, ask the Nexus Community team to register LGMod for SSO or an
  OAuth client; until then, API-key paste is the only login. Honour v1
  `X-RL-*` headers (2,500/day then 100/hour per user, ~30 req/s burst) and
  batch v2/v3 requests, whose limits are undocumented; do not rely on
  `Retry-After`. Signed download URLs are acquired immediately before transfer,
  never persisted as reusable data, and reacquired when a transfer resumes.
  Collections, tracking/endorsements and author tools are out of M3 scope.
- **M4 — v0.1 polish**: conflict report and
  captured-output UI, onboarding, performance validation, recovery docs, and a
  GitHub Release with binaries.
- **v0.2**: BG3 support under Proton; profiles/loadouts; optional copy/symlink
  `Materializer` compatibility backends; self-updater.
- **v0.3**: Minecraft support (Fabric/Forge/NeoForge, Prism instances) +
  Modrinth integration; candidates to pull forward given its simplicity.
- **Post**: FF14 (Dalamud/Penumbra), Flatpak Steam/packaging with a host-service
  design, and additional projection backends where evidence justifies them.

## v0.1 success criteria

On a real Steam CP77 install under Proton:

1. `lgmd` auto-starts on demand; GUI and CLI both connect over UDS.
2. Manual archive import detects every supported canonical CP77 layout and
   requests a destination mapping when a layout is ambiguous.
3. Install from Nexus with visible progress through the free-user `nxm://`
   browser-handoff flow, and recognise manually downloaded Nexus archives by
   hash. Premium direct download is not a v0.1 requirement.
4. Enable → prepare → launch: a frozen FUSE generation appears over only
   the declared CP77 roots; Archive, REDmod, CET, RED4ext, TweakXL, and
   ArchiveXL mods load without mod files being written into the underlying game
   or prefix directories.
5. Once session users exit, normal deactivate/unmount reveals the underlying
   tree byte-for-byte unchanged by LGMod; external drift is reported separately.
   Declared persistent settings survive a second session. REDmod/generated
   output is captured outside the tree and reused only for a matching build
   identity; disabling an input removes its stale generated effects.
   Undeclared or compromised-session writes are quarantined and reported.
   Settings also survive an unrelated mod addition; disabling their owner hides
   them without deleting retained state. Failed framework sessions must not be
   reported as successful modded launches or silently promote new settings.
6. Two conflicting mods are detected and resolvable in the UI.
7. Normal shutdown leaves no active LGMod mounts and never changes the
   underlying projected roots through LGMod writes. Ordinary game/Proton state
   outside declared roots follows the game's normal behavior. After forced
   `lgmfs` or `lgmd` termination, startup
   recovery correctly distinguishes and recovers live or disconnected LGMod
   mounts while leaving unrelated mounts alone and reporting external drift
   separately.
8. The Steam/Proton launch path sees the projection reliably and tracks the
   actual game lifetime with Steam already running and after daemon restart.
   Submission-command or intermediate launcher exit cannot cause premature
   unmount. Recorded cold and warm launch/load benchmarks remain within the
   performance budget accepted at
   M0a, with no correctness regressions in executable or mmap access.
9. All CI gates (fmt, clippy, tests, dependency policy, proto compatibility,
   and builds) are green; README covers FUSE prerequisites, recovery,
   installation, and launching the first mod.
10. Concurrent activation/build/launch requests cannot stack overlapping
    mounts. Missing mod directories are projected through approved existing
    ancestors without creating underlying mountpoints.
11. Changed baselines reject old generation replay. An external update during
    setup or play blocks launches and output promotion until safe unmount and
    reconciliation/repair complete; observed inventory is never presented as
    proof of a pristine installation.

## Non-goals (for now)

- Multiplayer/anticheat-protected games.
- Mod authoring tools.
- Windows/macOS builds.
- Overwriting/deep integration with other managers' installs (Vortex/MO2
  imports are a maybe-later).

## Risks & mitigations

| Risk | Mitigation |
|------|------------|
| FUSE semantics or overhead break CP77/mod frameworks | Make M0a a hard feasibility gate covering real CP77 frameworks, executable/mmap behavior, and recorded launch/load benchmarks before broader product work |
| Proton and game-install path confusion | Use typed install/prefix/AppData roots and test discovery plus Windows-tool execution in M0a |
| `lgmfs` or daemon crashes during play | Pin immutable generations, keep the base tree untouched, supervise the worker, and recover a possible disconnected mount by reconciling durable session state against its validated mount identity |
| Wrong mount is unmounted during recovery | Give every worker a unique token/fsname and require token + root + session agreement with mountinfo; fail closed on ambiguity |
| Game writes or REDmod outputs pollute the base/store | Declare per-root policies, capture writes and whiteouts in a separate output layer, keep store objects immutable, and report undeclared output |
| Steam updates/verifies while a projection is mounted | Recheck before launch; detected races block launches and promotion, quarantine output, wait for writers, unmount safely, and require reconciliation/repair before a new baseline |
| Historical generation references changed game bytes | Bind replay to a matching observed baseline; retain manifests for provenance but reject historical replay when original bytes are unavailable |
| Steam submission or intermediate launcher exits before the game | Require a session-token handshake and independent lifetime monitor; ambiguous status holds recovery instead of triggering unmount |
| Persistent state or generated output outlives its owner/inputs | Scope state and whiteouts to compatible owners; require exact build identities and atomic artifact publication |
| Concurrent sessions or absent mod mountpoints | Reserve installations and overlapping roots; project missing directories through approved existing ancestors or reject the layout |
| WebKitGTK quirks across distros (Nvidia/DMABUF) | Ship `WEBKIT_DISABLE_DMABUF_RENDERER=1` fallback; prioritize Flatpak later |
| Nexus API/auth/download-tier changes | Assume legacy (v1) and Experimental (v3) endpoints can change; isolate the client with per-endpoint contract tests, test the free `nxm://` flow (Premium once an account is available), obey rate-limit headers, and never persist signed download URLs |
| Game or Steam library disappears | Enter `Missing`/`NeedsReattach`; retain journals; never recreate or mutate the absent root |
| FUSE view hidden by launcher container | Mount before launch and test native Steam plus Pressure Vessel in M0a; treat Flatpak Steam as unsupported until its host-service path is implemented |
| FUSE unavailable or incompatible on a user system | Detect `/dev/fuse`, permissions, kernel support, and namespace visibility before activation; fail with a precise prerequisite report. Add materializer backends after v0.1 without changing generation resolution |
| Projection implementation grows game rules | Keep conflict/load-order/write-policy decisions in `lgm-core`/`GameIntegration`; `lgmfs` only serves a frozen path map and captures writes |

## Open questions

- CLI name: `lgm` vs `lgmod` (binary) — decide at M1.
- Desktop notifications for long installs — v0.1 or later?
- Daemon activation default: portable race-safe launcher vs systemd user socket
  when both are available — decide during M0b using the M0a lifecycle evidence.

Resolved: profiles land in v0.2 (schema is profile-ready from v0.1); Tauri
updater deferred to v0.2; migration tooling follows the selected database layer
and is embedded into `lgmd` rather than hand-rolled.
