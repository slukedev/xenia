<p align="center">
  <img src="docs/images/icon.png" width="128" height="128" alt="Xenia's app icon">
</p>

<h1 align="center">Xenia</h1>

<p align="center"><strong>All your chats in one app.</strong></p>

<p align="center">A <a href="https://matrix.org">Matrix</a> and <a href="https://xmpp.org">XMPP</a> messenger for iPhone and Mac, with one Rust engine underneath.</p>

<p align="center">TestFlight here: <a href="https://testflight.apple.com/join/2mnCHzFs">https://testflight.apple.com/join/2mnCHzFs</a></p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/mac-multi-account-dark.png">
    <img src="docs/images/mac-multi-account.png" width="820" alt="Xenia on the Mac: every account in one list, with categories and accounts in the sidebar">
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/iphone-together-dark.png">
    <img src="docs/images/iphone-together.png" width="200" alt="Every account in one list on iPhone, with category buttons at the top">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/iphone-by-account-dark.png">
    <img src="docs/images/iphone-by-account.png" width="200" alt="One page per account, with a tab for each account at the bottom">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/iphone-conversation-encrypted-dark.png">
    <img src="docs/images/iphone-conversation-encrypted.png" width="200" alt="An encrypted conversation that names the account the message will be sent from">
  </picture>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/iphone-devices-dark.png">
    <img src="docs/images/iphone-devices.png" width="200" alt="A contact's devices with their fingerprints and trust">
  </picture>
</p>

<p align="center">Mockups of the multi-account design, made without a Mac. Screenshots of the app will replace them.</p>

