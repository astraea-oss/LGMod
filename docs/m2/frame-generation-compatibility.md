# Cyberpunk frame-generation compatibility checkpoint — 2026-10-17

Status: **parked, accepted workaround; not a Minecraft blocker**.

The user accepted the current working setup and asked to stop repeated Cyberpunk
troubleshooting and continue Minecraft work. Do not launch games, repeat these
comparisons, change graphics/Proton settings, or rescan the game just to continue
development. Reopen this investigation only for new evidence or an explicit
request to restore frame generation.

## Evidence and limits

- With FSR3 frame generation enabled, a diagnostic run recorded an unhandled
  `0xC0000005` in `cyber_engine_tweaks.asi + 0xAC37` during exit. Session:
  `54f89814-789b-41ba-a260-ebf71a74bcc2`.
- With FSR3 off, Valve Proton 11.0 completed a healthy-looking run; all tracked
  frameworks initialized and no new crash report appeared. Session:
  `a5afd072-1f82-4a18-aea8-90a57746c334`. That run had no Proton debug log.
- GE-Proton11-9 with DLSS frame generation enabled recorded native `SIGSEGV` in
  `GameThread`. Its core fault mapped to Wine's `ntdll.so!save_context` at
  `+0x4A70A`, reading `0x2F0` through a null pointer. Session:
  `277b33c4-9528-4998-81b4-983e5405f1ba`. This may be a secondary fault; the
  original trigger is not established by that core alone.
- The latest diagnostic comparison on **GE-Proton11-9, FSR3 frame generation
  off, DLSS frame generation off** completed without a new core dump or an
  identified fatal exception in the retained Proton log. All tracked frameworks
  initialized; both projection workers exited normally; no denied writes were
  reported; cleanup completed and compatible settings were published. Session:
  `9b810b4c-b756-4feb-b6e2-56f0b4bb6ea9` (14:28–14:52 BST).
- Worker shutdown/cleanup succeeded in the failing comparisons too. There is no
  evidence here that projection-worker loss or a denied write caused these
  particular faults. The comparison supports a frame-generation interaction,
  not a universal proof that LGMod can never contribute to a crash. Diagnostic
  logging and other runtime differences also limit strict causality claims.

The accepted workaround is to leave both frame-generation implementations off,
with the user's chosen GE runtime and mod selection unchanged. Ordinary upscaling
is separate from frame generation. LGMod must not silently edit either setting.

## Upstream handoff, if revisited

The matching CET offset/main-menu exit signature has an
[existing upstream report](https://github.com/maximegmd/CyberEngineTweaks/issues/1061).
An [FSR/CET compatibility report](https://github.com/maximegmd/CyberEngineTweaks/issues/1047)
also describes exit failures with frame generation. These are supporting reports,
not proof of the underlying cause on this machine. No released fix was verified.

Keep the Windows CET fault and native GE/Wine fault as separate signatures.
Prepare a sanitized version/settings matrix, stack excerpt, and reproduction
steps before contacting the appropriate maintainers. Do not upload a minidump,
full log, save, credentials or machine paths without user review/approval. No
upstream message or issue has been posted as part of this checkpoint.

## Remaining LGMod work (deferred, non-blocking for read-only Minecraft work)

- A fatal Windows exception in the Proton log must override a successful
  intermediary wrapper. The original failing CET report was incorrectly labelled
  clean when the exact process exit was missed. Its unconfirmed CET health still
  prevented settings publication; do not generalize that protection to all cases.
- Replace the startup-only, short-context exception matcher with bounded,
  process/thread-correlated runtime/exit evidence. Add the captured signature as
  a sanitized fixture; do not require another game launch to develop the parser.
- Record runtime and graphics-setting observations per session, with provenance
  and timing. Reading current settings after a run is not proof of their state
  throughout that run.

This checkpoint accepts the local workaround and ends the troubleshooting loop.
It does not declare every CP77 release/performance gate complete or weaken
unknown-exit/settings-publication policy.
