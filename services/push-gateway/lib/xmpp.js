// What an XMPP push server's wake-up becomes for Apple.
//
// XMPP servers can't reach Apple either. Xenia registers each XMPP account with a push app
// server (XEP-0357), such as Quark's on push.<domain>, and that server POSTs here: a device token
// and a priority, signed with a secret this gateway shares with it. Like the Matrix pushes, it
// names no sender and carries no text; the notification extension connects briefly and pulls the
// message from the account's archive itself.

import { createHmac, timingSafeEqual } from 'node:crypto';
import { ALERT_TTL_SECONDS, DEFAULT_TOPIC, TOPICS, WAKE_TTL_SECONDS, accountOf, alertAps, isDeadToken } from './gateway.js';
import { expiresIn } from './apns.js';
import { deliver } from './environments.js';

/** What the signature starts with, so it can't be taken for a signature over anything else. */
export const SIGNATURE_CONTEXT = 'quark-push-v1';

/** The body's fields, in the order the signature covers them. */
const SIGNED_FIELDS = ['key', 'id', 'ts', 'platform', 'token', 'topic', 'environment', 'priority', 'account', 'count'];
const FIELDS = new Set(['v', ...SIGNED_FIELDS]);

/** A wake-up is a few hundred bytes; more is not one. */
export const MAX_BODY_BYTES = 2048;

/** How far a request's time may be from ours. Relays sign each request as they send it. */
export const WINDOW_MS = 5 * 60_000;

/** Request IDs remembered per instance, to refuse a replay within the window: an ID stays for
 *  twice the window, so this allows about 40 wake-ups a second per instance. */
export const MAX_SEEN = 50_000;

/** Shared secrets shorter than this are too easy to guess. */
const MIN_SECRET_LENGTH = 32;

/** How long a wake-up may take at Apple, a second try in the other environment included, so the
 *  relay has its answer well within Quark's 10 seconds. */
export const DELIVERY_BUDGET_MS = 7_000;

/** Checked against when the relay is unknown, so that answer takes as long as a bad signature. */
const NO_SECRET = 'x'.repeat(MIN_SECRET_LENGTH);

const KEY_ID = /^[A-Za-z0-9._-]{1,64}$/;
const REQUEST_ID = /^[0-9a-f]{32}$/;
const APNS_TOKEN = /^[0-9a-f]{32,200}$/;
const ACCOUNT = /^[A-Za-z0-9._:@+=/-]{1,128}$/;
const ENVIRONMENTS = new Set(['production', 'sandbox']);

/**
 * The relays this gateway trusts, from `XMPP_RELAY_SECRETS`: comma-separated `key_id=secret`
 * pairs, one per XMPP push server, each with the `key_id` and `secret` from its
 * `[push_gateway]` config. Throws when one is malformed, so a typo never silently locks a server
 * out.
 */
export function relaysFromEnvironment(env = process.env) {
  const relays = new Map();
  for (const entry of (env.XMPP_RELAY_SECRETS ?? '').split(',')) {
    const pair = entry.trim();
    if (!pair) continue;
    const split = pair.indexOf('=');
    const keyID = pair.slice(0, split);
    const secret = pair.slice(split + 1);
    if (split < 1 || !KEY_ID.test(keyID)) throw new Error('XMPP_RELAY_SECRETS: each entry is key_id=secret');
    if (secret.length < MIN_SECRET_LENGTH) throw new Error(`XMPP_RELAY_SECRETS: the secret for ${keyID} is shorter than ${MIN_SECRET_LENGTH} characters`);
    if (relays.has(keyID)) throw new Error(`XMPP_RELAY_SECRETS: ${keyID} is listed twice`);
    relays.set(keyID, secret);
  }
  return relays;
}

/** The text a relay signs: every field, one per line, with null as an empty line. */
export function signedText(body) {
  return [SIGNATURE_CONTEXT, ...SIGNED_FIELDS.map((k) => (body[k] == null ? '' : String(body[k])))].join('\n');
}

/** The `X-Quark-Signature` value for a body: `v1=` and the hex HMAC-SHA256. */
export function sign(body, secret) {
  return `v1=${createHmac('sha256', secret).update(signedText(body)).digest('hex')}`;
}

/** Compares two signatures in time that doesn't depend on where they differ. */
function sameSignature(given, expected) {
  const a = Buffer.from(typeof given === 'string' ? given : '');
  const b = Buffer.from(expected);
  return a.length === b.length && timingSafeEqual(a, b);
}

/** Request IDs seen recently, with when each can be forgotten. An ID is never forgotten before
 *  then: when the cache is full, new requests are refused instead. */
export function replayCache(limit = MAX_SEEN) {
  const seen = new Map();
  return {
    /** 'new' (and remembers `id`), 'seen' within the window, or 'full'. */
    remember(id, now) {
      // In order of arrival, so of expiry too: the expired ones are at the front.
      for (const [old, until] of seen) {
        if (until > now) break;
        seen.delete(old);
      }
      if (seen.has(id)) return 'seen';
      if (seen.size >= limit) return 'full';
      seen.set(id, now + 2 * WINDOW_MS);
      return 'new';
    },
  };
}

const isObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);

/** Field types before anything else is believed: strings without line breaks, integers. */
function wellFormed(body) {
  if (!isObject(body)) return false;
  if (Object.keys(body).some((k) => !FIELDS.has(k))) return false;
  const text = (v) => typeof v === 'string' && v.length <= 4096 && !/[\r\n]/.test(v);
  const optionalText = (v) => v == null || text(v);
  return body.v === 1
    && text(body.key) && text(body.id) && text(body.platform) && text(body.token) && text(body.priority)
    && optionalText(body.topic) && optionalText(body.environment) && optionalText(body.account)
    && Number.isSafeInteger(body.ts) && Number.isSafeInteger(body.count) && body.count >= 0;
}

