# Shared by package-linux and rebuild-testing. A top-level target symlink
# is supported, but no cleanup path below it may traverse another link.
prepare_build_target() {
  local path
  mkdir -p "$repo_root/target"
  target_root="$(cd "$repo_root/target" && pwd -P)"
  if [[ "$target_root" == / || "$repo_root/" == "$target_root/"* ]]; then
    echo "Refusing unsafe LGMod target directory: $target_root" >&2
    exit 1
  fi
  build_target="$(rustc -vV | sed -n 's/^host: //p')"
  [[ "$build_target" =~ ^[a-zA-Z0-9_][-a-zA-Z0-9_.]*$ ]] || { echo "Invalid rustc host" >&2; exit 1; }
  for path in debug release "$build_target" "$build_target/debug" "$build_target/release" \
              testing-rebuild.lock lgmod-package.lock; do
    if [[ -L "$target_root/$path" ]]; then
      echo "Refusing symlinked build path: $target_root/$path" >&2
      exit 1
    fi
  done
}

lock_package_build() {
  exec 8>>"$target_root/lgmod-package.lock"
  if ! flock -n 8; then
    echo "Another LGMod package or testing rebuild holds the package lock." >&2
    exit 1
  fi
}

# Call only while holding the package lock. Older completed stages predate
# the marker and contain a single LGMod distribution with its manifest.
clean_package_stages() (
  local stage distribution
  shopt -s nullglob dotglob
  for stage in "$target_root"/lgmod-package-??????; do
    [[ -d "$stage" && ! -L "$stage" ]] || continue
    if [[ ! -f "$stage/.lgmod-stage" || -L "$stage/.lgmod-stage" ]]; then
      local entries=("$stage"/*)
      (( ${#entries[@]} == 1 )) || continue
      distribution="${entries[0]}"
      [[ "$distribution" == "$stage"/LGMod-*-* && ! -L "$distribution" &&
         -f "$distribution/manifest.json" && -f "$distribution/SHA256SUMS" &&
         -f "$distribution/bin/lgmod-desktop" ]] || continue
    fi
    rm -rf -- "$stage"
  done
)
