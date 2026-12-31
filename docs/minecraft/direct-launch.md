# Direct launch

LGMod starts Minecraft Instances without another launcher: its own, and those of
[Prism and CurseForge](external-instances.md) in place. It
downloads the game from Mojang, mounts the loadout and runs `java`. Vanilla,
[Fabric, Quilt](fabric-quilt.md), [Forge and NeoForge](forge-neoforge.md)
instances work today. Those with a loader version that is not supported are
refused with a message.

A launch needs a signed-in [Minecraft Account](accounts.md) whose ownership was
verified. If Microsoft cannot be reached, LGMod asks whether to play offline. It
never decides that by itself.

```bash
lgm minecraft minecraft:<id> prepare
lgm minecraft minecraft:<id> launch               # the active account
lgm minecraft minecraft:<id> launch --account <account-id> --offline
```

Mojang publishes the Linux files for x86_64 only. On other computers a launch
stops with that reason before it downloads anything.

## What a launch does

1. Checks the account.
2. Downloads what is missing, as a cancellable Operation: version metadata, the
   [Java Runtime](java.md), the client, libraries and assets.
3. Freezes the loadout, reserves the files and starts the session worker
   (`lgmfs`), which mounts the loadout, starts Java and waits for it.

The worker is a process of its own. The game and its session continue when the
daemon stops or restarts. When the game ends, the worker unmounts, releases the
reservations and records the exit code, or the signal that ended the game.

If only the worker dies, the game keeps running, but its mods can no longer be
read. The session then needs recovery, which waits until the game is closed. The
exit code is not known in that case, and the log ends where the worker died.

## Shared files

`$XDG_DATA_HOME/lgmod/minecraft/` holds one copy of every file for all instances:

- `libraries/`: Maven layout. The client is
  `libraries/com/mojang/minecraft/<version>/<version>.jar`.
- `assets/`: `indexes/`, `objects/` and `log_configs/`. Versions up to 1.7.2
  also get the named copies they expect, those before 1.6 in the game folder.
- `meta/`: version metadata, and what mod loaders publish.
- `runtimes/`: Java.

Each file is checked against its published SHA-1 (and size) before a rename puts
it there. Metadata without a SHA-1 is covered by Maven's `.sha1` file or, when
there is none, by an HTTPS download from an official host whose own hash is then
remembered. Later launches check the SHA-1 again and replace a damaged file. For
assets, thousands of sounds and pictures, they compare the size only.

Without a connection, saved version metadata is used only when it is still exactly
what was verified when it was downloaded.

## Java arguments

Mojang's suggested JVM options apply unless the instance has its own JVM
arguments. Then come memory, logging, the version's and the loader's arguments,
and last the instance's own, which therefore win.

Arguments that make Java write reports elsewhere are refused, and left out with a
note when they come from Prism: `-XX:ErrorFile`, heap dumps, flight recordings,
`-Xloggc` and `-Xlog` with a file, compilation logs, performance data, and options
that read more options from a file. Such files can contain the account's token.
LGMod turns Java's performance data off (`-XX:-UsePerfData`), because Java keeps
its command line in it, in `/tmp`. Tools like `jps` therefore do not list the game.

## The access token

The game needs the account's access token as an argument. LGMod itself never
writes it to disk: not to the session plan, the database, an environment variable
or its own log of the game.

- The daemon passes it to the worker through a pipe.
- Java 9 and later read all arguments from an anonymous file in memory.
- **Java 8 (Minecraft up to 1.16.5) cannot do that.** The token is then part of
  the command line, as with other launchers. Other users of the computer can
  read it there while the game runs, unless `/proc` is mounted with `hidepid`.
- The worker replaces the token in everything the game prints, before saving it.

**The game and Java can write it to disk themselves**, in the instance's `logs/`,
`crash-reports/` and `hs_err_pid*.log`. Minecraft 26.3 does when Realms refuses
the token. LGMod limits that in two ways:

1. Mojang's log configuration is replaced by the same one with a filter that
   leaves out credentials it recognises by their form or place. Loaders with a
   configuration of their own, and one LGMod does not know, are not filtered.
2. When the game has ended, the worker removes the token from every log and report
   written since the session began, also from logs packed as `.log.gz`. Until then,
   what got past the filter is on disk. A file that a Java process still has open
   is never rewritten.

Java is recognised by its name or by the virtual machine it has loaded. LGMod only
changes files in the folder that the session began with, and follows no links.

What could not be checked is named in the session's result: files behind a link,
damaged or unreadable ones, those over 4 GB of text, and those Java still has open.
Recovering an interrupted session also names those that are gone by then. Core
dumps and files that mods write elsewhere are not checked.

If the worker died first, the token died with it. Once the game has ended too, the
daemon checks the same files, at its start and every 20 seconds, and removes
credentials by where they stand, such as after `--accessToken`. Only unmounting
waits for the user to recover the session. LGMod also removes credentials it
recognises whenever it shows a report.

## Game log and crash reports

The **Output** tab follows the game log, shows how the game ended and lists its
crash reports (`crash-reports/` and the JVM's `hs_err_pid*.log`). The log is in
the session's folder, in at most two parts of 8 MiB each, so a very long log
loses its beginning. Sessions that another launcher started have no log here.

## Checking with the real game

`live_demo` in `crates/lgmd/src/minecraft_launch_tests.rs` starts Mojang's demo,
which needs no account. It is compiled into tests only and must be asked for.
Run it on a private X display (such as Xvfb), never on the desktop.

Checked this way with software rendering: 1.12.2 (Java 8) and 1.21.1 (Java 21)
reached their menus, 26.3 (Java 25) its loading screen.

With loaders, these reached a menu or the welcome screen: Fabric 0.20.1 and Quilt
0.30.2 on 1.21.1, each with Fabric API, Mod Menu and Placeholder API; Fabric
0.20.1 without mods on 26.3; Forge on 1.13.2 (Java 8), 1.21.1, and 1.20.1 with
Just Enough Items; NeoForge on 1.21.1 with Jade. Forge on 1.16.5 (Java 8) and
NeoForge on 26.3 were stopped at their loading screens.

`LGMOD_LIVE_EXTERNAL=prism` or `=curseforge` plays a fixture of that launcher's
instances in place. Checked with Prism (Fabric on 1.21.1,
Fabric API in the instance and Placeholder API added by LGMod) and CurseForge
(26.3 without a loader): both reached the welcome screen, and the launcher's
metadata and the instance's own mods stayed unchanged.

`LGMOD_LIVE_MODPACK=<file>` imports a modpack first and starts the instance made
from it. Fabulously Optimized 6.5.0 (`.mrpack`, Fabric on 1.21.1) reached the demo
title screen this way.

Forge up to 1.12.2 refuses demo mode ("DEMO MODE DETECTED") once the game's
window is open, so its title screen cannot be checked without an account. It also
drops `--demo` without a word when that is the last argument, and then starts the
ordinary game: always look for "Play Demo World".
