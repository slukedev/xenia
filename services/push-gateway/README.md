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

## Deployment

The gateway is a Vercel project with its Root Directory set to `services/push-gateway`. It has
no dependencies; `npm ci` and `npm test` run as they are.

### Environment variables

Set each for the Production environment only, marked Sensitive, so preview deployments of a
branch never hold Xenia's key and nobody can read the values back from the dashboard.

| Variable | What it holds |
| --- | --- |
| `APNS_KEY` | The `.p8` file's text: Xenia's APNs key. |
| `APNS_KEY_ID` | That key's 10-character ID. |
| `APNS_TEAM_ID` | Optional. The Apple team that owns the key; `W3Y3Z7CJH2`, Xenia's, when unset. |
| `XMPP_RELAY_SECRETS` | `key_id=secret` pairs, comma-separated, one per XMPP push server (see [XMPP](#xmpp)). |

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

A deployment reads its variables when it is built, so redeploy (`vercel deploy --prod`) after
adding or changing any of them. Until the key is set, the gateway answers 503 and homeservers
retry with backoff.

### Limits outside the code

The gateway's own limits are per function instance (see [What it does](#what-it-does)), and a
flood spread over many instances gets past them. Two settings in the Vercel dashboard bound
what abuse can cost:

- **Firewall rate limits.** Under Firewall, add a custom rule for each path with the Rate Limit
  action, keyed on the client's IP: `/_matrix/push/v1/notify` (and `/api/notify`) and
  `/api/xmpp`. A large homeserver sends every push for its users from a few addresses, so start
  generous (say 1,200 requests a minute per IP for the Matrix path, 600 for `/api/xmpp`) and
  tighten from what Observability shows. Answer over-limit requests with 429: homeservers and
  Quark both retry later and keep their pushers. A rule denying methods other than GET and POST
  costs nothing.
- **Spend Management.** Under Billing, set a monthly spend amount with notifications, and have
  production deployments paused when it is reached, so a flood that gets past the firewall costs
  a known amount at most.

## What it does

- `dev.xenia.matrix.ios` pushers go to production APNs (TestFlight and App Store builds),
  `dev.xenia.matrix.ios.dev` to sandbox (builds installed from Xcode); the `.mac` and `.mac.dev`
  IDs do the same for the Mac. The Native Shell iPhone app's `dev.xenia.app.ios` and
  `dev.xenia.app.ios.dev` pushers go the same way to its own topic, `dev.xenia.app`. Anything else
  is rejected.
- Message pushes go out at priority 10 with `mutable-content`, so the extension can decrypt
  them. The Native Shell app has no extension, so its alerts also carry `content-available`, which
  wakes it in the background to decrypt the message itself; they carry the same IDs and counts. Count-only pushes (read on another device) set the badge and also send a silent
  background push (`xenia_read`) that wakes Xenia to take down the notifications of what was read.
- Each pusher's data carries its Xenia account's ID (`account_id`, a UUID; anything else is left
  out) and whether its unread count is the app's badge (`sets_badge`). The ID goes into every
  push, so a device signed in to several accounts opens the right one. With several accounts,
  each pusher says `sets_badge: false`: message pushes then carry the count (`unread_count`)
  without setting the badge, and count-only pushes only wake Xenia with the account and its
  count, so the app sums the badge itself. Pushers registered before accounts say neither and
  keep the badge.
- Tokens Apple calls dead are handed back as `rejected`, and the homeserver removes the pusher.
  Apple calls a token bad alike when it is garbage and when it belongs to the other environment,
  so a bad token is tried once in the other environment first; if that one takes it, the push is
  delivered, the pusher kept, and the instance remembers (for up to 10,000 tokens) to send that
  token's pushes straight there. Only the alert or badge gets that second try: a count-only push's
  wake-up goes only where the badge was taken, and a token both environments refused is handed
  back without asking Apple again for 10 minutes (up to 10,000 tokens per instance, the XMPP
  endpoint alike).
  Anything else (Apple unreachable, a bad key) answers 502, so the homeserver retries and nobody
  loses their pusher over a gateway problem.
- Message alerts expire after a day if the device can't take them; badges and wake-ups after an
  hour. Apple gives up on a push after 4.5 seconds, a device gets at most 9 seconds with its
  second try, and devices go out together (as do a device's badge and wake-up once its environment
  is known; otherwise the wake-up follows within what is left), so a request finishes
  well within the function's 15 seconds.

The endpoint takes anyone's requests, as the Matrix spec has it, so it guards Xenia's key itself:

- Only `Content-Type: application/json` (415 otherwise), so a web page elsewhere can't make a
  visitor's browser send pushes. A body that isn't JSON, or a device that isn't an object, is a
  400.
- At most 64 KB a request (413 otherwise) and 10 devices, each sent once however often it is
  named, and unread counts between 0 and 99,999.
- At most 100 pushes a minute to one device token per function instance. A device over that
  misses the push, but the answer is still 200 without it in `rejected`, so it keeps its pusher.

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

Removing a relay's entry from `XMPP_RELAY_SECRETS` (and redeploying) cuts it off. A `key_id`
listed twice is an error, like any malformed entry: the endpoint then answers 503 rather than
guess which secret was meant. A GET on
`/api/xmpp` says whether the APNs key and at least one relay secret are configured; until both
are, the endpoint answers 503 and relays keep their devices.

### Rotating a relay's secret

1. Make a new secret and add it under a new key ID next to the old one, so
   `XMPP_RELAY_SECRETS` holds both (`chat.example.com=old,chat.example.com-2=new`), then
   redeploy.
2. On the Quark server, set `key_id` and `secret` in `[push_gateway]` to the new ones and
   restart it.
3. Remove the old entry from `XMPP_RELAY_SECRETS` and redeploy.

Wake-ups keep flowing throughout: the gateway takes either key until the last step.

### What a wake-up carries

Quark sends JSON with the device token, its APNs environment and topic, a priority, the label
Xenia registered for the account and a message count, never a sender or text, and signs it with
HMAC-SHA256 in `X-Quark-Signature` (the format is in Quark's docs/config.md, "Push app server").
Every request is checked before Apple is asked:

- The signature, compared in constant time, with the relay's own secret. An unknown relay and a
  wrong signature get the same 401, in the same time.
- The time: more than 5 minutes off is refused, and a request ID already handled within the
  window gets 409. The IDs are remembered per function instance, up to 50,000 at once (about
  40 wake-ups a second per instance); an ID is never forgotten before its window is over, so
  when they're all taken new wake-ups get 503 and the relay retries. Another instance doesn't
  know what this one has seen, so across instances only the time limit bounds a replay: a
  captured request can be sent again within those minutes, at most once per instance. That
  wakes a device, nothing more, since a wake-up carries no message.
- The shape: `Content-Type: application/json`, `v` 1 (501 otherwise), exactly the fields Quark sends, at most 2 KB, a
  hex token, `dev.xenia.matrix` (the default) or `dev.xenia.app` as the topic, `production` or `sandbox`. FCM devices get 422.
- The rate: at most 100 wake-ups a minute to one device per instance; past that, 429.

What goes to Apple:

- `high` (a message, a call): an alert at priority 10 with `mutable-content`, and only
  `{ "network": "xmpp", "account_id": "<account>" }` besides `aps`. The notification extension
  connects to that account for a moment, pulls what's new from its archive (MAM), decrypts it
  and shows it. For `dev.xenia.app` the alert also carries `content-available`, so the app wakes
  to do that itself.
- `normal` (read markers, reactions): a background push at priority 5,
  `{ "aps": { "content-available": 1 }, "network": "xmpp", "account_id": "<account>" }`, so Xenia
  can catch up quietly. It carries no `apns-collapse-id`: that merges notifications the person
  sees, and Apple already keeps only the newest background push for a device.

Alerts expire after a day and background pushes after an hour, like the Matrix ones.

The label Xenia registers with the push server is its own account ID, the same random UUID a
Matrix pusher carries as `account_id`, never the JID. The gateway forwards it as `account_id`
only when it is such an ID, so the app finds the account the same way whichever network woke it;
any other label is checked by the signature but left out of the push. XMPP wake-ups never set the
badge: the app counts it across its accounts itself.

Answers to the relay: 200 when Apple took it; 410 when Apple calls the token dead, a bad token
only once the other environment has refused it too (Quark then forgets the device, and the
account's server its registration); 400 or 422 for a device this
gateway will never serve, which Quark also forgets; 429 when the device or Apple asks to slow
down; 502 or 503 when Apple is unreachable, refuses the gateway's key, or the gateway is busy, so
nobody loses a registration over a gateway problem. Apple gets 4.5 seconds a try and 7 for both,
so the answer comes within Quark's 10.

The signature does not cover `v`. Adding it would change the signed text, which every Quark
server and this gateway would have to switch at once. Instead the gateway answers any `v` but 1
with 501, which Quark retries without forgetting devices, and a new version needs the gateway to
take both before servers send it.

## Running your own

A fork that ships under its own bundle ID needs its own gateway: change `APPS` and
`DEFAULT_TOPIC` in `lib/gateway.js` to its app IDs and topics (the XMPP endpoint accepts the topics
`APPS` names), deploy with its team's key and `APNS_TEAM_ID`, and point
`XENIA_PUSH_GATEWAY` in `apple/project.yml` at it.

## Tests

```bash
npm test
```
