# Contributing to Xenia

Thanks for helping. Bug reports, fixes and features are all welcome. For anything large (a new
screen, a change to how the core and the apps talk), open an issue first so we can agree on the
shape before you build it.

Be kind and assume good intent. The [Contributor Covenant](https://www.contributor-covenant.org/version/2/1/code_of_conduct/)
applies here.

## What you need

- A Mac with Apple silicon (the apps build for arm64 only) and **Xcode 27**.
- **Rust** through [rustup](https://rustup.rs), 1.96 or later, with the Apple targets:

  ```bash
  rustup target add aarch64-apple-ios aarch64-apple-ios-sim
  ```

- **XcodeGen**, which writes the Xcode project from `apple/project.yml`: `brew install xcodegen`.
- **Node 22**, for the test server's scripts and the push gateway.
- For the local Matrix server: [uv](https://docs.astral.sh/uv/) (`brew install uv`), or Python
  3.10 or later. `scripts/dev/homeserver.sh` installs Synapse with it the first time it runs, into
  `~/.cache/matrix-client/synapse`.
- For XMPP: a checkout of [Quark](https://github.com/slukedev/quark), built with the same Rust,
  and [mkcert](https://github.com/FiloSottile/mkcert) (`brew install mkcert`) for a certificate
  the apps trust.

You don't need `protoc`: the vendored libsignal ships its generated protobuf code
(`third_party/libsignal/README.md` says how to regenerate it).

## Building

```bash
scripts/dev/homeserver.sh             # Synapse on http://localhost:8008
node scripts/dev/seed-homeserver.mjs  # test accounts and conversations
cd apple && xcodegen                  # generates Xenia.xcodeproj
open Xenia.xcodeproj                  # run "Xenia macOS" or "Xenia iOS"
```

Xcode builds the Rust core as the first step of every build, so there's nothing to run by hand.
The first build takes a few minutes. Debug builds start at `localhost:8008`; sign in as `luke`
with the password in `scripts/dev/seed-homeserver.mjs`.

Your Apple developer team stays out of the repository: copy `apple/Local.xcconfig.example` to
`apple/Local.xcconfig` (git ignores it), set your team ID and a bundle ID your team owns, and run
`xcodegen` again. Xenia's push gateway only delivers to Xenia's own bundle ID, so builds under
yours notify while the app runs. On the simulator, run the local gateway with
`XENIA_BUNDLE_ID=<your bundle ID> node scripts/dev/push-gateway.mjs` to test pushes.

Run `xcodegen` whenever you add, move or remove a Swift file. The Xcode project itself isn't
committed.

### Quark for XMPP

The README's [Getting started](README.md#xmpp) has the whole setup: build Quark, give it a
certificate for `localhost` from mkcert, write a small `target/quark-dev/quark.toml` and start
it from the repository's root. Then make accounts with `quark ctl`, which reads one JSON request
from stdin and prints the answer:

```bash
echo '{"cmd":"account.create","args":{"host":"localhost","user":"maya","password":"a long password"}}' \
  | ../quark/target/release/quark --config target/quark-dev/quark.toml ctl
```

Sign in to Xenia as `maya@localhost`. To chat from the other side, sign in to the same server
with any XMPP app, or add a second account in Xenia. Quark's settings change live with
`settings.set` through `quark ctl`; its `docs/config.md` and `docs/admin-api.md` list them.

### TestFlight

```bash
scripts/apple/testflight.sh             # archives both apps and uploads them to App Store Connect
scripts/apple/testflight.sh ios         # just the iPhone app
scripts/apple/testflight.sh --no-upload # signs and exports to target/testflight, uploads nothing
```

It signs with the team in `apple/Local.xcconfig` and uploads as the account signed in to Xcode,
or with an App Store Connect API key when `ASC_KEY_PATH`, `ASC_KEY_ID` and `ASC_ISSUER_ID` are
set. Xcode picks each upload's build number, so there's nothing to bump. The app record has to
exist in App Store Connect first, under the bundle ID being built.

## Tests

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
xcodebuild test -project apple/Xenia.xcodeproj -scheme "Xenia macOS"
(cd services/push-gateway && npm test)
```

The XMPP tests in `crates/xenia-xmpp` and `crates/xenia-core` start real Quark servers, one per
test on free loopback ports. Point `QUARK_BIN` at a release build:

```bash
(cd ../quark && cargo build --release --locked --bin quark)
QUARK_BIN=../quark/target/release/quark cargo test --workspace
```

Without a binary there, they print a note and pass without running, so run them yourself for
anything that touches XMPP. The OMEMO interop test against Gajim's implementation runs when
`XENIA_OMEMO_INTEROP_PYTHON` names a Python with `oldmemo[xml]` installed; see
`crates/xenia-omemo/README.md`. Run it for any change to `xenia-omemo` or `third_party/libsignal`.

CI runs clippy, `cargo fmt --check`, `cargo test -p xenia-core` (without Quark), the push
gateway's tests and a build of the Mac app. New rules in the core come with tests in the same
file; new copy comes with a test in `apple/Tests/CopyTests.swift` when its wording depends on
data (counts, names, lists).

## How the code is organized

Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) first. Four rules matter most:

- **Decisions live in Rust.** If both platforms would write the same `if`, it belongs in
  `crates/xenia-core`, and the apps receive records that are ready to draw.
- **Words live in Swift.** The core never builds a sentence. Every string a person reads is in
  `apple/Shared/Copy/` (or `SettingsCopy.swift` for Settings), never inline in a view. Use
  formatters for lists, counts, dates and sizes instead of joining strings.
- **Platform services come in through traits** such as `SecretStore`. The core never calls a
  platform API.
- **Networks stay behind `NetworkAccount`.** The app works with accounts, `ConversationRef`s
  and each account's capabilities, and goes through `Messenger::matrix` only for what just
  Matrix has. What a network can't do is a capability flag the app checks, and calls to it fail
  with `XeniaError::Unsupported`. XMPP protocol work goes in `crates/xenia-xmpp` and OMEMO in
  `crates/xenia-omemo`; the core's `networks/xmpp` maps them onto the shared records.

## Style

- Rust: `cargo fmt` (settings in `rustfmt.toml`) and `cargo clippy` with no warnings.
- Swift: Swift 6 with strict concurrency. Match the code around you: its naming, its structure,
  how much it comments.
- Treat everything from the network as hostile: bound sizes, validate addresses and ids, and
  never log message text, keys, tokens or passwords (xenia-xmpp has a test for its logs).
- Leave `third_party/` as upstream wrote it, apart from the changes its READMEs describe. Add
  any new one to that README, and for libsignal also as a file in `patches/`.
- Comments are few and short, and explain why, not what. No commented-out code or leftover
  logging.
- Copy reads like Apple wrote it: plain, specific, and in sentence case. Errors say what happened
  and what to do next.
- Mind the details: light and dark, larger text sizes, VoiceOver labels, Reduce Motion, and
  nothing animating while the app is idle.

## Pull requests

1. Fork the repository and make a branch from `main`.
2. Keep each pull request to one change. Refactors go in their own.
3. Write commit messages as a short imperative sentence ("Add read receipts to threads").
4. Fill in the template: what changes, why, and how you tested it. Screenshots for anything
   visible, on iPhone and Mac if both changed.
5. Make sure CI passes.

By contributing, you agree that your work is released under the [GNU General Public License v3.0](LICENSE).
