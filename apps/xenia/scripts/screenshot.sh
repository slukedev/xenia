#!/usr/bin/env bash
# Screenshots of the Linux app in light and dark, on a virtual display of its own.
#
#   apps/xenia/scripts/screenshot.sh [out-dir] [seconds-to-settle]
#   XENIA_GALLERY=1 apps/xenia/scripts/screenshot.sh     # the `ui` gallery instead of the app
#
# Needs Xvfb, ImageMagick (`import`, `convert`), dbus-run-session and gnome-keyring (apt: xvfb imagemagick
# dbus-x11 gnome-keyring). The app runs with a throwaway home: its own data folders, a keyring
# unlocked with a throwaway password, and GTK's dark preference set per run. Nothing of yours is
# read or written.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
out="${1:-$repo/target/screenshots}"
settle="${2:-6}"
name="xenia"
[ -n "${XENIA_GALLERY:-}" ] && name="xenia-gallery"
mkdir -p "$out"
out="$(cd "$out" && pwd)"

cargo build -p xenia-app --manifest-path "$repo/Cargo.toml"
binary="${CARGO_TARGET_DIR:-$repo/target}/debug/xenia-app"

shoot() {
  local scheme="$1" dark="$2"
  local home display xvfb
  home="$(mktemp -d)"
  mkdir -p "$home/config/gtk-4.0" "$home/data" "$home/cache"
  printf '[Settings]\ngtk-application-prefer-dark-theme=%s\n' "$dark" > "$home/config/gtk-4.0/settings.ini"
  display=":$((90 + RANDOM % 9))"
  Xvfb "$display" -screen 0 1280x900x24 -nolisten tcp >/dev/null 2>&1 &
  xvfb=$!
  sleep 1
  DISPLAY="$display" HOME="$home" XDG_CONFIG_HOME="$home/config" XDG_DATA_HOME="$home/data" \
    XDG_CACHE_HOME="$home/cache" GDK_BACKEND=x11 GSK_RENDERER=cairo NO_AT_BRIDGE=1 \
    GTK_A11Y=none dbus-run-session -- bash -c '
      printf "screenshot" | gnome-keyring-daemon --unlock --components=secrets >/dev/null 2>&1 || true
      "$1" & app=$!
      sleep "$2"
      # The display is black around the window, which has no frame without a window manager.
      import -display "$DISPLAY" -window root png:- | convert - -bordercolor black -border 1 -trim +repage "$3"
      kill "$app" 2>/dev/null || true
      wait "$app" 2>/dev/null || true
    ' _ "$binary" "$settle" "$out/$name-$scheme.png"
  kill "$xvfb" 2>/dev/null || true
  rm -rf "$home"
  echo "$out/$name-$scheme.png"
}

shoot light 0
shoot dark 1