Add your Matrix and XMPP accounts, as many as you have, and read them as one list or one
account at a time. More networks can follow on the same design. Xenia works with any modern XMPP
server, and especially well with [Quark](https://github.com/slukedev/quark), a Rust XMPP server.

The engine, **xenia-core**, is Rust. It holds every account on the device, signs in and syncs,
merges the conversation lists, turns timelines into ready-to-draw rows, parses rich text,
searches and decides what deserves a notification. Matrix comes from the Matrix Rust SDK, XMPP
from Xenia's own engine (`xenia-xmpp`, on tokio-xmpp) with OMEMO from `xenia-omemo`. Each
platform draws it with its own toolkit: today that's SwiftUI on iPhone and Mac, and Android,
Windows and Linux can follow on the same core (see [docs/PLATFORMS.md](docs/PLATFORMS.md)).

## Features

### Accounts and networks

- **Several accounts at once**, Matrix and XMPP. Settings > Accounts adds, arranges and removes
  them, and gives each a name, color and symbol and, if you like, a category such as Work or
  Personal. With more than one account, each row carries a small badge in its account's color,
  and the message field names the account you're writing from.
- **Together or By Account** (Settings > Organize). Together is one list across every account,
  with your categories as full-width buttons at the top, as in Mail: the chosen one is filled
  with its color and named, the others show their symbol. By Account gives each account its own
  page: on iPhone the accounts are labeled tabs at the bottom, with unread badges and a Search
  button, and you swipe between them. On the Mac the sidebar lists All Messages, your categories
  and each account, which opens into its chats and rooms (⌘1 to ⌘9).
- **XMPP**, through Xenia's own engine: stream management with resumption, carbons, message
  archives (MAM), group chats (MUC) with bookmarks, HTTP upload, reactions, replies, corrections,
  retraction and moderation, delivery receipts and read markers, what you've read synced to your
  other devices (with receipts off too), typing, avatars, blocking and message styling. Sign in with an address and password (the server is found from the
  address), or create an account on a server that allows it, by hand or from an invitation
  link or QR code. Scan Code on iPhone, or Use Invitation on the Mac, also reads contact codes,
  and each account has its own contact code to share. `xmpp:` links open in Xenia. The full
  list of XEPs is in [crates/xenia-xmpp](crates/xenia-xmpp/README.md).
- **Quark.** Xenia's XMPP tests run against Quark, and Quark's push app server (on
  `push.<domain>`) relays wake-ups to Xenia's gateway, so Xenia can notify you while it's
  closed.

### Conversations

- **Filters and find.** The filter menu picks All, Unread or Pinned, and Chats, Rooms or both;
  the filter in effect shows as chips under the title, each removable on its own. Mark All as
  Read is in the same menu. Each list has a find field, and invitations wait at the top with
  Accept and Decline in the row.
- **Archive** a conversation from its row; it waits under Archived above the list, and its
  unread count stops calling for attention.
- **Conversations like Messages.** Bubbles that give as you scroll on iPhone, tails on the last of
  a run, time headers after a pause, big emoji, rich text, mention pills, replies (swipe right on
  iPhone), Tapback-style reactions (double-click or double-tap a message), edits (↑ on the Mac),
  deletes, pins, typing dots, a New Messages line, jump to latest, Delivered and Read.
- **Photos, videos and files** open in Quick Look from the bubble, with every other attachment in
  the conversation a swipe or arrow key away. Photos load over a BlurHash preview, files show
  their kind and size, and audio and voice messages play in the bubble with their waveform. On
  the Mac they drag out to Finder or Mail. Send by pasting or dropping a photo or file on the
  message field (or on a conversation in the Mac sidebar), or with the camera on iPhone.
- **Pins.** Pinned conversations sit above the list as big photos, as in Messages. Drag one to
  reorder them. On Matrix the order is saved with your account, so every device (and other
  Matrix apps) shows the same one; on XMPP it's kept on the device. On the Mac, Control-Tab
  moves through the list.
- **Search Everything** (⌘K) finds conversations, people, words in messages and the app's own
  actions in every account, all from the keyboard. On Matrix it also finds public rooms on your
  server, and merges the server's search for unencrypted rooms with a local encrypted index for
  end-to-end encrypted ones.
- **Search in Conversation** (⌘F) searches one chat. On Matrix it goes back to the very first
  message, including encrypted history this device never downloaded, with filters for who sent
  it, mentions of you, photos, videos, files, links, audio, polls and dates. Typed filters work
  too: `from:maya`, `has:link`, `@me`, `before:2024-05-01`. On XMPP it searches the history this
  device has. On the Mac the results sit beside the conversation and the arrow keys step through
  them.
- **Mentions** are suggested as you type "@" (Tab takes one on the Mac), highlighted when they're
  about you (in XMPP groups, your nickname), and Time Sensitive when they notify. On Matrix
  they're sent as pills with `m.mentions`.
- **Forward** from every message's menu, and text in a bubble can be selected. Matrix messages
  also have Copy Link and Report.
- **Matrix extras.** Threads open over the conversation, the way Messages opens inline replies,
  and every conversation lists its threads (⇧⌘T on the Mac). Your mentions in a room are a click
  away (⇧⌘M): every message that mentions you, newest first, from the server and, for encrypted
  rooms, from this device. Polls start from "+": tap a choice to vote, see who chose what, and
  end the poll if you asked; results can stay hidden until it ends, and a poll can allow several
  answers. Matrix links open in Xenia: a person's opens your chat with them, a room's opens or
  offers to join the room, a message's jumps to the message, and `matrix:` links from other apps
  open Xenia too.

### Encryption

- **Matrix:** end-to-end encryption, cross-signing and key backup through the
  [Matrix Rust SDK](https://github.com/matrix-org/matrix-rust-sdk). Verify by comparing emoji
  with another of your devices or another person. Settings > Devices lists every session and
  verifies, renames or signs out each one.
- **XMPP:** OMEMO 2 and OMEMO 0.3. A conversation uses OMEMO 2 when every device in it has it,
  and OMEMO 0.3 otherwise (what Conversations, Monal and Dino speak), still giving OMEMO 2 to
  devices that have nothing else. A one-to-one chat is encrypted by default once the contact has
  published devices, and members-only groups that show real addresses encrypt for every member.
  A message that can't be encrypted in an encrypted conversation isn't sent in the clear. OMEMO
  0.3 is built on Signal's libsignal v0.74.1, vendored with small patches; OMEMO 2 on RustCrypto's
  primitives. Both are tested against Gajim's OMEMO implementation. Files in encrypted chats are
  encrypted with AES-256-GCM as they upload and shared as `aesgcm://` links.
- **Encrypted or not.** A lock on the name at the top, closed or open, says whether a
  conversation is end-to-end encrypted, and opens its encryption: which protocol protects it
  (Megolm, OMEMO 2 or OMEMO 0.3), with several accounts which account it's sent from, and on XMPP every
  device of the people in it and of yours, with its fingerprint. Accept, verify or refuse each
  device there. A new device holds up a send until you decide on it, and an XMPP chat's
  encryption can be turned off and on.

### Notifications

- **Notifications** that reply and mark as read from the banner, badge the icon with the unread
  count of every account, and follow your settings. On Matrix they also follow your keywords and
  clear once a conversation is read on another device.
- **Push while Xenia is closed**, with no message text in the push: a Matrix server pushes IDs
  only, and an XMPP push server only says that something arrived. A Notification Service
  Extension fetches what arrived and decrypts it on the device, for Matrix and XMPP alike, and
  on iPhone, pulling a notification down shows the conversation and lets you reply there.

### iPhone and Mac extras

- **Share** (iPhone): Xenia is in the share sheet. Send text, links, photos, videos and files to
  a conversation in any account, with a message, and the conversations you write to most are
  suggested in the sheet's top row. Anything too large to upload from the share sheet, or for
  an XMPP account Xenia is running, is handed to Xenia, which sends it at once if it's running
  and otherwise the next time you open it.
- **iCloud** keeps settings the same on every device. With Sign In on Your Other Devices, a new
  Mac or iPhone signs in to your Matrix accounts by itself and unlocks with the recovery key from
  iCloud Keychain.
- **Lock** (iPhone): Require Face ID when you come back, immediately or after a delay, and Hide in
  App Switcher.
- **Shortcuts, Siri and Spotlight**: Send Message, Open Conversation, Search in Xenia, unread
  conversations ("Any new messages in Xenia?") and Mark All as Read as actions. On iPhone, "Send a
  message to Maya on Xenia" works with Siri. Spotlight finds conversations by name, address and
  photo (never their messages), and conversations you write to show up in Siri suggestions.
- **Handoff**: the conversation open on your iPhone continues on your Mac, and back.

## Getting started

You need a Mac with Apple silicon, Xcode 27, Rust (through rustup), XcodeGen and Node.
[CONTRIBUTING.md](CONTRIBUTING.md) lists exact versions and setup.

### Matrix

Everything runs against a local test server:

```bash
scripts/dev/homeserver.sh               # Synapse on http://localhost:8008 (installs it the first time)
node scripts/dev/seed-homeserver.mjs    # accounts, rooms, threads, mentions (safe to rerun)
node scripts/dev/seed-long-history.mjs  # optional: "Family", six years of backdated history
cd apple && xcodegen                    # generates Xenia.xcodeproj
open Xenia.xcodeproj                    # run "Xenia macOS" or "Xenia iOS"
```

Debug builds start with `localhost:8008` and release builds with matrix.org. Sign in as `luke`
with the password in `scripts/dev/seed-homeserver.mjs`. The Xcode build compiles the Rust core for
the platform being built: the first build takes a few minutes, later ones take seconds. Build
output lives in `target/`, which can be a symlink to a roomier disk.

To sign with your own Apple developer team, copy `apple/Local.xcconfig.example` to
`apple/Local.xcconfig`, set your team and a bundle ID it owns, and run `xcodegen` again.

### XMPP

For XMPP, run a local Quark. Build it from a checkout beside this one:

```bash
git clone https://github.com/slukedev/quark ../quark
(cd ../quark && cargo build --release --locked --bin quark)
```

Xenia checks an XMPP server's certificate as it would any other, so give Quark one your Mac
trusts. [mkcert](https://github.com/FiloSottile/mkcert) (`brew install mkcert`) makes one for
`localhost`; for the iOS simulator, add mkcert's root to it as well:

```bash
mkdir -p target/quark-dev/certs
mkcert -install
mkcert -cert-file target/quark-dev/certs/localhost.crt -key-file target/quark-dev/certs/localhost.key localhost
xcrun simctl keychain booted add-root-cert "$(mkcert -CAROOT)/rootCA.pem"   # with a simulator running
```

Then write a small config and start Quark from this repository's root (the paths in it are
relative to where Quark starts):

```bash
cat > target/quark-dev/quark.toml <<'EOF'
[server]
data_dir = "target/quark-dev/data"

[[host]]
domain = "localhost"
admins = ["luke@localhost"]
[host.settings]
sign_up = "open"

[listen]
c2s = ["127.0.0.1:5222"]
c2s_tls = ["127.0.0.1:5223"]
s2s = []
s2s_tls = []
http = ["127.0.0.1:5280"]
https = ["127.0.0.1:5443"]

[tls]
cert_dir = "target/quark-dev/certs"

[http]
public_url = "https://localhost:5443"

[turn]
enabled = false
EOF
../quark/target/release/quark --config target/quark-dev/quark.toml
```

In another terminal, make accounts with `quark ctl`, which takes one JSON request on stdin:

```bash
for user in luke maya; do
  printf '{"cmd":"account.create","args":{"host":"localhost","user":"%s","password":"a long password"}}' "$user" \
    | ../quark/target/release/quark --config target/quark-dev/quark.toml ctl
done
```

In Xenia, choose XMPP on the welcome screen (or Settings > Accounts > Add Account) and sign in
as `luke@localhost` with that password. With `sign_up = "open"`, Create Account makes new
accounts there too. `invite.create` (`{"host":"localhost","role":"member","days":1}`) makes an invite link, and
Quark's [docs/config.md](https://github.com/slukedev/quark/blob/main/docs/config.md) covers the
rest of its settings, including its push app server.

### Test data

The scripts in `scripts/dev/` act as the other people on the Matrix test server, so you can
watch live updates and notifications arrive:

```bash
node scripts/dev/say.mjs maya @luke "Hi"                     # a message from Maya
node scripts/dev/react.mjs maya @luke ❤️                     # a reaction to the newest message (add a number to go further back)
node scripts/dev/send-file.mjs maya @luke photo.jpg "caption"  # a photo, video, audio file or document
VOTES="maya:0 sam:1" node scripts/dev/poll.mjs priya "#book-club" "Next book?" Piranesi Dune
```

`send-file.mjs` takes `--voice` for a voice message and `--name Image` for a name without an
extension. For `poll.mjs`, `HIDDEN=1` hides results until the poll ends and `MULTI=1` allows
several answers.

For push on the simulator, also run `node scripts/dev/push-gateway.mjs`: the server sends it
pushes and it hands them to the simulator, with the same payloads the real gateway sends Apple.
`simctl` skips notification extensions, so the notification shows generic text there;
`-XeniaPushSelfTest "<account id> !room:server $event"` runs the extension's decoding inside
the app instead.

### Launch arguments

Debug builds only:

| Argument | Effect |
| --- | --- |
| `-XeniaDevSignIn user:password` | With no accounts, signs in to the default Matrix server by itself |
| `-XeniaResetSession YES` | Starts with no accounts |
| `-XeniaQuietNotifications YES` | No permission prompt, banners or badge |
| `-XeniaSimulateNewDevice YES` | Forgets this device's accounts and signs in from iCloud Keychain, as a new device would |
| `-XeniaNoCloud YES` | Never signs in from iCloud Keychain |
| `-XeniaPushSelfTest "<account id> !room $event"` | Decodes a Matrix push as the notification extension does, then shows it |
| `-XeniaOpenRoom "Coffee Chat"` | Opens that conversation (by name or ID) once the list loads |
| `XENIA_LOG=debug` (environment) | The core's log level |

## Architecture

The app holds one `Messenger`, which owns every account of every network and works out the
lists across them. The core hands each app records that are ready to draw, the apps supply the
words, and platform services such as the Keychain come in through traits.
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) covers the boundary, accounts and networks, how
data flows, push, storage and the build. [docs/PLATFORMS.md](docs/PLATFORMS.md) covers bringing
Xenia to Android, Windows and Linux.

## Tests

```bash
cargo test --workspace                                               # the core's rules, the account layer, the XMPP
                                                                     # engine and OMEMO
QUARK_BIN=../quark/target/release/quark cargo test --workspace       # also the tests against real Quark servers
XENIA_OMEMO_INTEROP_PYTHON=/tmp/omemo-venv/bin/python \
  cargo test -p xenia-omemo --test interop                           # OMEMO against Gajim's (needs oldmemo[xml], twomemo[xml])
XENIA_OMEMO_INTEROP_PYTHON=/tmp/omemo-venv/bin/python QUARK_BIN=... \
  cargo test -p xenia-xmpp --test gajim                              # the same over Quark, with slixmpp-omemo
xcodebuild test -project apple/Xenia.xcodeproj -scheme "Xenia macOS" # Swift Testing: copy, time formats, sign-in,
                                                                     # lists, polls (or "Xenia iOS" in the simulator)
cargo run -p xenia-core --example smoke -- photo.jpg                 # headless: signs in to the local Synapse, sends
                                                                     # a file, prints what the app hears
(cd services/push-gateway && npm test)                               # the push gateway
```

The Quark tests start a server of their own per test on free loopback ports, so they don't need
the one from Getting started. Without a Quark binary they print a note and pass without running.
[crates/xenia-omemo](crates/xenia-omemo/README.md) shows how to set up the Python for the Gajim
tests (`slixmpp-omemo` too for the one over Quark).

## Project layout

| Path | What's there |
| --- | --- |
| `crates/xenia-core/` | The engine. `messenger/` (every account and every action), `accounts/` (the registry, and the move from one session to accounts), `network.rs` (what a network implements), `networks/` (`matrix.rs`, and `xmpp/`, the adapter over xenia-xmpp), `client.rs` (the Matrix account: session, sync, actions), `lists.rs` and `organize.rs` (the lists across accounts, Together and By Account), `rooms/`, `timeline/` (rows and their layout), `text/` (rich text, mentions, search snippets), `content.rs`, `notifications.rs`, `push.rs`, `share.rs`, `search.rs`, `threads.rs`, `mentions.rs`, `media.rs`, `encryption.rs`. |
| `crates/xenia-xmpp/` | The XMPP engine: one account's connection, contacts, chats, group chats, files, push registration and local history, on tokio-xmpp. |
| `crates/xenia-omemo/` | OMEMO 2 and OMEMO 0.3 for the XMPP engine; 0.3 over the vendored libsignal. |
| `crates/uniffi-bindgen/` | Generates the Swift (and later Kotlin) bindings. |
| `third_party/libsignal/` | Signal's libsignal v0.74.1, vendored with the patches OMEMO 0.3 needs (see its README). |
| `third_party/xmpp-parsers/` | xmpp-parsers 0.23.0, vendored with one stream management fix until a release has it. |
| `apple/project.yml` | The Xcode project, generated by XcodeGen. |
| `apple/XeniaCore/` | The generated Swift bindings, built as a framework. |
| `apple/Shared/` | SwiftUI for both platforms: `App/` (model, navigation, notifications), `Lists/`, `Conversation/`, `Threads/`, `Mentions/`, `Search/`, `Compose/`, `Info/`, `Settings/` (including Accounts and Organize), `SignIn/`, `Design/` (tokens), `Copy/` (every sentence). |
| `apple/iOS/`, `apple/macOS/` | Each platform's shell: the iPhone list and its account pages; the Mac split view, menu bar commands and Settings window. |
| `apple/NotificationService/`, `apple/NotificationConversation/` | The notification extensions: decrypting pushes, and the conversation you see when you pull a notification down. |
| `apple/ShareExtension/` | The share extension (iPhone): sending what other apps share to a conversation. |
| `apple/Tests/` | Swift Testing tests. |
| `apple/Privacy/` | The privacy manifest the app and its extensions ship (required-reason APIs; no tracking, nothing collected). |
| `scripts/apple/` | The Rust build step Xcode runs, and the script that exports the icon's PNGs. |
| `scripts/dev/` | The local homeserver and test data. |
| `services/push-gateway/` | Xenia's push gateway (Vercel): homeserver pushes and XMPP push server wake-ups to Apple. |
| `docs/` | Architecture, other platforms, and the notification filtering request. |

## Known limits

- Push gateway: Xenia's builds push through Xenia's gateway (`services/push-gateway`, on
  Vercel), which holds the APNs key. A fork that ships under its own bundle ID needs its own
  gateway and key; see [its README](services/push-gateway/README.md).
- XMPP push needs the account's server to offer a push app server that relays to Xenia's
  gateway, as Quark's does once the gateway has its relay secret (see
  [the gateway's README](services/push-gateway/README.md#xmpp)). An account on a server without
  one gets no pushes, so Xenia notifies for it only while it runs.
- Forwarding stays within the message's account: a message can't be forwarded to a conversation
  in another account.
- XMPP group names: only a group's owners can rename it for everyone (XEP-0045). Anyone else's
  rename changes only the name they see, and Details says so.
- Vendored libsignal: its post-quantum code (Kyber and SPQR) pulls in `libcrux-sha3`, which
  has open security advisories. OMEMO never reaches those code paths.
- Silencing pushes: without Apple's notification filtering entitlement, a pushed message the
  device's settings keep quiet still lands in Notification Center, silently. See
  [docs/notification-filtering-request.md](docs/notification-filtering-request.md).
- Mac push needs a team-signed build. Local Mac debug builds notify only while Xenia runs
  (Open at Login in Settings keeps it running after a restart).
- Mac notifications while Xenia is quit say only "New Message". macOS 27.2 kills notification
  service extensions in native Mac apps for "sluggish startup" before their code runs (one built
  with Mac Catalyst works). This is a macOS bug, and I've reported it to Apple through Feedback
  Assistant. While Xenia runs, even with its windows closed, notifications show the full message.
- Sharing on the Mac: Xenia isn't in the Mac's share menu yet; the share extension is
  iPhone only.
- Web sign-in: Matrix servers that only allow signing in through their website (OIDC-only)
  aren't supported yet. Xenia says so on the sign-in screen before you try.
- Search history: Search Everything's message index fills as this device receives and
  decrypts messages; on Matrix, Search in Conversation reads further back by walking the
  conversation's history, which takes longer in very long encrypted conversations.
- Mac debug builds are signed to run locally, so they keep the session in a file in the app's
  container instead of the Keychain, and settings sync and iCloud sign-in work in release builds
  only.

## Contributing

Bug reports, fixes and features are welcome. [CONTRIBUTING.md](CONTRIBUTING.md) covers setup,
code style and pull requests. Please report security problems privately, as
[SECURITY.md](SECURITY.md) describes.

## License

Xenia is released under the [GNU General Public License v3.0](LICENSE). The vendored libsignal in
`third_party/libsignal` is under the GNU AGPL v3. Section 13 of the GPL v3 allows combining the
two, and each part keeps its own license; [its README](third_party/libsignal/README.md) explains
how the AGPL's terms are met. `third_party/xmpp-parsers` is under the Mozilla Public License 2.0.

Xenia is an independent project made by me. AI (Opus 5.5) was used to assist me in the development of this app. It isn't made by, affiliated with or endorsed by The Matrix Foundation or the XMPP Standards Foundation.
