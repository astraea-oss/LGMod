# Native instances and runtime settings

## Storage

A Native Instance is one owner-only folder:

```text
$XDG_DATA_HOME/lgmod/minecraft/instances/<id>/
  instance.json                              manifest, replaced atomically
  minecraft/{mods,resourcepacks,shaderpacks} created with the instance
```

- The id is a slug of the first name plus eight random hex digits. It never
  changes and is never reissued while a saved workspace still uses it.
- The manifest repeats the id. A folder copied or renamed by hand is listed as
  needing review instead of sharing another instance's identity.
- Creation happens in a hidden staging folder that is renamed into place. The
  next creation removes leftovers of an interrupted one.
- [Adopting](external-instances.md) and [importing a modpack](modpacks.md) fill
  such a staging folder first. The daemon removes leftovers when it starts.
- Deleting moves the whole folder to the system Trash. The workspace row stays,
  so restoring the folder restores the loadout.

## Runtime settings

Java path, minimum and maximum memory, JVM arguments and window size apply to
every origin. Unset means automatic. Native instances keep them in
`instance.json`; Prism and CurseForge instances keep them in LGMod's workspace
document, and their launcher files are never written.

LGMod's settings take effect with [direct launches](direct-launch.md). Where they
leave something open, the settings of the
[instance's own launcher](external-instances.md) apply. Launches through Prism use
Prism's settings only.

`-Xms`/`-Xmx`, class path, `-jar`, module and `@file` arguments are refused,
because memory has its own settings and the launch supplies the rest.

## Command line

```bash
lgm instances versions
lgm instances create "My pack" --minecraft-version 1.21.1 --loader fabric --loader-version 0.16.0
lgm instances edit minecraft:<id> --name "Renamed"
lgm instances settings prism:<folder> --max-memory 4096 --jvm-arg -XX:+UseG1GC --resolution 1280x720
lgm instances delete minecraft:<id> --yes
```

`scripts/tests/minecraft-instances-smoke.py` checks these commands against a
debug build, using only temporary folders.
