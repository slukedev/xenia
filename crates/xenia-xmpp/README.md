# xenia-xmpp

Xenia's XMPP engine: one account's connection, contacts, chats, group chats, files, end-to-end
encryption and local history, built on [tokio-xmpp](https://crates.io/crates/tokio-xmpp),
[xmpp-parsers](https://crates.io/crates/xmpp-parsers) and [xenia-omemo](../xenia-omemo). It has
no UniFFI dependency; xenia-core adapts it to the apps.

```rust
let mut config = AccountConfig::new(data_dir, BareJid::new("me@example.org")?, secrets);
let account = XmppAccount::open(config).await?;
account.set_password("…")?;          // into the host's SecretStore, never the database
account.connect().await?;            // InvalidCredentials, CertificateInvalid, ServerUnreachable…
let mut events = account.subscribe(); // XmppEvent: connection, roster, messages, typing, rooms…
account.send_message(&bob, "hi", SendOptions::default()).await?; // OMEMO when bob has devices
let page = account.messages(&bob, None, 50).await?;
```

## What it does

- **Connection.** SRV for `_xmpps-client` and `_xmpp-client` (direct TLS preferred) through
  hickory, or an `SrvResolver` the host supplies (on iOS one backed by dnssd, since there's no
  resolv.conf); without records, direct TLS on 5223 then STARTTLS on 5222 (XEP-0368 order).
  TLS 1.2+ with rustls (aws-lc-rs) and the OS trust store through rustls-platform-verifier, or a
  verifier the host injects. SCRAM-SHA-256-PLUS (tls-exporter, TLS 1.3) first, PLAIN only
  inside TLS. Plaintext only to loopback when a test asks. Stream management with resumption,
  reconnects with jittered exponential backoff, and `pause()`, `resume()`, `network_changed()`
  and `set_active()` for the app's lifecycle and network monitor. Fatal failures (wrong
  password, bad certificate) stop retrying until a new password or a network change.
- **Contacts.** Roster with versioning, presence, subscription requests, blocking, nicknames
  (PEP and vCard4), avatars (PEP, vCard photo fallback; `remove_avatar` publishes empty
  metadata and takes the photo out of the vCard, keeping the rest), service discovery with
  entity caps,
  and `peer_features()`: what a contact's online devices support (reactions, receipts,
  markers, corrections, retractions, replies, OMEMO), asked lazily and cached by caps hash once
  the answer verifies.
- **Chats.** Carbons, archive catch-up after every connect and older pages on demand, stanza-id
  deduplication, receipts, read markers, typing, corrections, retractions, reactions, replies
  with fallbacks. `set_send_receipts(false)` keeps delivery receipts and read markers home;
  `mark_read` still marks read here and on our other devices (see Read positions).
