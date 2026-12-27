# LGMod

LGMod manages Linux game mods, staged game sessions, and Minecraft instances behind a local daemon and desktop app.

## Language

**Game**:
A managed title in the user's library (such as Cyberpunk 2077 or Minecraft), identified by a canonical game ID.
_Avoid_: Title, app, profile (when referring to a whole game)

**Mod Library**:
The set of installed mods, versions, configurations, conflict choices, and source matches for a **Game**.
_Avoid_: Mod list, mod registry (in UI prose)

**Operation**:
A long-running, cancellable daemon task (such as archive import, batch import, source identification, Nexus update check, or Java download), owned by a **Game**, a **Minecraft Instance** or LGMod itself, that progresses through queued, running, and terminal states.
_Avoid_: Job, background task, worker run

**Session**:
A mounted or staged runtime activation of a **Game**'s **Mod Library**, tracking launch status and runtime outputs until deactivation or recovery.
_Avoid_: Run, activation, mount session

**Session Diagnostics**:
The structured summary of problems, alerts, policy version alignment, and seen-state derived from a **Session**'s saved report.
_Avoid_: Session log view, diagnostics drawer state

**Minecraft Workspace**:
The managed mod, configuration, dependency, and launch state for a single **Minecraft Instance**, whichever origin it has.
_Avoid_: Prism view, instance panel

**Minecraft Instance**:
An individual Minecraft installation with its own version, loader and game directory, identified by a canonical game ID whose namespace states its **Origin**.
_Avoid_: Profile, pack

**Origin**:
Who owns a **Minecraft Instance**'s files and metadata: native (`minecraft:`), Prism (`prism:`) or CurseForge (`curseforge:`). It determines what LGMod may do with the instance.
_Avoid_: Source (that is where a mod came from), platform

**Native Instance**:
A **Minecraft Instance** created and stored by LGMod, which may edit its metadata.
_Avoid_: Managed instance, native Prism instance

**External Instance**:
A **Minecraft Instance** owned by Prism or CurseForge. LGMod uses it in place and never changes its launcher metadata.
_Avoid_: Unmanaged instance, external profile

**Adopt**:
To make an **External Instance** a **Native Instance**, by copying or moving its files together with LGMod's own choices for it.
_Avoid_: Import (that is for modpacks and mods), migrate, convert

**Modpack**:
A Modrinth `.mrpack` or CurseForge `.zip` file from which LGMod creates a **Native Instance**.
_Avoid_: Pack (also resource and shader packs), profile

**Manual Download**:
A file of an imported **Modpack** that LGMod may not or cannot fetch, so the user downloads it and hands it over. It is unverified when the modpack gives no hash for it.
_Avoid_: Missing dependency

**Runtime Settings**:
LGMod's own Java, memory, JVM argument and window choices for one **Minecraft Instance**, whatever its origin. Unset values are chosen automatically.
_Avoid_: Launch options, overrides (without saying whose)

**Minecraft Account**:
A Microsoft account signed in to LGMod whose ownership of Minecraft: Java Edition was verified online. One is active; launches use it unless told otherwise.
_Avoid_: User, login, profile (Mojang's word for the player's name and UUID)

**Java Runtime**:
An installed Java that can run Minecraft. It is either managed (downloaded and owned by LGMod) or a system runtime, which LGMod only reads.
_Avoid_: JVM, JDK, JRE (in UI prose)
