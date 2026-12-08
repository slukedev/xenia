#!/usr/bin/env bash
# The Linux app signed in to demo accounts on local test servers, on a virtual display of its own.
#
#   apps/xenia/scripts/demo.sh                         # run it; prints the display to look at
#   apps/xenia/scripts/demo.sh --screenshot NAME [--size WxH] [--appearance light|dark]
#                              [--platform ios|macos|android|windows|gnome] [--settle SECONDS]
#   apps/xenia/scripts/demo.sh --servers               # only start and seed the servers
#   apps/xenia/scripts/demo.sh --fresh ...             # sign in again from scratch first
#
# The first run starts Synapse (scripts/dev/homeserver.sh) and, when ../quark is built, Quark,
# seeds both once, and signs a template home in through the core (examples/demo_sign_in.rs). Each
# launch copies that template into a throwaway home: its own data folders, keyring and GTK
# settings, so runs can overlap and nothing of yours is read or written. Screenshots go to
# target/screenshots/NAME.png. Needs Xvfb, ImageMagick, dbus-run-session, gnome-keyring, node,
# openssl (for Quark's certificate).
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
state="${XENIA_DEMO_DIR:-$repo/target/demo}"
synapse="${XENIA_SYNAPSE_DIR:-$HOME/.cache/matrix-client/synapse}"
quark_bin="${QUARK_BIN:-$repo/../quark/target/release/quark}"
password="relay-dev-password"
keyring_password="demo"

shot="" size="1280x800" appearance="light" platform="" settle=8 fresh="" servers_only=""
while [ $# -gt 0 ]; do
  case "$1" in
    --screenshot) shot="$2"; shift 2 ;;
    --size) size="$2"; shift 2 ;;
    --appearance) appearance="$2"; shift 2 ;;
    --platform) platform="$2"; shift 2 ;;
    --settle) settle="$2"; shift 2 ;;
    --fresh) fresh=1; shift ;;
    --servers) servers_only=1; shift ;;
    -h | --help) sed -n '2,15p' "$0"; exit 0 ;;
    *) echo "Unknown option $1 (see --help)" >&2; exit 64 ;;
  esac
done
[[ "$size" =~ ^[0-9]+x[0-9]+$ ]] || { echo "--size takes WxH, like 390x844" >&2; exit 64; }
[[ "$appearance" =~ ^(light|dark)$ ]] || { echo "--appearance is light or dark" >&2; exit 64; }
[[ -z "$platform" || "$platform" =~ ^(ios|macos|android|windows|gnome)$ ]] || {
  echo "--platform is ios, macos, android, windows or gnome" >&2; exit 64
}
[[ -z "$shot" || "$shot" =~ ^[A-Za-z0-9._-]+$ ]] || { echo "--screenshot takes a plain file name" >&2; exit 64; }

mkdir -p "$state/logs"
log="$state/logs"

