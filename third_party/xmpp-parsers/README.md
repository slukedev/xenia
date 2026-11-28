# Vendored xmpp-parsers

The XMPP stanza types tokio-xmpp (and so `crates/xenia-xmpp`) builds on, copied from
crates.io with one fix. It is vendored because the fix changes how tokio-xmpp's stream
management behaves and there is no release with it yet. The workspace's `[patch.crates-io]`
points every `xmpp-parsers` dependency here.

| Crate          | Version | Upstream                                                     |
| -------------- | ------- | ------------------------------------------------------------ |
| `xmpp-parsers` | 0.23.0  | xmpp-rs `parsers/`, commit `1710a6f99edd18cd926a2dc5d14ec532a2a6ad72` |

Only `src/`, `Cargo.toml` and `LICENSE` were copied. The commit that adds this directory
holds them exactly as published, so `git diff` against it shows the change.

## The fix

`sm::Failed::h` is optional in XEP-0198 (a server that can't resume a session may not know
how many stanzas it handled), and its type is `Option<u32>`, but its attribute wasn't marked
`default`, so a `<failed xmlns='urn:xmpp:sm:3'/>` without `h` failed to parse. tokio-xmpp
then took the stream for broken and tried to resume the same session again at once, forever:
Quark answers a resumption it can't do (the session was taken over, or the server restarted)
without `h`, so the app reconnected hundreds of times a second. `h` is now
`#[xml(attribute(default))]`, with a test. Report upstream and drop this directory once a
release has it.

`rustfmt.toml` keeps upstream's formatting, so the sources stay as published.
