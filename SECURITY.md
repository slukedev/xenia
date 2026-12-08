# Security

Xenia handles people's messages and encryption keys, so security reports get priority.

## Reporting a vulnerability

Please report it privately through GitHub: on the repository's **Security** tab, choose
**Report a vulnerability** (or open
[a new advisory](https://github.com/slukedev/xenia/security/advisories/new)). Don't open a public
issue, pull request or discussion for it.

Include what you found, how to reproduce it, and what an attacker could do with it. The fix is
discussed in the private advisory, and you'll be credited there unless you'd rather not be.

## Scope

- The apps and their extensions (`apple/`) and the shared engine (`crates/xenia-core`), Matrix
  and XMPP accounts alike.
- The XMPP engine (`crates/xenia-xmpp`): TLS and sign-in, how it treats what servers and
  contacts send, file downloads and uploads, and encrypted files (`aesgcm://`).
- OMEMO (`crates/xenia-omemo`): key storage, trust decisions, and anything that would let a
  message go out unencrypted in an encrypted conversation or be read by a device it wasn't
  meant for.
- The push gateway (`services/push-gateway`), including the XMPP relay endpoint that checks the
  signed wake-ups from push app servers such as Quark's.
- The vendored code in `third_party/` (libsignal and xmpp-parsers), including our patches to it.
  If a problem is in upstream's code as well, report it here and to upstream: Signal at
  [security@signal.org](mailto:security@signal.org), xmpp-rs through
  [its repository](https://gitlab.com/xmpp-rs/xmpp-rs).
- Problems in the Matrix Rust SDK itself belong with
  [its maintainers](https://github.com/matrix-org/matrix-rust-sdk/security), and problems in
  Quark, its push app server included, with
  [Quark's](https://github.com/slukedev/quark/security/advisories/new).
  If you're not sure where something lives, report it here and it'll be passed on.
- The scripts in `scripts/dev/` and the local Quark setup in the README only drive local test
  servers and aren't meant to be secure.

## Supported versions

Fixes go into the latest release.
