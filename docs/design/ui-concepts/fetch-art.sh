#!/usr/bin/env bash
# Copies the Steam library art the concept mockups use from your local Steam cache
# into ./art. The art belongs to the game publishers, so it isn't committed.
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p art
roots=("${LGM_STEAM_ROOT:-}" "$HOME/.local/share/Steam" "$HOME/.steam/steam" "$HOME/.var/app/com.valvesoftware.Steam/.local/share/Steam")
declare -A games=([cp2077]=1091500 [bg3]=1086940 [factorio]=427520 [ffxiv]=39210)
declare -A kinds=([cover]="library_600x900 library_capsule" [hero]="library_hero" [header]="library_header header" [logo]="logo")

find_art() { # app_id, stems...
  local app=$1; shift
  for root in "${roots[@]}"; do
    local cache="$root/appcache/librarycache"
    [[ -n "$root" && -d "$cache" ]] || continue
    for stem in "$@"; do
      local hit
      hit=$(find "$cache/$app" "$cache" -maxdepth 2 \( -path "$cache/$app/*" -o -name "${app}_*" \) \
        \( -name "$stem.jpg" -o -name "$stem.png" -o -name "${app}_$stem.jpg" -o -name "${app}_$stem.png" \) 2>/dev/null | head -n1)
      [[ -n "$hit" ]] && { echo "$hit"; return; }
    done
  done
}

for name in "${!games[@]}"; do
  for kind in "${!kinds[@]}"; do
    ext=jpg; [[ $kind == logo ]] && ext=png
    # shellcheck disable=SC2086
    src=$(find_art "${games[$name]}" ${kinds[$kind]})
    if [[ -z "$src" ]]; then echo "missing: $name $kind (open the game's page in Steam once to cache it)"; continue; fi
    if [[ $kind == hero ]] && command -v magick >/dev/null; then magick "$src" -resize '1600x>' -quality 78 "art/$name-$kind.$ext"
    else cp "$src" "art/$name-$kind.$ext"; fi
  done
done
echo "Art copied to $(pwd)/art"
