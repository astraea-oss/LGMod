# Reliability checkpoint — 2026-10-13

## Verified gameplay evidence

- Session `4b03e461-8f99-4059-b4a6-d837f3529e7d`, policy 4: CET, RED4ext,
  ArchiveXL, TweakXL, Codeware, Mod Settings and redscript have positive startup
  evidence; zero failed filesystem operations and zero dropped events;
  cleanup is `unmounted`.
- CET layout is sealed as compatible settings; Native Settings UI's unused
  empty SQLite database remains disposable. TweakXL directory warnings are gone.
- The user subsequently confirmed CET layout persistence and Virtual Atelier
  behavior in-game. These are user observations, not inferred from process exit.
- A later session `17977dda-855b-49a6-ad8b-9cd6a7f29a66` again recorded
  policy 4, zero filesystem failures and regular unmount.

This validates the current loadout, not all mods, every staged selection, or
the complete M2 milestone.

## Recovery implementation

- Reconcile persisted state before accepting launch/activation RPCs.
- Interrupted `preparing` sessions become recoverable on daemon startup only;
  the periodic monitor never retires an activation still executing setup.
- If the projection is absent and Cyberpunk is stopped, mark the launch
  ambiguous, retain/quarantine output, release the matching reservation, and
  restore the generation to prepared state. The Play action becomes available
  again without a new baseline scan.
- An existing mount is never treated as absent, even with a foreign identity.
  Running games block retirement. Existing mount recovery still uses token/root
  verification and regular unmount; no forced/lazy unmount or game termination.
- Recovery errors remain in the last report. The UI distinguishes recovery,
  setup and cleanup from genuinely mounted mods and offers Recover session.

Fixtures cover database restart, missing mount, retained reservations, missing
runtime reservation, setup interruption, game-running guard, foreign mount
guard, repeated reconciliation, unchanged original bytes and output quarantine.
Real power-loss/reboot testing remains a user-controlled gate.

Validation: workspace tests, all three live production FUSE fixtures, frontend
TypeScript/production build, formatting and warnings-as-errors lint passed.
The daemon integration suite has 11 passing tests, including interrupted draining
with a pending launch. The rebuilt idle daemon was restarted; the user's
131-file prepared generation verified and retained settings remained compatible.
No real-game launch, loadout mutation, Steam configuration change or full base
content scan was performed for this checkpoint.

## Settings stability

An integration fixture seals a CET layout, restarts the SQLite-backed daemon
state, imports an unrelated archive, prepares a new generation using the same
baseline, and replays identical layout bytes under the new policy. Disabling
and re-enabling CET excludes/restores compatibility without deleting retained
state. This does not alter the user's enabled selection or launch the game.

## REDmod boundary

Historical preflight below predates installation of the DLC and the subsequent
two-phase implementation. The executable is now present. See
[the REDmod implementation/test checkpoint](redmod.md) for current behavior;
real tool/mod acceptance is still pending.

The local `tools/redmod/bin/redMod.exe` is absent. CDPR documents that the
[free REDmod DLC supplies this tool](https://www.cyberpunk.net/en/modding-support).
`lgm redmod-status` performs read-only discovery, rejects symlinked tool paths,
and explicitly distinguishes tool installation from deployment support.
Enabled REDmod inputs are blocked during preparation and generation verification
until the two-phase integration exists. Existing archive/framework mods are
unaffected. No DLC, tool, Steam setting or prefix change is performed automatically.

Not implemented: invoking the selected Proton/Steam runtime for a REDmod build,
build-scoped output policy, durable build identity/order/config binding, artifact
validation/publication/invalidation, reservation-preserving transition to gameplay,
and real REDmod mod acceptance. Installing the tool is a prerequisite for tool
output/exit-behavior verification, not evidence that these features are complete.

## Next user-controlled gates

1. Use the working loadout and exit normally; check saved CET layout.
2. With the game closed, disable one independent mod (not a required dependency),
   prepare using the cached baseline, play and confirm layout persistence; restore
   the original selection afterwards. Fixture coverage is already green.
3. A reboot test is optional: keep a bare activation, reboot only when convenient,
   reopen LGMod and confirm recovery restores Play with retained output. Do not
   deliberately interrupt the PC while the game or unrelated work is running.
4. Install the free REDmod DLC through Steam before real REDmod integration
   testing. The current loadout does not require it.
