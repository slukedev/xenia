# Xenia on Native Shell

Xenia's app in Rust on [Native Shell](https://nsh.dev): one UI for iOS, Android, macOS, Windows and Linux on
`xenia-core`. The package is `xenia-app` (library `xenia_app`), a member of the repository's workspace, so it
shares `Cargo.lock` and `target/` with the core. `nsh.json` names the root component (`"root": "App"`).

```sh
cargo run -p xenia-app           # the desktop app on this machine: GTK 4.14+ on Linux, AppKit, Win32
cargo test -p xenia-app          # unit tests and the app headless, with secrets in memory
nsh run                          # from apps/xenia; --target ios or android for phones
nsh package --target ios         # or android, macos, linux, windows
scripts/screenshot.sh [dir]      # Linux: the app on a virtual display, light and dark
```

How the UI reaches the core, and the store the screens read, are in [ARCHITECTURE.md](ARCHITECTURE.md). The look
and the `ui` layer are in [DESIGN.md](DESIGN.md).

## Linux

Building needs GTK 4.14 or newer and its headers (Ubuntu 24.04: `libgtk-4-dev`). Secrets go to the Secret Service
over D-Bus, so a session needs GNOME Keyring or KWallet running; without one the app says so and stores nothing.
`scripts/screenshot.sh` needs `xvfb`, `imagemagick`, `dbus-x11` and `gnome-keyring`; it runs the app with a
throwaway home and keyring.

## Demo data (Linux)

`scripts/demo.sh` runs the app signed in to test accounts on local servers, with realistic conversations, on a
virtual display of its own:

```sh
scripts/demo.sh --screenshot list-dark --appearance dark                    # target/screenshots/list-dark.png
scripts/demo.sh --screenshot list-ios --platform ios --size 390x844         # iOS look at phone size
scripts/demo.sh                                                             # keeps running; prints the display
scripts/demo.sh --servers                                                   # only start and seed the servers
```

Options: `--size WxH` (default 1280x800), `--appearance light|dark`, `--platform ios|macos|android|windows|gnome`,
`--settle SECONDS` before the screenshot (default 8), `--fresh` to sign in again from scratch.

The first run starts Synapse on `localhost:8008` (`scripts/dev/homeserver.sh`) and, when `../quark` is built (see
the repository's README, "XMPP"), Quark on `localhost:5222`. It seeds both once: the Matrix rooms and DMs of
`scripts/dev/seed-homeserver.mjs`, six years of "Family" history, then photos, files, replies, reactions, edits, a
poll, pins and unread state (`scripts/demo-seed.mjs`), and a few XMPP chats and a group
(`scripts/demo-seed-xmpp.mjs`). Then `examples/demo_sign_in.rs` signs a template home in to `@luke:localhost`
and `luke@localhost` through the core's own sign-in. It runs in debug builds only and refuses any server that
isn't this machine. Quark's certificate comes from a CA made for the demo, which only the demo's processes trust
(`SSL_CERT_FILE`); nothing skips certificate checks.

Each launch copies the template into a throwaway home, keyring and data folders, so runs can overlap. Debug builds
read `XENIA_PLATFORM` (the look, as `--platform`) and `XENIA_WINDOW_SIZE` (`390x844`). State lives in
`target/demo` (`XENIA_DEMO_DIR`), Synapse in `~/.cache/matrix-client/synapse`; delete them to start over. Logs,
including the app's, are in `target/demo/logs`.

## Android

`nsh run --target android` needs a JDK 17, the Android SDK and NDK (`ANDROID_HOME`, `ANDROID_NDK_HOME`), the Rust
targets (`rustup target add aarch64-linux-android x86_64-linux-android`) and a device or emulator.
