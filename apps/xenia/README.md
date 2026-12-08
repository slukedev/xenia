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

## Platform integrations

`src/integrations/` connects the app to each system through NSH 0.8.1's own APIs; the root starts them once
(`integrations::start`), outside its windows, so banners and the badge keep going with no window open.

| | macOS | Windows | Linux | iOS | Android |
| --- | --- | --- | --- | --- | --- |
| Banners for new messages | UserNotifications | Toasts | freedesktop notifications | UserNotifications | Notifications |
| Unread count on the icon | Dock tile | Taskbar overlay | Unity launcher API (Ubuntu dock, Plasma, Dash to Dock) | Home screen badge | Launchers mark it themselves |
| Tray | None (stays in the Dock) | Notification area: New Message, pins, Quit | None (GNOME has no tray) | | |
| Open at Login (off until turned on) | Login Items | Run key | XDG autostart | | |
| Pushes while closed | | | | APNs, given a gateway at build time | None |
| Share into Xenia | Open With | Open With | Open With | | Share sheet |
| `matrix:` and `xmpp:` links | Yes | Yes | Yes (single instance) | Yes | Yes |

- **Banners.** The core decides what deserves one (each conversation's mode, the Rooms setting, the conversation
  on screen). One banner per conversation, replaced by its newest message and closed once the conversation is read
  here or on another device, or its account is removed. Its id is an opaque hash, so the system's notification store
  never sees account or room IDs. With previews off (`integrations::notifications::set_show_previews(false)`) a banner
  says only "New Message". Sounds follow `set_sounds`. The system's permission is asked once, after the first
  conversations load. A pressed banner opens its conversation, also when it started the app.
- **Links.** `matrix:` and `xmpp:` are registered as the app's schemes (`nsh.json` `schemes`), and messages route
  `https://matrix.to/#/…` through `integrations::open_link`. matrix.to can't be claimed as a web link, since that
  needs files on matrix.to itself. Links are parsed strictly (one token, at most 2048 bytes, no controls), open only
  what is already here, and ask before starting a chat, joining or adding anyone.
- **Lifecycle.** iOS and Android stop syncing in the background and resume on return (`engine::follow_lifecycle`);
  a network change or a wake from sleep reconnects.
- **Pushes (iOS only).** A build given `XENIA_PUSH_GATEWAY` at compile time (an https Matrix push gateway's notify
  URL) asks for an APNs token once notifications are allowed and registers it with every account's server
  (`Messenger::register_push`). A push that wakes Xenia in the background is fetched and decrypted by the core and
  shown as a banner. There is no Notification Service Extension, so a push the gateway sends without
  `content-available` doesn't wake the app, and iOS shows the gateway's own "New Message" text. The gateway must
  also accept this app's ids (`dev.xenia.app.ios`, `dev.xenia.app.ios.dev`). Without a gateway, and on every other
  platform, banners come only while Xenia runs. NSH has no push path on Android (no FCM) and no background fetch.
- **Sharing in.** `nsh.json` `fileTypes` offers Xenia for photos, videos, audio and documents: Android's share sheet
  and Open With on the desktops. Xenia opens Send To, where you pick a conversation, add a message and send, through
  the core's share session.
- **Quiet runs.** Debug builds only: `XENIA_QUIET_NOTIFICATIONS=1` never asks, banners or badges (screenshots, CI),
  and `XENIA_OPEN_LINK` opens at launch.

NSH 0.8.1 has no Dock menu, notification actions (Reply, Mark as Read), Time Sensitive interruption levels or pictures
in banners, so the Apple app's versions of those have no counterpart here yet.

## Packaging

`nsh.json` holds the metadata every package reads: the icons (`icons/`, drawn from `apple/Resources/Xenia.icon` by
`scripts/icons.py`: a full square for iOS, Apple's inset grid for macOS, a rounded square for Windows and Linux, an
adaptive icon for Android), the URL schemes, one instance on Windows and Linux, the Info.plist keys and usage
descriptions, and the store listing that the Linux desktop entry and AppStream metainfo come from.

```sh
nsh package --target linux                       # .nsh/out/Xenia/ and Xenia.tar.gz; --format appimage, flatpak, deb or rpm
nsh package --target windows                     # on Windows: .nsh/out/Xenia/ and Xenia.zip
nsh package --target macos                       # on a Mac: Xenia.app, ad hoc signed; --sign "Developer ID Application: …"
nsh package --target ios --sign "Apple Distribution: …" --profile Xenia.mobileprovision
nsh package --target ios-simulator --run
nsh package --target android                     # debug key; --keystore release.jks --key-alias upload for release
```

Each desktop packages only on itself. To install the Linux archive for one user:

```sh
tar -xzf .nsh/out/Xenia.tar.gz -C ~/.local/opt
ln -s ~/.local/opt/Xenia/Xenia ~/.local/bin/xenia
cp ~/.local/opt/Xenia/dev.xenia.app.desktop ~/.local/share/applications/
cp ~/.local/opt/Xenia/dev.xenia.app.png ~/.local/share/icons/hicolor/256x256/apps/
```
