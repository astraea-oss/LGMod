# Forge and NeoForge

Native instances with NeoForge, or with Forge for Minecraft 1.7.10 to 1.12.2 and
1.13 and later, start [directly](direct-launch.md). LGMod only contacts the
projects' own servers and Mojang's: `maven.minecraftforge.net`,
`files.minecraftforge.net` and `maven.neoforged.net`. Old Forge can also need
Maven Central (`repo1.maven.org`).

Forge asks not to automate its download, because the ads on its download page pay
for its development. LGMod does it anyway, and links to
[Forge's support page](https://www.patreon.com/LexManos/) where Forge is chosen.

## Version lists

The picker lists what is published for the chosen Minecraft version, newest
first. Lists are saved for 30 minutes; an older one is used when the server
cannot be reached. NeoForge does not say which Minecraft version its versions are
for, so LGMod reads that from the number: `21.1.231` is for 1.21.1 and
`26.1.2.4` for 26.1.2. The installer has the last word.

## The installer

Both projects may not share Minecraft's code. Their installers contain only the
differences and a list of steps that build the loader's Minecraft on this
computer. LGMod does what the installer's window would do, before the first
launch:

1. Downloads the installer and the libraries it names, checked like every other
   file.
2. Runs the client steps one after another, with the Java Runtime of the
   instance. Most installers need one to six; together they take from a few
   seconds to some minutes.
3. Checks the results. Where the installer publishes a SHA-1, it has to match.
   Many do not, and then the step has to succeed and each jar has to be readable.
   LGMod remembers the hash of what it got.
4. Moves everything into the shared library folder.

Later launches, also of other instances, compare the hashes and run nothing. If a
result was damaged, the installer runs again. A good file is never replaced,
because a running game may be using it.

The steps are programs by Forge, NeoForge and others. They run as the player,
like the mods themselves, not in a sandbox. LGMod gives them an empty folder to
work in, stops them when the launch is cancelled or after 15 minutes each, and
needs 512 MB of free space before it starts them. When one fails, the message has
its last lines, and up to 256 KB of the end of its output are beside the installer in
`minecraft/libraries/` as `<installer>.jar.log`.

Some steps save Mojang's names for the game's code. LGMod downloads that file
itself, with its hash. Forge for 1.21 and later also changes it, so there the
step downloads it on its own, from Mojang, and its result is checked.

## Launching

The main class and all arguments come from the installer's `version.json`, which
is merged onto Mojang's version. LGMod makes no assumption about how a loader
starts.

## Forge for 1.7.10 to 1.12.2

These versions change the game while it starts, through LaunchWrapper, and need
Java 8. LGMod selects it by itself; a Java chosen for the instance still wins,
and newer ones do not work.

LGMod only reads the installer, it runs nothing. Up to build 14.23.5.2847 the
installer has an older format: Forge's own jar is taken out of it, and the
libraries it names are downloaded. Their SHA-1 comes from the installer, else from
the repository, else from the first download. A library that one server lacks, or
has with other contents, is taken from the next: Forge's, Mojang's, Maven Central.
Builds from 14.23.5.2851 on use the newer format described above, without steps.

Forge 10.13.0.1208 and earlier for 1.7.10 stop with an error on Java 8. LGMod says
so before it starts the game.

How LGMod reads old mods is described in
[Legacy Forge inspection](legacy-forge.md).
