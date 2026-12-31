# Java runtimes

LGMod finds the Java installed on the system and can download Temurin runtimes
of its own. Instances LGMod [launches itself](direct-launch.md) run on them, and
a missing runtime is downloaded as part of the launch. Prism selects Java for
the instances it launches.

## Which version

Mojang's version metadata declares a major version in `javaVersion.majorVersion`.
LGMod matches it exactly, because a newer Java breaks older loaders. There are
two exceptions:

- 1.17 and 1.17.1 declare Java 16, which has no maintained runtime. LGMod uses 17.
  This was not tested with the game.
- Versions without a declaration (1.6.x) use Java 8.

Before the metadata has been fetched, the version number decides: Java 8 up to
1.16.5, 17 up to 1.20.4, 21 for later 1.x releases and 25 from 26.1. Snapshots
have no such default.

## Selection order

1. The instance's own Java override. A different version or a headless build
   gives a warning. A path that is missing, does not run or has another
   architecture is an error; LGMod does not quietly use something else.
2. The newest managed runtime of the required version.
3. The newest system runtime of the required version. Headless builds come last,
   and are never selected for Java 8, whose games need the window libraries.
4. A download of the managed runtime.

## Finding system runtimes

LGMod looks in `/usr/lib/jvm`, `/usr/lib64/jvm`, `/usr/lib32/jvm`, `/usr/java`,
`/opt`, `/opt/java`, the SDKMAN, asdf, mise, Gradle and `~/.jdks` folders,
`JAVA_HOME` and `PATH`. The daemon has the environment it was started with, which
may lack what your shell sets.

It reads the `release` file next to a runtime and does not run anything. When
that file is missing, it runs `java -version` for at most five seconds, without
inherited Java options, and only if the executable is a Linux program. Scripts are
never run, unless you chose one as an override.

A runtime that other users could change is not used by itself: the executable and
every folder above it must belong to you or the administrator, and others must not
be able to write there. You can still choose it as an override.

## Managed runtimes

Downloads come from the Adoptium API and GitHub, over HTTPS, and only from
`api.adoptium.net`, `github.com` and `release-assets.githubusercontent.com`. The
archive must match the published size and SHA-256. It is unpacked under limits
on size and entries; paths or links that leave the runtime are rejected. The
new runtime must then answer `java -version` before one rename publishes it as
`$XDG_DATA_HOME/lgmod/minecraft/runtimes/<major>-<version>/`.

A download is a normal Operation and can be cancelled. If the daemon stops, the
operation is recorded as failed, the next start removes the partial files, and
the download can be started again. Older managed runtimes are not removed.

## Commands

```
lgm java list
lgm java install 21
lgm java resolve 1.20.1
lgm java resolve 1.20.1 --java /usr/lib/jvm/java-17-openjdk
```

The desktop app lists runtimes and offers downloads under Settings.
