# M1 import smoke test

1. Start LGMod with `./scripts/dev-desktop`.
2. Confirm Cyberpunk 2077 is marked **Detected**.
3. Select **Add a mod** and choose a trusted `.zip`, `.7z` or `.rar` mod archive.
4. Review every recognized source and destination in the preview. Unrecognized
   documentation is ignored and reported.
5. Select **Import mod**. Extraction reports byte progress and can be cancelled.
   The operation continues in `lgmd` if the window closes; reopening LGMod
   reconnects to it. On success, the mod should appear below the game card and
   the installed/enabled counters should increase.
6. Toggle the mod off and on. Refresh the library and confirm the state is
   retained. Disabling a mod only changes LGMod's desired state; it does not
   delete the imported payload.
7. If two enabled mods provide the same normalized destination, the **Load
   order** section appears. Choose the provider that should win and refresh to
   confirm the choice is retained. The later-imported provider wins by default.
8. Select **Prepare mods**. On its first run LGMod inventories and hashes the
   complete game installation, so this can take several minutes. A successful
   run records an observed (not Steam-verified) baseline and freezes an
   immutable generation containing the enabled conflict winners. Changing a
   switch, winner, or imported mod marks that generation stale until it is
   prepared again. Re-preparing against the same Steam build, installation
   path, and root identity reuses the observed baseline and only rebuilds the
   small projection manifest; it does not rehash the game. A new game build or
   path triggers a fresh inventory. First-time inventory runs as a durable
   operation with byte progress. It can be cancelled, and reopening the desktop
   reconnects to an operation that is still running in the daemon. A daemon
   interruption records the operation as failed instead of leaving a permanent
   in-progress lock.
9. Select **Verify plan** after preparation. Verification is the activation
   safety gate: it checks the exact manifest hash and schema, database entries,
   baseline/root binding, current Steam build/path, and every selected payload
   size and SHA-256 without repeating the complete game baseline scan.

Select any installed mod's name to inspect its complete mapped-file manifest
and local integrity hashes. New imports also retain the original archive path,
filename, size, and import time as provenance; imports created by older builds
are explicitly labelled **Legacy import**. The details view can rename or
remove the registry entry. Removal is soft: it immediately leaves the active
loadout and invalidates the prepared generation, while cached payloads remain
available for recovery and later garbage collection.

The current importer recognizes wrapped or root-level files beneath these
Cyberpunk layouts:

- `archive/pc/mod/`
- `bin/x64/plugins/` (including CET `.asi`, DLLs, scripts, and resources)
- CET/loader bootstrap files directly under `bin/x64/`, including
  `global.ini`, `version.dll`, `winmm.dll`, `dinput8.dll`, `d3d11.dll`, and
  `dxgi.dll`
- `red4ext/` (framework files and plugins)
- `engine/config/`
- `engine/tools/` (redscript compiler/runtime support)
- `r6/scripts/`
- `r6/tweaks/`
- `r6/config/` (including framework `.toml`, JSON, XML, and input/config data)
- `mods/` (REDmod)

Standalone REDmod packages containing `<name>/info.json` and a `scripts/`,
`archives/` or `tweaks/` payload are mapped beneath `mods/<name>/` automatically.
RAR entries are streamed into the same private staging store with path, type,
size and archive-hash checks; archive links and special files are not restored.

Imports are extracted into `~/.local/share/lgmod/store`, and the original
archive is cached by SHA-256 under `~/.local/share/lgmod/archives`. This stage
does not project or copy files into the Cyberpunk directory. A successful
import therefore registers content but does not yet affect the game.

For a terminal-only check, use:

```sh
cargo build -p lgmd -p lgm
target/debug/lgm preview /path/to/mod.zip
target/debug/lgm import /path/to/mod.zip --name "My Mod"
target/debug/lgm mods
target/debug/lgm info MOD_ID
target/debug/lgm rename MOD_ID "Better name"
target/debug/lgm remove MOD_ID
target/debug/lgm disable MOD_ID
target/debug/lgm enable MOD_ID
target/debug/lgm conflicts
target/debug/lgm winner 'archive/pc/mod/example.archive' MOD_ID
target/debug/lgm prepare
target/debug/lgm verify
target/debug/lgm operation OPERATION_ID
target/debug/lgm cancel OPERATION_ID
```
