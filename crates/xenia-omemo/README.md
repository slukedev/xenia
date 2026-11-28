# xenia-omemo

OMEMO for Xenia's XMPP engine, in both versions in use:

- **OMEMO 2** (XEP-0384 version 0.8 and later, `urn:xmpp:omemo:2`): Gajim, Kaidan and
  other clients on python-omemo or QXmpp.
- **OMEMO 0.3** (XEP-0384 version 0.3, `eu.siacs.conversations.axolotl`): Conversations,
  Monal, Dino and Gajim.

The crate does not touch the network; the XMPP layer publishes and fetches PEP items and
hands it stanzas. Both versions share the device id, the identity key (one fingerprint
per device) and the trust store, as Gajim does. Each version has its own signed prekey,
one-time prekeys and sessions.

- **OMEMO 0.3:** libsignal 0.74.1, vendored and patched in `third_party/libsignal` (see
  its README for why and how). The payload is AES-128-GCM with a fresh 16-byte key and
  12-byte IV per message; the key and the 16-byte tag (32 bytes) travel in each device's
  Signal message. 16-byte IVs and the pre-2018 layout (tag after the payload) are
  accepted on receipt.
- **OMEMO 2:** X3DH and the Double Ratchet with OMEMO 2's parameters, in `src/v2`, on
  RustCrypto's X25519, Ed25519, HKDF, HMAC-SHA-256 and AES-256-CBC. libsignal's ratchet
  hardcodes Signal's labels, MAC and message formats, so it can't produce OMEMO 2's; it
  still provides the identity key and its XEdDSA signatures, which verify as plain Ed25519
  under the identity's Ed25519 form. The payload is an SCE envelope (XEP-0420, `src/sce.rs`)
  with random padding and `to` and `from` affixes, encrypted with AES-256-CBC and a
  16-byte HMAC-SHA-256 tag under keys derived with HKDF ("OMEMO Payload"). Every key
  exchange uses a one-time prekey; up to 1000 skipped message keys are kept per session.
  The code follows python-twomemo (Gajim's) step for step and is checked against vectors
  made with it (`tests/vectors/`) and against it directly (the interop test).
- **Threading:** libsignal's stores are not `Send`, so one thread per account owns the
  SQLite store and runs all crypto. `Omemo` is a cloneable `Send + Sync` handle to it.
- **Storage:** one SQLite file per account, chosen by the host (`StoreLocation::Path`).
  It holds the identity key, device id, signed prekeys (rotated weekly, the old ones kept
  30 days), 100 one-time prekeys per version (refilled below 25; a used one is deleted once
  the sender's session is confirmed), sessions and remote identities with trust.
  `secure_delete` is on. The file is not encrypted: keep it in storage the platform protects
  (iOS Data Protection, an app container).
- **Trust:** Blind Trust Before Verification. New devices are trusted until the user
  verifies a device of that account; after that, new devices are undecided and get no
  messages until the user decides. Distrusted devices never get a key. A device's OMEMO 2
  key must be the Ed25519 form of its OMEMO 0.3 key to share its trust entry; another key
  under the same device id is treated as a changed identity.

## Using it

```rust,ignore
let omemo = Omemo::open(path, own_jid).await?;
publish(DEVICE_LIST_NODE, omemo.own_device_list_update(current.as_ref()));
publish(&bundle_node(omemo.device_id()), omemo.own_bundle().await?);
publish(v2::DEVICES_NODE, omemo.own_device_list_update_v2(current_v2.as_ref()));
publish_item(v2::BUNDLES_NODE, omemo.device_id(), omemo.own_bundle_v2().await?);

let recipients = Recipients { v03: old_devices, v2: new_devices };
let envelope = sce::Envelope::body(text, &me, &bob).seal(&mut rng);
let sent = omemo.encrypt_message(&recipients, text.as_bytes(), &envelope, &fetcher).await?;
// sent.v03 and sent.v2 go into the same <message>.

match omemo.decrypt_v2(&sender, &encrypted).await {
    Ok(message) => { /* parse and check the envelope; answer needs_reply with encrypt_empty */ }
    Err(OmemoError::BrokenSession { jid, device_id }) => { /* send rebuild(..., Version::V2, ...) */ }
    Err(OmemoError::Undecryptable { .. }) => { /* offer the user a session reset */ }
    other => { /* ... */ }
}
```

Call `maintain()` about once a day and republish the bundles of the versions it returns.

## Tests

`cargo test -p xenia-omemo` runs everything except the interop test against Gajim's
Python stack, which needs a Python with `oldmemo[xml]` and `twomemo[xml]`:

```sh
python3 -m venv /tmp/omemo-venv && /tmp/omemo-venv/bin/pip install 'oldmemo[xml]' 'twomemo[xml]'
XENIA_OMEMO_INTEROP_PYTHON=/tmp/omemo-venv/bin/python cargo test -p xenia-omemo --test interop
```

Without the variable the interop test returns early (run with `--nocapture` to see it
say so). `tests/vectors/make_vectors.py` remakes the OMEMO 2 vectors with the same stack.
