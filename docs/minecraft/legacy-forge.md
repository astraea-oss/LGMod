# Legacy Forge inspection

LGMod inspects pre-1.13 Forge JARs without executing Java. This supports
native instances ([how they start](forge-neoforge.md)) and existing Prism
instances; it does not convert a loose game folder into an instance or
certify that an old mod is compatible with a modern JVM.

- Reads both array-style `mcmod.info` and the `modList` object form. These are
  descriptive records, not proof of a loaded mod. Descriptions without a verified
  entry point remain review warnings.
- Reads class-level `@Mod` annotations from `net.minecraftforge.fml.common.Mod`
  and the older `cpw.mods.fml.common.Mod`. Identity and internal versions come
  from those annotations, with descriptive/manifest fallbacks. Missing or
  unresolved versions stay unknown rather than receiving an invented version.
- Honors `useMetadata` with `useDependencyInformation` for dependency selection.
  Otherwise, parses annotation declarations such as
  `required-after:library@[1.0,2.0)`. Ordering-only dependencies stay optional;
  server-only requirements do not block client preparation. Unknown syntax
  remains visible for review. Descriptive `mcversion` is not treated as an exact
  compatibility constraint; `acceptedMinecraftVersions` provides that constraint.
- Legacy Forge supplies FML/MCP identities, but their independent versions are
  unknown unless available from another verified source. Version-specific checks
  therefore remain reviewable rather than borrowing Forge's version number.
- Recognizes manifest-declared core plugins/tweakers only when their class entry
  is present and its metadata structure can be read. Forge's tweaker precedence
  and core-plugin mod-container marker determine whether regular mod providers
  are advertised. Hooks remain review warnings; synthetic inspection keys are
  not displayed as real mod IDs. OptiFine's static `Config.VERSION` can supply its
  version; no installer or class initializer is run.
- A malformed descriptive file can fall back to valid annotations with a warning.
  Truncated classes, bad references, missing declared entry points, unknown
  annotation value types, duplicate identities and inspection-limit failures are
  not silently accepted. Server plugin descriptors receive a specific error.

Limits include 2 MiB per inspected class/descriptor, 8192 class entries per JAR,
4096 declared mods, and annotation nesting below 16 levels. Class bytes share the
existing 64 MiB budget across the outer archive and nested JAR inspection. Method
bodies are skipped, not interpreted; this is metadata inspection, not JVM bytecode
verification or runtime dependency injection analysis.

Warnings appear on mod rows/details and in Dependencies. The existing **Allow
reviewed compatibility warnings for this prepared loadout** control acknowledges
those warnings. Missing required mods, wrong loaders, duplicate IDs and invalid
archives remain blockers. Changing the reviewed warning set invalidates the
previous acknowledgement.

The recovered 1.12.2 pack was scanned read-only. It contains 32 recognizable Forge
mods/tweakers plus `VillageMarker.jar`, which declares a Bukkit server plugin.
That file remains a blocker while enabled; it was not removed or disabled by this
parser change. Existing game folders and worlds are not modified by inspection.

References: [Forge 1.12 metadata](https://docs.minecraftforge.net/en/1.12.x/gettingstarted/structuring/),
[Forge mod container](https://github.com/MinecraftForge/MinecraftForge/blob/1.12.x/src/main/java/net/minecraftforge/fml/common/FMLModContainer.java),
[Forge dependency parser](https://github.com/MinecraftForge/MinecraftForge/blob/1.12.x/src/main/java/net/minecraftforge/fml/common/versioning/DependencyParser.java).

The existing inventory remains scoped to direct JAR entries in the instance's
`mods` folder. This change does not add discovery of version-named mod subfolders,
custom loader injections, dynamic mod containers, or Java method evaluation.
