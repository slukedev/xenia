# Xenia push gateway

Homeservers can't reach Apple themselves: they POST each push to the gateway URL a device
registered (the Matrix Push Gateway API), and the gateway forwards it to APNs with Xenia's key.
This one gateway serves every homeserver and account Xenia signs in to.

Pushes carry only a room and an event ID, and the Xenia account they're for (a random ID). The
notification extension on the iPhone fetches and decrypts the message itself, so neither this
gateway nor Apple sees who wrote what.

Live at `https://xenia-push-gateway.vercel.app/_matrix/push/v1/notify` (`apple/project.yml`,
`XENIA_PUSH_GATEWAY`). A GET there says whether the key is configured.

XMPP accounts get pushes the same way through an XMPP push server (see [XMPP](#xmpp) below),
which POSTs signed wake-ups to `https://xenia-push-gateway.vercel.app/api/xmpp`.

## Setup

1. In the Apple Developer site, under Keys, make a key with Apple Push Notifications service
   (APNs) in the team that owns the `dev.xenia.matrix` bundle ID, or use an existing one. One
   key works for sandbox and production.
2. From this folder:

   ```bash
   vercel env add APNS_KEY_ID production --sensitive
   ```

   ```bash
   vercel env add APNS_KEY production --sensitive < /path/to/AuthKey_XXXXXXXXXX.p8
   ```

   ```bash
   vercel deploy --prod
   ```

   `APNS_TEAM_ID` is optional; it defaults to Xenia's team (`lib/apns.js`).

Until the key is set, the gateway answers 503 and homeservers retry with backoff.

## What it does

- `dev.xenia.matrix.ios` pushers go to production APNs (TestFlight and App Store builds),
  `dev.xenia.matrix.ios.dev` to sandbox (builds installed from Xcode); the `.mac` and `.mac.dev`
  IDs do the same for the Mac. Anything else is rejected.
- Message pushes go out at priority 10 with `mutable-content`, so the extension can decrypt
  them. Count-only pushes (read on another device) set the badge and also send a silent
  background push (`xenia_read`) that wakes Xenia to take down the notifications of what was read.
- Each pusher's data carries its Xenia account's ID (`account_id`, a UUID; anything else is left
  out) and whether its unread count is the app's badge (`sets_badge`). The ID goes into every
  push, so a device signed in to several accounts opens the right one. With several accounts,
  each pusher says `sets_badge: false`: message pushes then carry the count (`unread_count`)
  without setting the badge, and count-only pushes only wake Xenia with the account and its
  count, so the app sums the badge itself. Pushers registered before accounts say neither and
  keep the badge.
- Tokens Apple calls dead are handed back as `rejected`, and the homeserver removes the pusher.
  Anything else (Apple unreachable, a bad key) answers 502, so the homeserver retries and nobody
  loses their pusher over a gateway problem.

## XMPP

XMPP servers publish push notifications (XEP-0357) to an app server, never to Apple. Quark can be
one: its push server on `push.<domain>` takes Xenia's device registrations and relays each
wake-up here. One Quark push server can serve Xenia accounts on any XMPP server; other Quark
servers can run their own with a secret of their own.

### Setting up a relay

1. Make a secret for the server, at least 32 characters:

   ```bash
   openssl rand -base64 48
   ```

2. Add it to this gateway as `key_id=secret`, where `key_id` names that server.
   `XMPP_RELAY_SECRETS` holds every relay's, comma-separated:

   ```bash
   vercel env add XMPP_RELAY_SECRETS production --sensitive
   ```

   ```bash
   vercel deploy --prod
   ```

3. On the Quark server, in `quark.toml` (or with the secret in `QUARK_PUSH_GATEWAY_SECRET`):

   ```toml
   [push_gateway]
   url = "https://xenia-push-gateway.vercel.app/api/xmpp"
   key_id = "chat.example.com"
   secret = "the same secret"
   ```

   then turn the push server on in its settings (`pushServer: { on: true, host:
   "push.chat.example.com", federated: true }` to take accounts from other servers too) and
   point `push.chat.example.com` at it in DNS.

Removing a relay's entry from `XMPP_RELAY_SECRETS` (and redeploying) cuts it off. A GET on
`/api/xmpp` says whether the APNs key and at least one relay secret are configured; until both
are, the endpoint answers 503 and relays keep their devices.

### What a wake-up carries

Quark sends JSON with the device token, its APNs environment and topic, a priority, the label
Xenia registered for the account and a message count, never a sender or text, and signs it with
HMAC-SHA256 in `X-Quark-Signature` (the format is in Quark's docs/config.md, "Push app server").
Every request is checked before Apple is asked:

- The signature, compared in constant time, with the relay's own secret. An unknown relay and a
  wrong signature get the same 401.
- The time: more than 5 minutes off is refused, and a request ID already handled within the
  window gets 409. The IDs are remembered per function instance, so the time limit is what
  bounds replays across instances.
- The shape: exactly the fields Quark sends, at most 2 KB, a hex token, `dev.xenia.matrix` as
  the topic, `production` or `sandbox`. FCM devices get 422.

What goes to Apple:

- `high` (a message, a call): an alert at priority 10 with `mutable-content`, and only
  `{ "network": "xmpp", "account_id": "<account>" }` besides `aps`. The notification extension
  connects to that account for a moment, pulls what's new from its archive (MAM), decrypts it
  and shows it.
- `normal` (read markers, reactions): a background push at priority 5,
  `{ "aps": { "content-available": 1 }, "network": "xmpp", "account_id": "<account>" }`, so Xenia
  can catch up quietly.

The label Xenia registers with the push server is its own account ID, the same random UUID a
Matrix pusher carries as `account_id`, never the JID. The gateway forwards it as `account_id`
only when it is such an ID, so the app finds the account the same way whichever network woke it;
any other label is checked by the signature but left out of the push. XMPP wake-ups never set the
badge: the app counts it across its accounts itself.

Answers to the relay: 200 when Apple took it; 410 when Apple calls the token dead (Quark then
forgets the device, and the account's server its registration); 429 when Apple asks to slow down;
502 when Apple is unreachable or refuses the gateway's key, so nobody loses a registration over a
gateway problem.

## Running your own

A fork that ships under its own bundle ID needs its own gateway: change `TOPIC` and `APPS` in
`lib/gateway.js` to its IDs (the XMPP endpoint uses the same `TOPIC`), deploy with its team's key and `APNS_TEAM_ID`, and point
`XENIA_PUSH_GATEWAY` in `apple/project.yml` at it.

## Tests

```bash
npm test
```
