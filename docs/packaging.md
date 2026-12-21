# Linux testing builds

LGMod is currently a Linux-only testing application, not a v0.1 release.
Native Steam and Cyberpunk 2077 are supported; Flatpak Steam is not supported.
FUSE must be available to your user at `/dev/fuse`, with `fusermount3` installed.

## Downloaded builds

Build artifacts contain a Debian package and a precompiled Linux tarball, with
SHA-256 checksums. The desktop, `lgmd`, `lgm` and `lgmfs` travel together; no Node,
Rust, Vite or source checkout is required to run them. The tarball uses system
GTK3, WebKitGTK 4.1 and libarchive shared libraries; it is not a self-contained
AppImage. CI builds on Ubuntu 22.04, not the developer's newer Arch system.
Locally built artifacts support the local system and are not portability proof.

The tarball manifest records its API version, source revision, dirty-checkout
flag and payload hashes. CI artifacts come from a clean checkout. Checksums
detect accidental corruption; they are not a publisher signature.

On Wayland with XWayland available, the packaged desktop uses the same X11/
DMA-BUF fallback, including when a global `GDK_BACKEND=wayland` is inherited.
Use `LGM_NATIVE_WAYLAND=1` to opt into native Wayland; an explicit
`WEBKIT_DISABLE_DMABUF_RENDERER` choice is respected. Window decorations
remain disabled; packaging does not add a title bar.

Debian/Ubuntu: install the downloaded `.deb` with your package manager. It declares
the GTK/WebKit, libarchive, FUSE and Zenity runtime dependencies. Zenity is required
for portal confirmation dialogs. These dependencies are not installed automatically
by the build process.

Other compatible Linux distributions: extract the `.tar.gz`, review its checksums
and run `./install-local` in that extracted folder. This is an explicit local
installation into your XDG data directory and adds a launcher entry. On Arch,
install `gtk3`, `webkit2gtk-4.1`, `libarchive`, `fuse3` and `zenity` through your
package manager.
The installer does not import mods, launch Steam, alter Steam launch options,
replace saved state, or stop existing processes.

Before changing from the development/testing launcher, exit Cyberpunk and
deactivate any projection. Close the old app and stop its idle daemon, then open
the packaged build. Review and confirm the packaged app's Steam launch command;
the old command can point into the source checkout. Keep an installed package
directory while Steam uses its CLI path. Upgrades retain prior content-addressed
package directories and all LGMod user data. Removal of a launcher/package must
never delete `~/.local/share/lgmod` without an explicit separate decision.

## Building and verifying

Use Rust 1.90 or newer, Node 22 or newer, `protoc`, `pkg-config`, a C/C++ compiler,
GTK3/WebKitGTK 4.1 and libarchive development headers. Debian/Ubuntu build packages:
`libwebkit2gtk-4.1-dev libgtk-3-dev libarchive-dev libayatana-appindicator3-dev
librsvg2-dev patchelf build-essential pkg-config protobuf-compiler fuse3`.

Run `./scripts/package-linux` (or `npm run package --prefix apps/desktop`).
It builds release helpers, stages target-named Tauri sidecars, embeds the frontend,
and produces `.deb`, `.tar.gz` and `SHA256SUMS` in `dist/`. Staging lives under
ignored `target/`; it never installs over the working test application.
Run `./scripts/package-smoke dist/LGMod-*.tar.gz` with one explicit artifact path.
That checks hashes and helper connectivity with disposable XDG directories.

CI runs on pushes, pull requests and manual dispatch; packaged artifacts are
uploaded for inspection. It does not automatically publish a GitHub Release.
Performance and real-game acceptance gates remain separate from successful
compilation or packaging. See `docs/m2/redmod.md` and `docs/performance.md`.
