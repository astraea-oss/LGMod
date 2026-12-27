# Prism and CurseForge instances

LGMod uses instances of other launchers where they are. It can also adopt one,
which makes it a [native instance](native-instances.md).

## Playing in place

LGMod [starts the game itself](direct-launch.md), in the instance's own folder.
The other launcher does not have to run or even be installed, and its files are
never written. LGMod reads from them:

- the Minecraft and loader version,
- Java, memory, JVM arguments and window size, where the user set none in LGMod.

**Settings → Launcher** offers Prism for Prism's own instances. By default LGMod
starts them itself, and uses Prism only where it cannot: for an instance with
components that LGMod does not know, for example.

The Overview lists what differs from the instance's launcher. In particular,
LGMod never runs Prism's custom commands.

A loadout needs the folders `mods/`, `resourcepacks/` and `shaderpacks/` to mount
over. If one is missing, the session creates it empty and removes it afterwards,
unless something else is in it by then.

```bash
lgm minecraft prism:<folder> set_launcher --name prism   # or direct, or ""
lgm minecraft prism:<folder> prepare
lgm minecraft prism:<folder> launch
```

## Adopting

**More actions → Adopt into LGMod** copies the instance, or moves it. Worlds,
settings, mods and LGMod's own loadouts stay as they are. Prism's files are kept
in the new instance's `prism/` folder, for reference only.

- **Copy** leaves the original alone. On filesystems that can share file contents
  (Btrfs, XFS) it needs hardly any space.
- **Move** takes the instance away from its launcher. On one filesystem that is a
  rename. Otherwise the files are copied and compared, and the original goes to
  the system Trash only after that.

Sessions and their logs stay with the original identity. Prepare the loadout again
afterwards.

An adoption is refused while the instance is running or in use by another task,
while it needs review, and when a link inside it would point somewhere else after a move.

### What a crash can do

Every adoption has a journal in `minecraft/adoptions/`, and one step that decides
it: recording in the journal that the finished instance is in place. Before that, everything is
undone and the original is back in its place. After it, the rest is completed. A
crash leaves both to the next start of the daemon. The original is removed only
when the new instance is complete and on disk.

`crates/lgm-core/src/minecraft_adopt_tests.rs` kills a process at every step, also
during the undoing, on one filesystem and across two.

```bash
lgm instances adopt prism:<folder>
lgm instances adopt curseforge:<folder> --move --yes
```
