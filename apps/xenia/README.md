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

## Android

`nsh run --target android` needs a JDK 17, the Android SDK and NDK (`ANDROID_HOME`, `ANDROID_NDK_HOME`), the Rust
targets (`rustup target add aarch64-linux-android x86_64-linux-android`) and a device or emulator.
