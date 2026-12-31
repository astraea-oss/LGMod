# Fabric and Quilt

Native instances with Fabric or Quilt start [directly](direct-launch.md). LGMod
only contacts the loaders' own servers and Mojang's:

- Versions and profiles: `meta.fabricmc.net`, `meta.quiltmc.org`.
- Libraries: `maven.fabricmc.net`, `maven.quiltmc.org`.

## Version lists

The loader picker lists what the loader publishes for the chosen Minecraft
version, newest first. Versions with a stage in their name, such as
`0.31.0-beta.9`, are marked as beta. Fabric calls only its newest version
stable, which says nothing about the older ones, so LGMod ignores that mark.

A list is saved in `minecraft/meta/<loader>/<Minecraft version>/` and asked for
again after 30 minutes. When the server cannot be reached, an older list is
used. An empty list means the loader does not support this Minecraft version.

## Launching

The loader's profile says which libraries it needs and which class starts the
game. It is checked before it is saved, and asked for again after a day; without
a connection the saved one is used. LGMod merges it onto Mojang's version:

- The loader's main class replaces Minecraft's.
- Its libraries come first on the class path. Where both name the same library,
  only the loader's version is used.
- Its arguments follow Minecraft's.

Fabric publishes the hash of some libraries in its profile, and Quilt of none.
The others are checked against the `.sha1` file beside them in the repository.
That file comes from the same server, so it reveals damage, not a compromised
server.

## Mods

Quilt also runs most Fabric mods and provides its own version of Fabric Loader.
LGMod does not know that version before the game starts, so a mod that requires
Fabric Loader gets a warning to review on Quilt.
