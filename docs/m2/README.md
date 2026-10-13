# M2 gameplay and activation smoke tests

The desktop now offers **Play modded** through native Steam/Proton, alongside
read-only **Activate mods** for inspection. Real gameplay verification is still
required; passing fixture tests does not establish that every framework works.

The initial framework failures were resolved for the tested loadout. Current
reports confirm framework startup, no failed filesystem operations, and clean
unmount. The user confirmed CET persistence and Virtual Atelier gameplay.
See [the reliability checkpoint](reliability-2026-10-13.md) for evidence and
remaining gates; broader M2 and REDmod support are not complete.

The [second-test preparation checkpoint](retest-2026-10-10.md) records the
app-specific runtime repair and rollback backup, imported Codeware, policy v2
cache/state rules, and improved compiler/Proton evidence. Real-game success
remains a user-controlled gate.

## Gameplay test

1. Close Cyberpunk and start LGMod with `./scripts/dev-desktop`.
2. In Steam → Cyberpunk → Properties → Launch Options, paste the exact wrapper
   line displayed by LGMod. Preserve any existing game arguments after
   `%command%`. Confirm the setup checkbox in LGMod. No Steam configuration is
   edited automatically. Flatpak Steam is not supported by this launch path.
3. Prepare the loadout if needed, then select **Play modded** (not Activate).
4. Confirm the session moves from waiting to game running, and check that CET
   and your mods load. The wrapper supplies native `version` and `winmm` DLL
   overrides while preserving other existing override entries.
5. Change a CET setting, then exit the game normally. LGMod should unmount and
   remove the active-session card automatically. Launcher exit alone does not
   trigger unmounting.
6. Play the same unchanged generation again and check that the setting persists.
7. After exiting, `target/debug/lgm verify` should pass. Full base-game drift
   verification remains a separate, expensive check.

Normal preparation and launch checks reuse the recorded baseline hashes for
the same Steam build, path, directory inode and filesystem ID. Device numbers
alone are not durable identifiers across reboots/remounts. Older manifests are
enrolled after a path/type/size/mode metadata comparison, without rereading game
payloads or claiming content verification. That enrollment permits the known
`bin/x64/CrashInfo.json` and `vkd3d-proton.cache[.write]` runtime files without
silently accepting other added payloads. A full baseline check still hashes
the game and can detect same-size changes; routine plan verification checks the
generation and selected mod payloads, not all base-game bytes.

Gameplay now uses a frozen, versioned owner policy shared by enforcement,
sealing, and replay. RED4ext `config.ini` and reviewed CET configuration files
support captured creation and atomic saves; logs and compiler output remain
private disposable output. DLLs, ASIs, scripts and fonts remain immutable.
Uniquely owned CET mod directories support JSON/INI/TOML state. Database/WAL
state and directory renames are not implicitly authorized; these need separate
integration review. Unexpected writes are denied and recorded, never granted
automatically.

Compatible settings and deletion whiteouts can survive an unrelated loadout
change. Disabled/incompatible owners are excluded without deleting prior output.
Failed or unconfirmed framework initialization quarantines output rather than
publishing settings. The UI exposes retained settings and an explicit **Use
defaults** action; schema migrations are not yet provided.

After exit, the last-session report remains visible, separating process and
projection evidence from framework initialization. It includes bounded log
excerpts and filesystem failures. **Diagnostic logging for next launch** enables
opt-in Proton logging; its post-exit retained startup/tail payload is capped at 8 MiB (the live
log can grow). Review the export preview before sharing. No runtime installation
or Proton-prefix modification is performed automatically.

For the next reliability retest, use the instructions in the
[checkpoint](reliability-2026-10-13.md). Do not run another full baseline scan
or Prepare again for an unchanged prepared loadout.

A missing wrapper, lost monitor heartbeat, changed mount identity, or changed
Steam build/location holds the session in recovery. Close the game before
selecting Deactivate. LGMod never uses lazy unmount to hide uncertainty.

## Read-only inspection test

1. Close Cyberpunk 2077 if it is running.
2. Start LGMod with `./scripts/dev-desktop`.
3. Prepare the current loadout if the plan is stale.
4. Select **Activate mods**. LGMod should report **Mod projection active** and
   show the exact mount root and worker process.
5. While active, verify at least one known mod file appears below the displayed
   mount root. The current eight-mod loadout should include files below
   `archive/pc/mod`, `bin/x64`, `r6`, and `red4ext`.
6. Select **Deactivate**. The active-session card must disappear and the
   projected files must no longer be visible in the Cyberpunk directory.
7. Run `target/debug/lgm verify` to confirm the prepared generation and stored
   payloads still pass their integrity checks.

The CLI mirrors the same lifecycle:

```sh
target/debug/lgm activate
target/debug/lgm session
target/debug/lgm deactivate
```

Activation refuses to stack over any existing mount, refuses a second live
session for the same game, and refuses to run while Cyberpunk is already
running. The daemon records the session before starting `lgmfs`. Deactivation
checks the FUSE source token before invoking `fusermount3 -u`; an uncertain or
busy mount remains in `recovery_required` instead of being lazily detached.

The production worker now owns its filesystem and launch-monitor code; it no
longer depends on the M0a spike. Workspace tests, lint, frontend build, and the
production live-FUSE fixture cover local behavior. The actual Steam/Proton
gameplay checklist above has not yet been verified.
