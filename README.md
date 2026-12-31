# LGMod

A Linux-first game modding app: "beam mods into your games"

The M0a filesystem feasibility checks pass locally, and the M0b production
skeleton now includes the `lgmd` daemon, `lgm` CLI, SQLite state store, gRPC over
a private Unix socket, and a Tauri/React desktop app.

## Run the desktop app

From the repository root:

```sh
./scripts/rebuild-testing   # first build, or explicitly rebuild after changes
./scripts/launch-testing    # start the existing build; no compilation
```

The testing launcher opens the built app directly, without Cargo, Node or Vite.
It reports missing binaries rather than automatically rebuilding. The rebuild
command installs frontend dependencies if needed and builds the embedded UI and
all helpers together; it does not restart the app, daemon or game. Reopen LGMod
after rebuilding. An incompatible running daemon still requires an idle service
restart; never stop it during a game session or operation.

Cargo never deletes stale build artifacts. When `target/` exceeds
`LGMOD_TARGET_MAX_GB` (default 40; `0` disables), the rebuild command clears the
dev build cache before building. Previous testing binaries are restored if the
rebuild fails; successful builds always replace them. Cleanup skips anything
running from `target/debug`. Mod data, archives and projections live in
`~/.local/share/lgmod` and are never touched.

For coding with live frontend reload and Rust watchers, use
`./scripts/dev-desktop` explicitly. That development mode intentionally builds
and starts Vite; it is no longer used by the desktop launcher.

7z/RAR decoding uses system libarchive (including its development headers when
building): `libarchive` on Arch, or `libarchive-dev` on Debian/Ubuntu. No external
`unrar` command is needed.

Packaged Linux builds and installation instructions: [docs/packaging.md](docs/packaging.md).
Performance gates and measurements: [docs/performance.md](docs/performance.md).

For full workspace checks, build the embedded frontend first:

```sh
npm ci --prefix apps/desktop
npm run build --prefix apps/desktop
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
```

Live FUSE/recovery fixtures additionally run through `./scripts/m2-redmod-check`
and `cargo test --locked -p lgmfs -- --ignored`; these use disposable game trees,
not your installed game. CI runs those checks and uploads Linux testing builds.

The Library now performs real Steam discovery. Select **Add a mod** to inspect
and import a `.zip`, `.7z` or `.rar` Cyberpunk mod: LGMod shows the mapped destinations
before importing, then stores the payload under its private data directory. It
does not copy imported files into the game installation. Imported mods can be
enabled or disabled from the Library, and overlapping destinations expose an
explicit persisted winner choice. Imports are durable daemon operations with
byte progress, cancellation, reconnect support, and recorded source provenance.

**Prepare mods** performs a complete local integrity inventory on first use,
then writes an immutable, build-bound projection manifest. This can read the
entire game installation and does not claim that the observed files are
pristine Steam originals.

See [`docs/m0a/README.md`](docs/m0a/README.md) for the FUSE feasibility checks
and their real-game evidence boundary. The remaining milestones are tracked in
[`PLAN.md`](PLAN.md).

The current M1 smoke test and supported archive layouts are documented in
[`docs/m1/README.md`](docs/m1/README.md).

Active next-game work is [Minecraft](docs/minecraft/README.md), through native
Prism or [started by LGMod itself](docs/minecraft/direct-launch.md), with
[adoption of existing instances](docs/minecraft/external-instances.md) and
[modpack imports](docs/minecraft/modpacks.md).
`target/debug/lgm prism-instances` performs read-only instance discovery. The
Minecraft branch adds a real desktop instance hub plus namespaced registry
ownership, four-loader jar/dependency inventory, local mod/pack imports, saved
loadouts and native Prism launch/recovery (API/schema 17). Existing Steam data is
backed up and migrated transactionally without rescanning game files. Minecraft
payloads are projected over existing mod/pack directories; worlds and settings
remain normal writable instance state. `lgm minecraft <folder-id>` exposes the
same workspace from the CLI. See the integration guide before upgrading or
restoring an older registry. Cyberpunk frame-generation exit
troubleshooting is [parked with an accepted workaround](docs/m2/frame-generation-compatibility.md).

M2 gameplay and read-only activation/deactivation tests are documented in
[`docs/m2/README.md`](docs/m2/README.md).
The tested nine-mod loadout now has positive startup evidence for CET, RED4ext,
ArchiveXL, TweakXL, Codeware, Mod Settings and redscript, zero reported filesystem
failures, and clean unmount. The user confirmed CET layout persistence across
launches and working Virtual Atelier in-game. This validates that loadout, not
every mod or a complete M2 release. See the
[reliability checkpoint](docs/m2/reliability-2026-10-13.md) and
[M2 usability plan](docs/m2/usability-plan.md) for remaining gates.

Interrupted sessions with no projection and no running game are recovered
automatically; uncertain output is retained without publishing settings.
Existing/foreign mounts and running games still require identity-safe recovery.
Settings replay across daemon restart and unrelated loadout changes is covered
by isolated integration fixtures; the expanded real-game recovery test remains.

REDmod now has a two-phase build-to-gameplay path with private captured output,
runtime/input-bound artifact caching and retained deployment diagnostics.
Fixture verification, real InfiniteWeight deployment/cache reuse and its
user-confirmed zero-weight in-game effect pass. Deployment-only checks validate the
real Steam/Proton build and cleanup without starting the game:
`target/debug/lgm launch --deployment-only`.
`target/debug/lgm redmod-status` checks the DLC tool without executing it.
See [REDmod testing and boundaries](docs/m2/redmod.md). Ordinary archive/framework
mods continue using their existing launch path without deployment.