- **Read positions.** How far each conversation is read follows the account to its other
  devices (XEP-0490, Message Displayed Synchronization), whatever `set_send_receipts` says:
  it's no one else's business. A private PEP node, `urn:xmpp:mds:displayed:0`, set up like the
  marks node below, holds one item per conversation named by its address, with the stanza-id
  of the last message read as the archive holding the conversation gave it (our server's for
  chats, the room's for group chats). `mark_read` saves the position first and sends it a
  moment later when connected (a quick run of reads makes one publish per conversation), or
  after the next connect. Other devices' positions arrive as they happen (`+notify`) and all at
  once after a connect, before the archives catch up: everything up to the message they name
  is read, and a position naming a message not fetched yet applies when it arrives. A position
  read further here and not sent yet stays. `Conversation::last_read_ms` says how far that is.
- **Search.** `search_archive` asks our own archive by words when the server offers it
  (XEP-0431, `can_search_archive`), newest first, without storing the results (one far back
  would leave a gap in the history). Group chat, encrypted, correction and retraction messages
  are left out; `message_by_archive_id` finds a stored copy.
- **Marks.** Pins, their order and marked-unread per conversation (`ConversationMark`,
  `set_conversation_mark`, `conversation_marks`), synced across the account's devices through
  a private PEP node, `urn:xenia:pins:0` (whitelist access, `max_items=max`,
  `send_last_published_item=never`, reconfigured on `precondition-not-met`), one item per
  conversation named by its address. A change is saved first and sent when connected; one made
  offline waits (`dirty`) and goes after the next connect, before the server's items replace
  the rest. Our other devices hear changes as they happen (`+notify`). `mark_read` clears
  marked-unread.
- **End-to-end encryption.** OMEMO 2 and OMEMO 0.3 (see below).
- **Files.** HTTP upload (XEP-0363) with file metadata (XEP-0446 in XEP-0447) and an
  out-of-band link (XEP-0066); in encrypted conversations the file is encrypted with
  AES-256-GCM while it streams up and shared as `aesgcm://` (XEP-0454). Received metadata
  (name, type, size, description) is read before downloading. `download_to()` streams to a
  path the app chooses, https only, with a size cap and progress, decrypting `aesgcm://` on the
  way; the file appears only complete and authenticated.
- **Group chats.** `find_room_service` finds the server's MUC service. Join, create (instant or configured, with a password), leave, occupant ids,
  room archives, self-ping, direct and mediated invitations, subjects, moderation, bookmarks.
  Invitations are kept in the database until answered (`room_invitations`,
  `accept_room_invitation`, `decline_room_invitation`), across restarts, their passwords in
  the secret store; ones that came while away arrive from the archive as invitations, not
  messages (except ones older than 14 days, and ones to rooms already joined or bookmarked).
  Owners rename a room for everyone (`is_room_owner`, `rename_room`: only
  `muc#roomconfig_roomname` is submitted), and occupants learn new names from status 104.
  Private messages to an occupant are their own conversation (`ConversationKind::Private`,
  keyed by `room@service/nick`), marked so the server doesn't copy them to our other devices,
  and copies that arrive anyway are ignored (XEP-0280 §6). Read markers go to private rooms of
  up to 50 people, and my message counts as displayed when anyone there marks it (at most 100
  messages per marker). Room passwords live in the host's `SecretStore` and in the private
  bookmark (XEP-0402), never in the database.
- **Outbox.** What I send is stored at once and resent on every new session until the server
  confirms it. After `Timeouts::outbox_expiry` (a day by default) it shows as
  `SendState::Failed`; `retry_message()` sends it again with the same ids.
- **Onboarding.** In-band registration with data forms and invite tokens, roster invites,
  parsing of `xmpp:` and https invite links from QR codes, our own contact link.
- **Push.** `enable_push` / `disable_push` for an app server, and registering with one:
  `find_push_app_server` looks among the server's components for a `pubsub/push` identity
  offering `register-push-apns` (Quark's on `push.<domain>`), `register_apns` sends the
  XEP-0050 command (token, device id, topic, environment and the app's own `account` label)
  and returns the node and secret to enable, `unregister_apns` forgets the device.
- **Storage.** A per-account SQLite file (WAL) on its own thread with numbered migrations:
  roster, conversations with their encryption choice, messages with their states and sending
  device, archive cursors, bookmarks, group invitations, conversation marks, device lists, the
  caps cache, the outbox. The OMEMO keys
  are in their own file beside it (`omemo.sqlite3`); `sign_out()` deletes both, the avatars,
  and the password and room passwords in the secret store.

Everything from the network is treated as hostile: sizes are bounded (`limits`), addresses and
ids validated, file names sanitized, carbons accepted only from our own account, archive
results only from the archive asked, edits and retractions only from the original author (or a
room's moderation, announced by the room), links only over https, and in encrypted messages
only what was encrypted (a file link beside the ciphertext is ignored).

## OMEMO

OMEMO 2 (`urn:xmpp:omemo:2`) and OMEMO 0.3 (`eu.siacs.conversations.axolotl`, what
Conversations, Monal and Dino speak; Gajim speaks both).

- After every new session this device joins both device lists under the same id (merged with
  whatever is there; a node another client configured otherwise is made public again) and both
  bundles are published, all `access_model=open`. OMEMO 2's bundles are items of one node,
  `urn:xmpp:omemo:2:bundles`, each named by its device id, with `max_items=max`. A bundle is
  published again when one of its one-time prekeys is used up and after the daily housekeeping.
- We advertise `+notify` for both device list nodes, so contacts' lists are pushed to us;
  they're cached in the database and fetched when missing.
- A message uses OMEMO 2 when every device it's for (the recipients' and my other ones) has it.
  Otherwise devices with OMEMO 0.3 get 0.3 and devices with only OMEMO 2 get OMEMO 2, in the
  same message. `EncryptionState::On { version }` says which a conversation uses. OMEMO 2
  encrypts an SCE envelope (XEP-0420) whose `from` and `to` are checked on receipt.
  `AccountConfig::omemo2 = false` makes a device speak OMEMO 0.3 only, for tests.
- A one-to-one chat is encrypted by default when the contact has published devices, and stays
  encrypted after its first encrypted message. `set_encryption()` keeps the person's choice.
  Members-only rooms that show real addresses encrypt for every member and occupant. Public and
  semi-anonymous rooms, and private messages in rooms, report `EncryptionState::Unavailable`.
- Never a silent downgrade: in an encrypted conversation a message that can't be encrypted is
  not sent, and `send_message` fails with `XmppError::Encryption`: `NoDevices`,
  `NoUsableDevices`, `DeviceListUnavailable`, or `UndecidedDevices` listing the new devices
  for the person to accept (`trust_device`), verify (`verify_device`) or reject
  (`distrust_device`).
- Trust is Blind Trust Before Verification: new devices are trusted until the person verifies
  one device of the account; after that new devices are undecided. Messages from undecided or
  rejected devices still show, flagged (`MessageEncryption::from_untrusted_device`).
- Live messages, carbons and archive results decrypt alike. Each message decrypts once: a
  replay (the archive copy of a live message) keeps the text stored the first time. A new
  session, and the first message of a long one-sided chain, get an empty message back. A broken
  OMEMO 0.3 session, or an OMEMO 2 message with no session, is rebuilt and the sender told with a
  key-transport message, which shows nothing. Other OMEMO 2 decryption errors wait for
  `reset_omemo_session`, as OMEMO 2 requires.
  What can't be decrypted is kept as a message with `encryption.failed`.

## Logs

The engine's own logs never hold message text, keys, tokens or passwords (a test checks it at
trace level). tokio-xmpp logs every stanza it reads and writes through the `log` crate at trace
level; this crate turns on `log`'s `release_max_level_info`, which compiles those records out of
every release build that links it, and xenia-core's logger caps `tokio_xmpp` at info in release
builds whatever `XENIA_LOG` says. Debug builds keep them for development.

## XEPs

| XEP | | XEP | |
|---|---|---|---|
| 0004 Data Forms | registration, rooms, archives | 0198 Stream Management | acks, resumption |
| 0030 Service Discovery | both ways | 0199 Ping | keepalive, liveness |
| 0045 Multi-User Chat | private messages too | 0249 Direct MUC Invitations | |
| 0050 Ad-Hoc Commands | invite links | 0280 Message Carbons | |
| 0059 Result Set Management | archive paging | 0308 Last Message Correction | encrypted too |
| 0060 Publish-Subscribe | publish options, node configuration | 0313 Message Archive Management | `mam:2`, `#extended` |
| 0066 Out of Band Data | | 0333 Chat Markers | rooms too |
| 0077 In-Band Registration | | 0334 Message Processing Hints | |
| 0084 User Avatar | removal too | 0352 Client State Indication | |
| 0085 Chat State Notifications | | 0357 Push Notifications | enable/disable |
| 0103 URL Address Information | file sources | 0359 Unique and Stable Stanza IDs | |
| 0115 Entity Capabilities | peer features cache | 0363 HTTP File Upload | |
| 0153 vCard-Based Avatars | read | 0368 SRV records for XMPP over TLS | with fallback ports |
| 0163 Personal Eventing | | 0379 Pre-Authenticated Roster Subscription | |
| 0172 User Nickname | | 0380 Explicit Message Encryption | sent |
| 0184 Message Delivery Receipts | | 0384 OMEMO Encryption | 0.3 and 0.9 (OMEMO 2) |
| 0191 Blocking Command | | 0390 Entity Capabilities 2.0 | advertised |
| 0292 vCard4 over XMPP | names | 0401 Easy User Onboarding | |
| 0402 PEP Native Bookmarks | with passwords | 0410 MUC Self-Ping | |
| 0421 Occupant Identifiers | | 0424 Message Retraction | |
| 0425 Moderated Message Retraction | | 0428 Fallback Indication | |
| 0444 Message Reactions | | 0446 File Metadata Element | |
| 0447 Stateless File Sharing | url-data sources | 0454 OMEMO Media Sharing | `aesgcm://` |
| 0461 Message Replies | | 0431 Full Text Search in MAM | own archive |
| 0490 Message Displayed Synchronization | receipts off too | 0420 Stanza Content Encryption | for OMEMO 2 |

## Tests

```sh
cargo test -p xenia-xmpp
```

Unit tests cover the pure rules (deduplication, authorship checks, sanitizers, migrations, link
parsing, SASL choice, SRV order and fallback, the nonza injector, streamed AES-GCM against
aes-gcm, file metadata, caps verification, device list parsing, marks and invitations in the
database, mark and read position parsing, read positions in the database, archive search
queries and which results count). The integration tests in
`tests/` start a real Quark server per test on free loopback ports, with a certificate from a
throwaway CA that the accounts trust through the injectable verifier, so TLS is checked for
real. `tests/omemo.rs` covers encryption end to end (OMEMO 2 between Xenia accounts, a device
with only OMEMO 0.3 bringing a chat back to 0.3, second devices and carbons, archives, trust,
broken and lost sessions and resets, files, private rooms); `tests/gajim.rs` OMEMO 2 and 0.3 with
Gajim's stack (slixmpp-omemo) as the other account, when `XENIA_OMEMO_INTEROP_PYTHON` names a
Python that has it; `tests/engine.rs` private messages, room
passwords, the outbox, SRV discovery, peer features, conversation marks across devices and
removing the avatar; `tests/chat.rs` also receipts turned off, read positions across devices
(live, after reconnecting, and read offline) and searching the archive by words;
`tests/groups.rs` also invitations across a restart (one arriving from the archive), renaming
as owner and a room's read position; `tests/logging.rs` what the logs may hold. Build Quark first:

```sh
(cd /path/to/quark && cargo build --release --locked --bin quark)
QUARK_BIN=/path/to/quark/target/release/quark cargo test -p xenia-xmpp
```

`QUARK_BIN` defaults to `/home/user/quark/target/release/quark`; when there's no binary there,
the integration tests print a note and pass without running.

Other crates' tests use the same servers through the `testkit` feature
(`xenia_xmpp::testkit::TestServer`, with sign-up modes and Quark's push app server, and
`PushGateway`, a stand-in for Xenia's gateway that keeps the wake-ups it gets). xenia-core
enables it as a dev-dependency only.

The workspace patches `xmpp-parsers` (`third_party/xmpp-parsers`): a stream management
`<failed/>` without `h`, which Quark sends when a session can't be resumed, didn't parse, and
tokio-xmpp kept retrying the resumption. `tests/engine.rs` checks a session taken over by
another process starts afresh once.
