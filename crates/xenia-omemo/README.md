# xenia-omemo

OMEMO 0.3 (XEP-0384 version 0.3, `eu.siacs.conversations.axolotl`) for Xenia's XMPP
engine: the version Conversations, Monal, Dino and Gajim speak. The crate does not touch
the network; the XMPP layer publishes and fetches PEP items and hands it stanzas.

- **Signal protocol:** libsignal 0.74.1, vendored and patched in `third_party/libsignal`
  (see its README for why and how).
- **Payload:** AES-128-GCM with a fresh 16-byte key and 12-byte IV per message; the key
  and the 16-byte tag (32 bytes) travel in each device's Signal message. 16-byte IVs and
  the pre-2018 layout (tag after the payload) are accepted on receipt.
- **Threading:** libsignal's stores are not `Send`, so one thread per account owns the
  SQLite store and runs all crypto. `Omemo` is a cloneable `Send + Sync` handle to it.
- **Storage:** one SQLite file per account, chosen by the host (`StoreLocation::Path`).
  It holds the identity key, device id, signed prekeys (rotated weekly, the old ones kept
  30 days), 100 one-time prekeys (refilled below 25; a used one is deleted once the
  sender's session is confirmed), sessions and remote identities with trust. `secure_delete`
  is on. The file is not encrypted: keep it in storage the platform protects (iOS Data
  Protection, an app container).
- **Trust:** Blind Trust Before Verification. New devices are trusted until the user
  verifies a device of that account; after that, new devices are undecided and get no
  messages until the user decides. Distrusted devices never get a key.

## Using it

```rust,ignore
let omemo = Omemo::open(path, own_jid).await?;
publish(DEVICE_LIST_NODE, omemo.own_device_list_update(current.as_ref()));
publish(&bundle_node(omemo.device_id()), omemo.own_bundle().await?);

let sent = omemo.encrypt(&[(bob, bob_devices)], &my_other_devices, body, &fetcher).await?;
match omemo.decrypt(&sender, &encrypted).await {
    Ok(message) if message.republish_bundle => { /* show it, publish own_bundle() */ }
    Err(OmemoError::BrokenSession { jid, device_id }) => {
        if let Some(repair) = omemo.rebuild_session(&jid, device_id, &fetcher).await? {
            /* send repair.encrypted */
        }
    }
    other => { /* ... */ }
}
```

Call `maintain()` about once a day and republish the bundle when it returns `true`.

## Tests

`cargo test -p xenia-omemo` runs everything except the interop test against Gajim's
Python stack, which needs a Python with `oldmemo[xml]`:

```sh
python3 -m venv /tmp/omemo-venv && /tmp/omemo-venv/bin/pip install 'oldmemo[xml]'
XENIA_OMEMO_INTEROP_PYTHON=/tmp/omemo-venv/bin/python cargo test -p xenia-omemo --test interop
```

Without the variable the interop test returns early (run with `--nocapture` to see it
say so).
