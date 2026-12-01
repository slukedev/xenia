# Bringing Xenia to another platform

Everything that isn't drawing lives in `xenia-core`, so a new platform is a new UI over the
same engine, with every network the core speaks (Matrix and XMPP today). The crate already builds
as a `staticlib` (Apple), a `cdylib` (Android and anything that loads a shared library) and a
plain Rust `lib` (Rust front ends).

The app holds one `Messenger` for its whole life. It owns every account, and everything it hands
over is the same for every network: `AccountInfo` (with each account's `AccountCapabilities`),
`ListState` and its `ConversationList`s, `ConversationSummary`, `TimelineRow`,
`IncomingMessage`, `EncryptionState`. A conversation is always a `ConversationRef` (an account
and the network's own ID), and what only Matrix has is on `MatrixAccount`, from
`Messenger::matrix(account)`.

What each platform provides:

1. **A `SecretStore`** for the accounts' registry and sessions, and XMPP passwords: Keystore
   (Android), Credential Manager (Windows), Secret Service through `libsecret` (Linux).
2. **A `MessengerListener`** that hops to the UI thread in order and updates the platform's
   state: `on_accounts_changed`, `on_list_changed`, `on_incoming_message`, and for Matrix
   accounts `on_encryption_changed` and `on_verification_request`.
3. **Words** for the core's enums: `Body`, `Note`, `RoomPreview`, `XeniaError`, `BackupStatus`,
   `Network`, `ConnectionState`, `SignOutReason`, `CategorySuggestion`. `apple/Shared/Copy/` is
   the reference; strings belong in the platform's localization files.
4. **Only what each account can do.** Show a feature when the account's capabilities say so;
   anything else fails with `XeniaError::Unsupported`.
5. **Its own shapes.** Xenia's rows arrive laid out (runs, headers, delivery), but the app decides
   what a bubble, a list and a sheet look like on that platform.

## Android (Kotlin + Jetpack Compose)

```bash
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk
cargo ndk -t arm64-v8a -t x86_64 -o android/app/src/main/jniLibs build -p xenia-core --release
cargo run -p uniffi-bindgen -- generate \
  --library target/aarch64-linux-android/release/libxenia_core.so \
  --language kotlin --out-dir android/core/src/main/kotlin
```

The generated Kotlin uses JNA and coroutines: `Messenger.timeline(...)` is a `suspend fun`.
Implement `MessengerListener` with a `MutableStateFlow` per value and collect them in Compose.
TLS uses rustls with `rustls-platform-verifier` for both networks (the Matrix SDK and
xenia-xmpp). On Android it trusts the system's certificates only once it's initialized with the
app's context from JNI and its Android component is in the Gradle build (the Matrix SDK's FFI
crate shows how).

XMPP finds servers through SRV records. A platform can pass its own lookup as
`ClientConfig.srv_resolver` (the Apple apps use dnssd, since iOS doesn't let the core read the
system's DNS settings); without one, the core uses hickory, which reads the system's resolver
configuration. Where neither finds records, Xenia connects to the domain itself on ports 5223
and 5222, so check that servers which rely on SRV records are found on the new platform.

## Windows (WinUI 3)

Two good routes:

- **C# with WinUI 3:** generate bindings with
  [uniffi-bindgen-cs](https://github.com/NordSecurity/uniffi-bindgen-cs) against
  `xenia_core.dll` (`cargo build -p xenia-core --release --target x86_64-pc-windows-msvc`).
- **Rust with windows-rs:** depend on `xenia-core` as a Rust crate and call it directly; no
  bindings needed.

## Linux (GTK 4 / libadwaita)

Depend on `xenia-core` directly from a gtk-rs app. `Messenger`, `TimelineController` and every
record are plain Rust types; implement the listener traits on types that send to a
`glib::MainContext` channel, and keep the core's async calls on its own runtime (they already
are). Use `libsecret` for the `SecretStore`.

## Checklist for a new platform

- [ ] Secret store, listener bridge, and the words for every enum.
- [ ] Add Account for each network (Matrix with the live server check, XMPP with an address and
      password, Create Account and invitation links or QR codes), restore, sign in again, remove
      with its warning.
- [ ] Settings > Accounts (name, color, symbol, category, order) and Organize: Together with the
      category buttons, and By Account with a page per account.
- [ ] The lists: filters (All, Unread, Pinned; Chats, Rooms or both), find, archive, invites,
      the context menu, each row's account badge.
- [ ] Conversation: rows, composer with mentions, replies, edits, reactions, attachments.
- [ ] Threads, search, new message and group, browse rooms, details.
- [ ] Settings: accounts, notifications, privacy, and for Matrix chat backup and devices.
- [ ] For XMPP: each conversation's devices with their fingerprints and trust, the New Devices
      question when `XeniaError::UndecidedDevices` holds up a send, and the account's contact
      code.
- [ ] Notifications from `on_incoming_message`, with reply and mark as read.
- [ ] Sharing into Xenia from other apps: the platform's share target opens the session with
      `open_share_session` and sends through `ShareSession::prepare` and `PendingShare::send`.
      What comes back `HandedOff` goes out when the app's accounts connect; a running app sends
      it at once when told, through `Messenger::send_handed_off` (Apple uses the Darwin
      notification `dev.xenia.outbox`).
