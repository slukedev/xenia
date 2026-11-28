# xenia-xmpp

Xenia's XMPP engine: one account's connection, contacts, chats, group chats, files and local
history, built on [tokio-xmpp](https://crates.io/crates/tokio-xmpp) and
[xmpp-parsers](https://crates.io/crates/xmpp-parsers). It has no UniFFI dependency; xenia-core
adapts it to the apps.

```rust
let mut config = AccountConfig::new(data_dir, BareJid::new("me@example.org")?, secrets);
let account = XmppAccount::open(config).await?;
account.set_password("…")?;          // into the host's SecretStore, never the database
account.connect().await?;            // InvalidCredentials, CertificateInvalid, ServerUnreachable…
let mut events = account.subscribe(); // XmppEvent: connection, roster, messages, typing, rooms…
account.send_message(&bob, "hi", SendOptions::default()).await?;
let page = account.messages(&bob, None, 50).await?;
```

## What it does

- **Connection.** SRV for `_xmpps-client` and `_xmpp-client` (direct TLS preferred), TLS 1.2+
  with rustls (ring) and the OS trust store through rustls-platform-verifier, or a verifier the
  host injects. SCRAM-SHA-256-PLUS (tls-exporter, TLS 1.3) first, PLAIN only inside TLS.
  Plaintext only to loopback when a test asks. Stream management with resumption, reconnects
  with jittered exponential backoff, and `pause()`, `resume()`, `network_changed()` and
  `set_active()` for the app's lifecycle and network monitor. Fatal failures (wrong password,
  bad certificate) stop retrying until a new password or a network change.
- **Contacts.** Roster with versioning, presence, subscription requests, blocking, nicknames
  (PEP and vCard4), avatars (PEP, vCard photo fallback), service discovery with entity caps.
- **Chats.** Carbons, archive catch-up after every connect and older pages on demand, stanza-id
  deduplication, receipts, read markers, typing, corrections, retractions, reactions, replies
  with fallbacks, files by HTTP upload and out-of-band links.
- **Group chats.** Join, create (instant or configured), leave, occupant ids, room archives,
  self-ping, direct and mediated invitations, subjects, moderation, bookmarks.
- **Onboarding.** In-band registration with data forms and invite tokens, roster invites,
  parsing of `xmpp:` and https invite links from QR codes, our own contact link.
- **Push.** `enable_push` / `disable_push` for an app server.
- **Storage.** A per-account SQLite file (WAL) on its own thread with numbered migrations:
  roster, conversations, messages with their states, archive cursors, bookmarks, an outbox
  that resends what the server hasn't acknowledged. Avatars as files beside it.
- **Encryption boundary.** `omemo::EncryptionProvider` for an OMEMO implementation, with PEP
  access (`pep_publish`, `pep_items`, `pep_retract`). No cryptography here.

Everything from the network is treated as hostile: sizes are bounded (`limits`), addresses and
ids validated, file names sanitized, carbons accepted only from our own account, archive
results only from the archive asked, edits and retractions only from the original author (or a
room's moderation, announced by the room), links only over https.

tokio-xmpp logs stanzas through the `log` crate at trace level; keep that off in builds people use.

## XEPs

| XEP | | XEP | |
|---|---|---|---|
| 0004 Data Forms | registration, rooms, archives | 0198 Stream Management | acks, resumption |
| 0030 Service Discovery | both ways | 0199 Ping | keepalive, liveness |
| 0045 Multi-User Chat | | 0249 Direct MUC Invitations | |
| 0050 Ad-Hoc Commands | invite links | 0280 Message Carbons | |
| 0059 Result Set Management | archive paging | 0308 Last Message Correction | |
| 0066 Out of Band Data | | 0313 Message Archive Management | `mam:2`, `#extended` |
| 0077 In-Band Registration | | 0333 Chat Markers | |
| 0084 User Avatar | | 0334 Message Processing Hints | |
| 0085 Chat State Notifications | | 0352 Client State Indication | |
| 0115 Entity Capabilities | | 0357 Push Notifications | enable/disable |
| 0153 vCard-Based Avatars | read | 0359 Unique and Stable Stanza IDs | |
| 0163 Personal Eventing | | 0363 HTTP File Upload | |
| 0172 User Nickname | | 0368 SRV records for XMPP over TLS | |
| 0184 Message Delivery Receipts | | 0379 Pre-Authenticated Roster Subscription | |
| 0191 Blocking Command | | 0390 Entity Capabilities 2.0 | |
| 0292 vCard4 over XMPP | names | 0401 Easy User Onboarding | |
| 0402 PEP Native Bookmarks | | 0410 MUC Self-Ping | |
| 0421 Occupant Identifiers | | 0424 Message Retraction | |
| 0425 Moderated Message Retraction | | 0428 Fallback Indication | |
| 0444 Message Reactions | | 0461 Message Replies | |

## Tests

```sh
cargo test -p xenia-xmpp
```

Unit tests cover the pure rules (deduplication, authorship checks, sanitizers, migrations, link
parsing, SASL choice, SRV order, the nonza injector). The integration tests in `tests/` start a
real Quark server per test on free loopback ports, with a
certificate from a throwaway CA that the accounts trust through the injectable verifier, so TLS
is checked for real. Build Quark first:

```sh
(cd /path/to/quark && cargo build --release --locked --bin quark)
QUARK_BIN=/path/to/quark/target/release/quark cargo test -p xenia-xmpp
```

`QUARK_BIN` defaults to `/home/user/quark/target/release/quark`; when there's no binary there,
the integration tests print a note and pass without running.