listening() { (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }

# Quark's certificate for localhost, from a CA made here and trusted only by the demo's processes.
quark_certificate() {
  local dir="$state/quark/certs"
  [ -f "$dir/localhost.crt" ] && return
  mkdir -p "$dir"
  openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=Xenia demo CA" \
    -keyout "$state/quark/ca.key" -out "$state/quark/ca.crt" 2>/dev/null
  openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout "$dir/localhost.key" \
    -out "$state/quark/localhost.csr" 2>/dev/null
  printf 'subjectAltName=DNS:localhost,DNS:rooms.localhost,DNS:upload.localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' \
    > "$state/quark/ext.cnf"
  openssl x509 -req -in "$state/quark/localhost.csr" -CA "$state/quark/ca.crt" -CAkey "$state/quark/ca.key" \
    -CAcreateserial -days 3650 -extfile "$state/quark/ext.cnf" -out "$dir/localhost.crt" 2>/dev/null
  for component in rooms upload; do
    cp "$dir/localhost.crt" "$dir/$component.localhost.crt"
    cp "$dir/localhost.key" "$dir/$component.localhost.key"
  done
  cat /etc/ssl/certs/ca-certificates.crt "$state/quark/ca.crt" > "$state/quark/trust.pem"
}

quark_ctl() {
  "$quark_bin" --config "$state/quark/quark.toml" ctl <<< "$1" >/dev/null
}

start_quark() {
  quark_certificate
  if [ ! -f "$state/quark/quark.toml" ]; then
    cat > "$state/quark/quark.toml" <<EOF
[server]
data_dir = "$state/quark/data"

[[host]]
domain = "localhost"
[host.settings]
sign_up = "closed"

[listen]
c2s = ["127.0.0.1:5222"]
c2s_tls = ["127.0.0.1:5223"]
s2s = []
s2s_tls = []
http = ["127.0.0.1:5280"]
https = ["127.0.0.1:5443"]

[tls]
cert_dir = "$state/quark/certs"

[http]
public_url = "https://localhost:5443"

[turn]
enabled = false
EOF
  fi
  if listening 5222; then
    [ -S "$state/quark/data/admin.sock" ] && return
    echo "Another XMPP server is on port 5222; stop it, or run its own demo with QUARK_BIN=none" >&2
    exit 1
  fi
  nohup "$quark_bin" --config "$state/quark/quark.toml" > "$log/quark.log" 2>&1 &
  for _ in $(seq 30); do listening 5223 && return; sleep 1; done
  echo "Quark didn't start. See $log/quark.log" >&2
  exit 1
}

# Servers and their data, once per machine. Concurrent runs wait for the first.
prepare_servers() {
  bash "$repo/scripts/dev/homeserver.sh" > "$log/homeserver.log" 2>&1 || {
    cat "$log/homeserver.log" >&2; exit 1
  }
  if [ ! -f "$synapse/data/xenia-demo-seeded" ]; then
    echo "Seeding Synapse (first run only, about a minute and a half)"
    node "$repo/scripts/dev/seed-homeserver.mjs" > "$log/seed.log" 2>&1
    node "$repo/scripts/dev/seed-long-history.mjs" >> "$log/seed.log" 2>&1
    node "$here/demo-seed.mjs" >> "$log/seed.log" 2>&1
    date +%s%N > "$synapse/data/xenia-demo-seeded"
  fi
  if [ -x "$quark_bin" ]; then
    start_quark
    if [ ! -f "$state/quark/data/xenia-demo-seeded" ]; then
      echo "Seeding Quark (first run only)"
      for user in luke maya sam nina theo; do
        quark_ctl "{\"cmd\":\"account.create\",\"args\":{\"host\":\"localhost\",\"user\":\"$user\",\"password\":\"$password\",\"role\":\"member\"}}" || true
      done
      quark_ctl '{"cmd":"room.create","args":{"service":"rooms.localhost","room":"climbing","name":"Climbing crew","description":"Thursdays at 6:30","public":true,"membersOnly":false,"owner":"maya@localhost"}}' || true
      XENIA_DEMO_CA="$state/quark/ca.crt" node "$here/demo-seed-xmpp.mjs" >> "$log/seed.log" 2>&1
      date +%s%N > "$state/quark/data/xenia-demo-seeded"
    fi
  fi
}

# The accounts the app signs in to.
accounts() {
  echo "matrix:luke@localhost:8008"
  [ -x "$quark_bin" ] && echo "xmpp:luke@localhost"
  return 0
}

# Runs "$@" in a D-Bus session with an unlocked keyring, as the app sees it in home "$1".
in_home() {
  local home="$1"; shift
  local trust=()
  # The system's CAs plus the demo's, so Quark's certificate is checked like any other.
  [ -f "$state/quark/trust.pem" ] && trust=(SSL_CERT_FILE="$state/quark/trust.pem")
  env HOME="$home" XDG_CONFIG_HOME="$home/config" XDG_DATA_HOME="$home/data" XDG_CACHE_HOME="$home/cache" \
    "${trust[@]}" NO_AT_BRIDGE=1 GTK_A11Y=none \
    dbus-run-session -- bash -c '
      printf "%s" "$1" | gnome-keyring-daemon --unlock --components=secrets >/dev/null 2>&1
      shift
      "$@"
    ' _ "$keyring_password" "$@" 2> >(grep -v --line-buffered 'Failed to set fd limit' >&2)
}

# A home signed in to the demo accounts, made once and copied for each launch.
prepare_template() {
  local template="$state/template" servers
  # The servers' data it signed in to: seeded again means signing in again.
  servers="$(cat "$synapse/data/xenia-demo-seeded" "$state/quark/data/xenia-demo-seeded" 2>/dev/null; accounts)"
  [ -n "$fresh" ] && rm -rf "$template"
  [ "$(cat "$template/.signed-in" 2>/dev/null)" = "$servers" ] && return
  echo "Signing in (first run only)"
  rm -rf "$template.new"
  mkdir -p "$template.new/config" "$template.new/data" "$template.new/cache"
  # shellcheck disable=SC2046
  XENIA_DEMO_PASSWORD="$password" in_home "$template.new" "$target/debug/examples/demo_sign_in" $(accounts) \
    > "$log/sign-in.log" 2>&1 || { cat "$log/sign-in.log" >&2; exit 1; }
  printf '%s' "$servers" > "$template.new/.signed-in"
  rm -rf "$template"
  mv "$template.new" "$template"
}

started=$(date +%s)
target="${CARGO_TARGET_DIR:-$repo/target}"
exec 9> "$state/.lock"
flock 9
# The servers outlive this script, so they must not inherit the lock.
prepare_servers 9>&-
[ -n "$servers_only" ] && { echo "Servers ready ($(($(date +%s) - started))s)"; exit 0; }
cargo build --quiet -p xenia-app --bin xenia-app --example demo_sign_in --manifest-path "$repo/Cargo.toml"
prepare_template
flock -u 9

home="$(mktemp -d)"
xvfb=""
cleanup() {
  [ -n "$xvfb" ] && kill "$xvfb" 2>/dev/null
  rm -rf "$home"
}
trap cleanup EXIT
cp -a "$state/template/." "$home/"
dark=0
[ "$appearance" = dark ] && dark=1
mkdir -p "$home/config/gtk-4.0"
printf '[Settings]\ngtk-application-prefer-dark-theme=%s\n' "$dark" > "$home/config/gtk-4.0/settings.ini"

# Xvfb picks a free display and writes its number when it's ready.
Xvfb -displayfd 3 -screen 0 "${size}x24" -nolisten tcp 3> "$home/display" 2>/dev/null &
xvfb=$!
for _ in $(seq 50); do [ -s "$home/display" ] && break; sleep 0.1; done
display=":$(cat "$home/display")"

run_app() {
  DISPLAY="$display" GDK_BACKEND=x11 GSK_RENDERER=cairo XENIA_WINDOW_SIZE="$size" \
    XENIA_PLATFORM="$platform" in_home "$home" "$@"
}

if [ -z "$shot" ]; then
  echo "Xenia is on display $display ($(($(date +%s) - started))s). Look with:"
  echo "  import -display $display -window root shot.png"
  run_app "$target/debug/xenia-app"
  exit 0
fi

out="$repo/target/screenshots"
mkdir -p "$out"
run_app bash -c '
  "$1" > "$4" 2>&1 & app=$!
  sleep "$2"
  # The window fills the display: it opens at --size, and there is no window manager to frame it.
  import -display "$DISPLAY" -window root "$3"
  kill "$app" 2>/dev/null || true
  wait "$app" 2>/dev/null || true
' _ "$target/debug/xenia-app" "$settle" "$out/$shot.png" "$log/app-$shot.log"
echo "$out/$shot.png"