/** The APNs request for a verified wake-up, or why there can't be one. */
export function apnsWake(body) {
  if (body.platform !== 'apns') return { status: 422, error: 'Only APNs devices are served here' };
  if (!APNS_TOKEN.test(body.token)) return { status: 400, error: 'Malformed device token' };
  const topic = body.topic ?? DEFAULT_TOPIC;
  const app = TOPICS.get(topic);
  if (!app) return { status: 400, error: `Unknown topic ${topic}` };
  if (!ENVIRONMENTS.has(body.environment ?? 'production')) return { status: 400, error: 'Unknown APNs environment' };
  if (body.account != null && !ACCOUNT.test(body.account)) return { status: 400, error: 'Malformed account' };
  if (body.priority !== 'high' && body.priority !== 'normal') return { status: 400, error: 'Unknown priority' };
  // Only which account to look at: Xenia's extension fetches and decrypts the message itself.
  // Xenia registers its own account ID (a random UUID, never the JID) as the relay's opaque
  // `account` label, so the push names it as `account_id`, exactly as a Matrix push does, and the
  // app opens the same account whichever network woke it. Other labels are dropped.
  const account = accountOf({ data: { account_id: body.account } });
  const custom = { network: 'xmpp', ...(account ? { account_id: account } : {}) };
  const high = body.priority === 'high';
  return {
    environment: body.environment ?? 'production',
    token: body.token,
    headers: {
      'apns-topic': topic,
      'apns-push-type': high ? 'alert' : 'background',
      // Background pushes must go out at 5; Apple refuses them at 10.
      'apns-priority': high ? '10' : '5',
      'apns-expiration': expiresIn(high ? ALERT_TTL_SECONDS : WAKE_TTL_SECONDS),
    },
    payload: high
      ? { aps: alertAps(app.wakes), ...custom }
      : { aps: { 'content-available': 1 }, ...custom },
  };
}

/**
 * Handles one relay request. `request` is `{ body, signature, size }`: the parsed JSON body, the
 * `X-Quark-Signature` header and the body's length in bytes. `deps` holds `relays` (from
 * `relaysFromEnvironment`), `seen` (a `replayCache`), `throttle` (see throttle.js), `send(request, timeoutMs)`,
 * which delivers to APNs and resolves to `{ status, reason }` or throws on a network failure, and
 * optionally `environments` (an `environmentCache`), `now` and `log`.
 *
 * Resolves to the HTTP status and body for the relay: 200 when Apple took it, 410 when the token is
 * dead (the relay drops the device), 429 to slow down, 502 or 503 to try again later, and other 4xx
 * for requests that will never work.
 */
export async function relay(request, { relays, seen, throttle, send, environments, now = Date.now(), log = console }) {
  if (!(request.size <= MAX_BODY_BYTES)) return { status: 413, body: { error: 'Too large' } };
  const body = request.body;
  // Not a 4xx: Quark forgets a device over those, and a newer format is no fault of the device.
  if (isObject(body) && body.v !== 1) return { status: 501, body: { error: 'Unsupported wake-up version' } };
  if (!wellFormed(body)) return { status: 400, body: { error: 'Malformed wake-up' } };
  const secret = relays.get(body.key);
  // One answer, in the same time, for an unknown relay and a bad signature, so neither can be probed for.
  const verified = sameSignature(request.signature, sign(body, secret ?? NO_SECRET));
  if (!secret || !verified) {
    log.warn(`Refused a wake-up with a bad signature (relay ${KEY_ID.test(body.key) ? body.key : '?'})`);
    return { status: 401, body: { error: 'Bad signature' } };
  }
  if (Math.abs(now - body.ts) > WINDOW_MS || !REQUEST_ID.test(body.id)) {
    return { status: 401, body: { error: 'Stale or malformed request' } };
  }
  const seenBefore = seen.remember(`${body.key}:${body.id}`, now);
  if (seenBefore === 'seen') return { status: 409, body: { error: 'Already handled' } };
  if (seenBefore === 'full') {
    log.error('The replay cache is full; refusing wake-ups until it empties');
    return { status: 503, body: { error: 'Too many wake-ups; try again shortly' } };
  }

  const wake = apnsWake(body);
  if (wake.status) return { status: wake.status, body: { error: wake.error } };
  if (!throttle.allow(wake.token, now)) return { status: 429, body: { error: 'Too many wake-ups for this device' } };
  try {
    const { status, reason, environment } = await deliver(wake, send, { environments, budgetMs: DELIVERY_BUDGET_MS });
    if (status === 200) return { status: 200, body: { ok: true } };
    if (isDeadToken(status, reason)) {
      log.warn(`APNs says a ${environment} token is dead (${status} ${reason ?? ''}); asking relay ${body.key} to drop it`);
      return { status: 410, body: { error: 'unregistered' } };
    }
    if (status === 429) return { status: 429, body: { error: 'APNs asks to slow down' } };
    log.error(`APNs refused a wake-up (${environment}): ${status} ${reason ?? ''}`);
  } catch (error) {
    log.error(`Couldn't reach APNs (${wake.environment}): ${error.message}`);
  }
  // A bad key or Apple being down is never the device's fault: it keeps its registration.
  return { status: 502, body: { error: 'APNs is unavailable; try again later' } };
}
