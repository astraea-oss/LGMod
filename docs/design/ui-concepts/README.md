# UI concepts

Clickable mockups from the October 2026 desktop UI redesign. Open `index.html` directly in a browser; no server is needed.

- **Overview**: the five layout options, the heading clean-up, and an inventory of every action in the old `App.tsx`.
- **1–5**: the layouts, each with a Library view and a Game › Mods view. They share live mock data, so toggles, Prepare, Play, menus and import all respond. Link straight to one with `#2` or `#2-mods`.
- **Components**: Play button states, the import dialog, Steam setup, retained settings, the session report and errors.
- **Brand**: the Little Green Man icon candidates, palette and files.

**Outcome:** layout 2 (rail + game list) and the Antenna icon were implemented in PR #1.

## Game art

The mockups use Steam's cached library art. It belongs to the game publishers, so it isn't committed (`art/` is ignored). Run `./fetch-art.sh` to copy it from your local Steam install. Each game needs to have been opened in your Steam library at least once. Without the art, the mockups still work, with blank covers.

## Brand files

`brand/` holds the source SVGs, the 16px pixel favicons, `.ico` files and PNG renders for both icon candidates, plus the single-colour symbolic icon. The shipped icon lives in `apps/desktop/assets/icon.svg`.
