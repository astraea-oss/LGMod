# Mod versions

Implemented on `feature/mod-versions` (API 19, migration 19). Every installed
Cyberpunk mod keeps its imported archives as versions. Exactly one version is in
use. Older versions stay in the immutable store, so switching back never
re-imports or downloads. Rebuild daemon, CLI and desktop together and restart
the service after any game session has ended.

## Importing an update

**Add mod** previews the archive, then asks the daemon which installed mod it may
update. The suggestion is offline and uses only registry facts:

- **Matches the found update:** the Nexus download name has the installed mod's
  Nexus ID and the upload time of the file found by **Check updates**. Both
  `Name-<modId>-<version>-<uploadTime>` and the spaced
  `Name <modId> <version> <YYYY-MM-DD>T<HH-MM>Z <token>` forms are read; the
  latter to the minute.
- **Likely update:** same Nexus mod with shared files or a similar name, or the
  only installed file from that page; or most game files at the same paths
  (at least two); or several shared paths and a similar name.
- **Possible match:** same Nexus page without shared files (it may be an
  optional add-on), some shared paths, or a similar name. A different file from
  the same page, such as `X` and `X - GS`, is at most a possible match: those are
  variants or add-ons, not versions of each other.

A found update, or a single likely match, is preselected. Anything else defaults
to a separate mod. The import dialog and batch import let you choose either way.
A new version keeps the mod's name, enabled state, list position and file-conflict
choices, and becomes the version in use. Importing an archive that is already an
older version of the chosen mod switches back to it.

`lgm import <archive> --update <mod-id>` does the same from the CLI.

After the import is saved, LGMod automatically looks up that archive's hash on
Nexus. This confirms its exact file/version separately from the offline update
suggestion. Saved identities for the same archive are reused; a new version never
inherits the old version's file ID. A unique match is selected automatically;
ambiguous matches offer **Review source choices**. Offline lookup failures keep
the import successful and explain how to retry with **Identify Nexus sources**.
Batch imports retain this result for each archive.


## Switching, deleting and merging

- **Versions** in mod details lists every archive, newest first, with the version
  in use highlighted. **Use this version** switches immediately; prepare again
  before playing. Labels read from a download name are marked until the Nexus
  source is identified.
- **Delete** forgets an inactive version. The version in use cannot be deleted.
  Store files are retained, as for removed mods, because a pinned session may
  still read them.
- **Merge as a version of…** (row menu or mod details) turns a separately imported
  copy into a version of another mod. The target keeps its name, position and
  conflict choices, conflict choices for the merged copy move to the target, and
  the more recently imported of the two versions becomes active. Either mod being
  enabled leaves the result enabled.
- When the Mods list contains copies that look like one mod, a notice offers
  **Merge as versions** (newer into older) or **Not the same mod**, which is
  remembered in this desktop profile.

Version changes, merges and deletions are refused while a session or operation
is running, like configuration changes. Each change retires the prepared plan.

## Configurations

Saved configurations already record each mod's version. Restoring one now also
restores the version that was in use, provided it still exists. Merges rewrite
saved configurations to refer to the merged mod, keeping whichever copy was
enabled when it was saved.

## Verification

- Daemon tests cover download-name parsing, ranking, add-on and small-patch false
  positives, duplicate pairing, update import and re-import, store layout,
  merges with conflict choices and saved configurations, restart persistence,
  busy guards and deletion rules.
- Desktop tests cover preselection, labels, dismissed and stale duplicate notices,
  merge target ordering and the version sort fallback.
