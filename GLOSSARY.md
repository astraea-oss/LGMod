# LGMod

LGMod manages Linux game mods, staged game sessions, and Minecraft Prism instances behind a local daemon and desktop app.

## Language

**Game**:
A managed title in the user's library (such as Cyberpunk 2077 or Minecraft), identified by a canonical game ID.
_Avoid_: Title, app, profile (when referring to a whole game)

**Mod Library**:
The set of installed mods, versions, configurations, conflict choices, and source matches for a **Game**.
_Avoid_: Mod list, mod registry (in UI prose)

**Operation**:
A long-running, cancellable daemon task (such as archive import, batch import, source identification, or Nexus update check) that progresses through queued, running, and terminal states.
_Avoid_: Job, background task, worker run

**Session**:
A mounted or staged runtime activation of a **Game**'s **Mod Library**, tracking launch status and runtime outputs until deactivation or recovery.
_Avoid_: Run, activation, mount session

**Session Diagnostics**:
The structured summary of problems, alerts, policy version alignment, and seen-state derived from a **Session**'s saved report.
_Avoid_: Session log view, diagnostics drawer state

**Minecraft Workspace**:
The managed mod, configuration, dependency, and launch state for a single Prism Launcher **Minecraft Instance**.
_Avoid_: Prism view, instance panel

**Minecraft Instance**:
An individual Prism Launcher installation discovered by LGMod, either managed or external.
_Avoid_: Profile, pack
