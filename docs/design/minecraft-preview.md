# Minecraft instance UI preview

Open [minecraft-preview.html](minecraft-preview.html) directly in a browser. It is
a self-contained, offline HTML file: no installation, build or server is needed.
It uses the current LGM dark green theme and symbolic logo, with code-native
pixel landscape illustrations rather than external assets.

UI constraint: retain the visual game banner with a single game title. Do not
stack eyebrow/title/subtitle blocks, repeated status labels, slogans or
persistent instructional paragraphs onto it or around the interface. Show
controls, useful instance data and actionable issues. Put explanations in help or
the relevant confirmation dialog. Removing filler must not remove the banner or
useful Overview data.

This is a proposal for review, **not implemented desktop Minecraft support**.
All instance names, versions, dependency checks, mod files and launch events are
sample data. Nothing reads or changes Prism, accounts, mods, worlds, settings or
game processes. The page makes no application/API requests. Example changes last
only in the current browser page; reload or **Reset demo** restores everything.
The optional copy-log action writes only its sample text to the clipboard.

## Click-through routes

- Minecraft is one game in the narrow library sidebar. Its main workspace is an
  instance table, not a growing list of packs in the sidebar.
- Search with **Ctrl+F**, pin favourites, click column headers to change sorting,
  choose visible columns, group by collection or loader, and filter the list.
- Click an instance name for **Overview**, **Mods**, **Dependencies** and
  **Output**. Use **All instances** to change workspace.
- Toggle mods or save/restore a configuration in Moss & Machines, then inspect
  Friday night. Their enabled selections are independent. Configurations are
  selection snapshots within an instance, not new worlds or isolated modpacks.
- Press Play on two different rows. Each runs its own short simulated lifecycle
  and produces instance-scoped output; an active instance locks content editing.
  End one simulated session in Output without stopping the other.
- Create workshop demonstrates a missing-dependency warning and reviewed,
  simulated fix. Version and dependency examples are not recommendations.
- Shader lab demonstrates external Prism ownership and explicit opt-in management.
- Archive hides an instance without deleting it; restore it using **Archived**.
- **Add instance** demonstrates connecting existing examples and the proposed
  handoff to Prism for actual instance creation. It never invokes Prism.

## Boundaries illustrated

Each Prism instance has its own identity, enabled mod versions, worlds, settings,
session and diagnostics. Only immutable download content is eligible for shared
storage. Prism remains responsible for instance creation, loader installation,
Java and accounts. Minecraft instances do not use Cyberpunk's Steam launch path.

The static preview does not establish the final storage/projection implementation
or promise unlimited simultaneous game performance. Two running examples show
independent session state, not a recommendation to run multiple heavy packs.

## Validation

Checked in headless Chromium over local HTTP and directly as a file: sorting,
search, filters, saved configurations, selection isolation, two independent
sessions and editing locks, dependency review, management confirmation,
archive/restore and example discovery. Hub and Mods views were checked for
horizontal overflow and tab wrapping at 1280, 900, 780 and 640 CSS pixels.
No JavaScript page errors occurred. No game launches or game-file scans were used.

See [the Minecraft implementation plan](../minecraft/README.md) for the actual
implementation status and sequencing.
