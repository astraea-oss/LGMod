# Requirements visibility and dependency checks

Status: planned, not implemented. Agreed direction: 2026-10-16.

Source identification is implemented; dependency fetching, comparison and this
view are not. This work does not require in-app browsing, Premium downloads,
automatic installation, or scanning the game's content baseline.

## First milestone: trustworthy metadata and useful missing-requirement warnings

1. Verify the actual Nexus endpoint contracts before designing around their
   fields. Test what v2 metadata and v3 materialized dependency ranges expose for
   identified files/mods, including anonymous access, authentication requirements,
   DLC, optional flags, notes, version ranges and author-adoption gaps. Do not
   assume that an API provides the full website Requirements section.
2. Establish a supported fallback if API coverage is incomplete. Preserve a link
   to the author's requirements page and allow clearly attributed manual notes;
   do not silently introduce website scraping or present incomplete API results
   as authoritative. Record this capability decision before promising automatic
   checking in the UI.
3. Cache available requirement records with game/mod/file identity, provenance,
   retrieval time and completeness/error state. Preserve required/optional/unknown
   classification, author notes, reliable version constraints and dependency URLs.
   Distinguish an explicitly empty list from unavailable or unpublished metadata.
4. After identification or an explicit source choice, fetch requirements when the
   endpoint supports it. Refresh cached records on explicit request or an agreed
   staleness policy, respecting endpoint limits. Batch/deduplicate shared lookups;
   a failure for one mod must not erase other metadata or stop the whole check.
5. Compare against the local registry using confirmed game-domain/Nexus-mod IDs,
   and file/version identity where reliable. Do not match by display name or
   archive filename. A changed/revoked source invalidates its derived assessment.
   Read-only metadata updates must not retire the prepared loadout.

## Assessment states

| State | Meaning |
| --- | --- |
| Installed | A confirmed matching dependency is installed and enabled; compatibility is not implied |
| Disabled | A matching installed dependency is switched off |
| Missing | No confirmed matching dependency is registered in LGM |
| Needs review | Identity is ambiguous, metadata incomplete, a version constraint cannot be evaluated, or a compatibility concern exists |

An unresolved archive/source must not be treated as proof that a dependency is
absent. Explain the uncertainty. Likewise, “Missing” means absent from LGM's
registry, not proof that the user never installed it outside LGM. Users may record
an outside-LGM acknowledgement; label it as user-asserted, not verified, and allow
revocation. It must not silently suppress a separate compatibility warning.

DLC requirements are separate from mod requirements. Use reliable platform
installation evidence when available; unknown ownership/installation remains
unknown, not satisfied. Optional/recommended dependencies never count as missing
mandatory requirements.

## Mod details

Add a Requirements section to each mod's existing details drawer:

- Status, linked dependency name, required/optional designation and author notes.
- Source, last checked time and a visible incomplete/unavailable explanation.
- Installed dependencies open their LGM details, with a separate Nexus link.
- Missing dependencies offer **Open download page**, using a validated Nexus
  target. This is a browser handoff, not automatic download or installation.
- An explicit refresh and access to all raw compatibility notes.

Keep the Mods table and existing Overview information. Do not add miniature mod
lists or a permanent healthy-requirements card to Overview.

## Game-wide requirements check

Add **Check requirements** to the game's actions menu. It is a library-wide
metadata operation with progress, cancellation and a retained result, rather than
requiring users to inspect each mod separately. On reconnect, resume or accurately
report partial completion; never claim a cancelled/incomplete check is clean.

Group missing and disabled dependencies, showing all installed mods that need
each one. Separate optional recommendations and unresolved metadata. Follow
indirect dependencies, deduplicate requests, detect cycles and bound traversal
depth/request counts. Show dependency chains and shared requirements without
duplicating installation suggestions. A cycle is a graph condition, not itself
proof that installed mods cannot work.

Overview gets only a concise actionable warning when issues need attention,
linking to this view. Refresh assessments after relevant imports, removals,
enable/disable actions or source changes without rereading game contents.

## Version and compatibility policy

- “Installed” is not “compatible”; never equate latest version with correct version.
- Evaluate explicit machine-readable constraints only when their semantics and
  installed version identity are reliable. Preserve original constraints and
  distinguish an evaluated mismatch from an unevaluable version.
- Keep prose warnings attributed and visible for review. Do not silently convert
  author prose into executable rules or rely on filename-parsed versions.
- Initially advisory: do not block launch, enable/disable mods, replace versions,
  alter load order, or install missing dependencies automatically.
- Preserve the distinction between a framework failing to load and that framework
  reporting errors in dependent mod data. Both may need attention; neither should
  be relabelled as the other.

## Acceptance checks

- Contract fixtures cover complete, empty, unavailable, unauthenticated and partial
  metadata; v3 author-adoption gaps; required/optional/DLC notes; rate limiting.
- Registry tests cover enabled/disabled/missing and unresolved source identity,
  outside-LGM acknowledgements, revoked sources, removed mods and shared/transitive
  requirements with cycles and traversal limits.
- Version tests cover explicit supported constraints, unknown/unparseable versions,
  prose-only warnings and incompatible newer releases. No unsupported parser may
  turn uncertain compatibility green.
- UI tests cover per-mod details, grouped library-wide results, browser links,
  progress/cancel/reconnect and issue-only Overview warnings.
- No source/cache update modifies mod payloads, settings or preparation state; no
  game baseline scan, network transfer of archives, or automatic install occurs.
- Validate against Military Combat Armor (13212) and Military Pistol Holsters
  (18002): both list Equipment-EX (6945) and Zenitex Core (16356) as requirements.
  Preserve the author's Core 5.x compatibility caveat rather than suggesting
  “install latest” as a blanket fix. These are examples, not hard-coded rules.

## Local diagnostic checkpoint — 2026-10-16

Read-only inspection of session `c913938a-57f2-4246-8753-b0cd3409afcb`
(game logs start around 13:34 BST, report retained around 13:37) confirms:

- Game observed, projection visible, cleanup `unmounted`.
- All seven tracked frameworks have positive initialization/loading evidence;
  redscript compilation completed; no recorded filesystem failures or dropped
  filesystem diagnostics.
- TweakXL reads `#_scorpion_zenitex_core_dependency.yaml`, completes its import,
  and no longer logs the earlier ambiguous vendor definitions. Its log still
  contains missing `placementSlots` reference warnings.
- Zenitex Core 5.1.8 is enabled in LGM. Equipment-EX is not registered, and no
  registered payload destination contains `equipment`. This is not proof of its
  absence from an unmanaged installation. Missing Equipment-EX is a plausible
  explanation for slot warnings, not a confirmed causal diagnosis.

The specific previous TweakXL errors cleared; this does not prove every item,
equipment slot or Core-version-dependent stat works correctly in-game. No mod
state, game settings or payload was changed during this inspection.

Author pages consulted for the dependency investigation:

- [Military Combat Armor](https://www.nexusmods.com/cyberpunk2077/mods/13212)
- [Military Pistol Holsters](https://www.nexusmods.com/cyberpunk2077/mods/18002)
- [Equipment-EX](https://www.nexusmods.com/cyberpunk2077/mods/6945)
- [Zenitex Core and compatibility notes](https://www.nexusmods.com/cyberpunk2077/mods/16356)
