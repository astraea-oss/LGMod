# UI concepts

Clickable mockups from the October 2026 desktop UI redesign. Open `index.html` directly in a browser; no server is needed.

[Nexus update rows](nexus-update-options.html) compares five treatments for row
highlighting and installed → available versions. It includes narrow-table and
update-only previews with illustrative data.

- **Overview**: the five layout options, the heading clean-up, and an inventory of every action in the old `App.tsx`.
- **1–5**: the layouts, each with a Library view and a Game › Mods view. They share live mock data, so toggles, Prepare, Play, menus and import all respond. Link straight to one with `#2` or `#2-mods`.
- **Components**: Play button states, the import dialog, Steam setup, retained settings, the session report and errors.
- **Brand**: the Little Green Man icon candidates, palette and files.

**Outcome:** layout 2 (rail + game list) and the Antenna icon were implemented in PR #1.

## Implementation usability requirements

- Failed framework startup, filesystem operations and recovery stay visible above every game tab, with a report link. Label historical failures as “Last session”; they are not a new launch blocker.
- Mod names are native buttons. Enter/Space opens details, focus enters the drawer, and closing it returns focus to the opener.
- Secondary information uses at least 12px text and readable muted greens. Preserve the compact rail, green primary actions and decoration-free native window.

The HTML is a design reference with simulated sessions, not evidence of real game or framework health.

## Game art

The mockups use Steam's cached library art. It belongs to the game publishers, so it isn't committed (`art/` is ignored). Run `./fetch-art.sh` to copy it from your local Steam install. Each game needs to have been opened in your Steam library at least once. Without the art, the mockups still work, with blank covers.

## Brand files

`brand/` holds the source SVGs, the 16px pixel favicons, `.ico` files and PNG renders for both icon candidates, plus the single-colour symbolic icon. The shipped icon lives in `apps/desktop/assets/icon.svg`.
