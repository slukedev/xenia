// Xenia's push gateway: what a homeserver's push (Matrix Push Gateway API) becomes for Apple.
//
// The homeserver sends a room and an event ID, never the message (Xenia registers its pushers
// with `event_id_only`). Apple wakes Xenia's notification extension, which fetches and decrypts
// the message itself. Each pusher's data names the Xenia account it belongs to (a random ID, not
// the person's address), so a device signed in to several accounts opens the right one.

import { expiresIn } from './apns.js';
import { MIN_RETRY_MS, deliver } from './environments.js';

/** The pusher app IDs Xenia registers. Builds installed from Xcode get sandbox tokens; TestFlight
 *  and App Store builds get production ones. The SwiftUI iPhone and Mac apps share the
 *  `dev.xenia.matrix` bundle ID. The Native Shell iPhone app (`dev.xenia.app`) has no notification
 *  extension, so its alerts also carry `content-available` (`wakes`) to wake it in the background. */
export const APPS = new Map([
  ['dev.xenia.matrix.ios', { topic: 'dev.xenia.matrix', environment: 'production', platform: 'ios', wakes: false }],
  ['dev.xenia.matrix.ios.dev', { topic: 'dev.xenia.matrix', environment: 'sandbox', platform: 'ios', wakes: false }],
  ['dev.xenia.matrix.mac', { topic: 'dev.xenia.matrix', environment: 'production', platform: 'mac', wakes: false }],
  ['dev.xenia.matrix.mac.dev', { topic: 'dev.xenia.matrix', environment: 'sandbox', platform: 'mac', wakes: false }],
  ['dev.xenia.app.ios', { topic: 'dev.xenia.app', environment: 'production', platform: 'ios', wakes: true }],
  ['dev.xenia.app.ios.dev', { topic: 'dev.xenia.app', environment: 'sandbox', platform: 'ios', wakes: true }],
]);

/** Each bundle ID served, and whether its alerts carry `content-available`. */
export const TOPICS = new Map([...APPS.values()].map(({ topic, wakes }) => [topic, { wakes }]));

/** The topic XMPP wake-ups go to when the relay names none. */
export const DEFAULT_TOPIC = 'dev.xenia.matrix';

/** The alert every message push shows until the app replaces it, with `content-available` for an
 *  app that must be woken to do that. */
export function alertAps(wakes) {
  return {
    'mutable-content': 1,
    ...(wakes ? { 'content-available': 1 } : {}),
    alert: { 'loc-key': 'New Message' },
    sound: 'default',
  };
}

/** Marks the silent push that wakes Xenia to catch up after something was read elsewhere. */
export const READ_KEY = 'xenia_read';

/** A homeserver sends one push per device; a few allows for batching, while a request naming
 *  hundreds is someone using Xenia's APNs key to spam. */
export const MAX_DEVICES = 10;

/** A push naming MAX_DEVICES devices is a few kilobytes; anything far past that is not a push. */
export const MAX_BODY_BYTES = 64 * 1024;

/** The highest unread count passed on: more is no real count, and the badge shows no more anyway. */
export const MAX_UNREAD = 99_999;

/** How long Apple keeps trying a push the device can't take yet. A message's alert is still
 *  worth a day later; a badge or a wake-up to catch up is stale within the hour. */
export const ALERT_TTL_SECONDS = 24 * 3600;
export const WAKE_TTL_SECONDS = 3600;

/** How long one device's push may take, a second try in the other environment and a wake-up
 *  waiting for the badge to find its environment included. Devices
 *  go out in parallel, so a request answers well within the function's 15 seconds. */
export const DELIVERY_BUDGET_MS = 9_000;

/** Matrix room and event IDs, as Xenia's extension will look them up. */
const ROOM_ID = /^![^\s]{1,254}$/;
const EVENT_ID = /^\$[^\s]{1,254}$/;
/** Xenia's account IDs: lowercase UUIDs. Anything else in a pusher's data is left out. */
const ACCOUNT_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

/** APNs answers that mean the token will never work again: the homeserver should drop the pusher.
 *  BadDeviceToken counts only once both environments have said it (see environments.js). */
const DEAD_TOKEN_REASONS = new Set(['BadDeviceToken', 'DeviceTokenNotForTopic', 'Unregistered']);

/** The Xenia account a device's pusher belongs to, when its data names one. Pushers registered
 *  before Xenia had accounts name none. */
export function accountOf(device) {
  const id = device?.data?.account_id;
  return typeof id === 'string' && ACCOUNT_ID.test(id) ? id : undefined;
}

/** Whether this pusher's unread count is the app's badge: unless its data says otherwise, which
 *  Xenia does when the device has several accounts, each counting only its own. */
export function setsBadge(device) {
  return device?.data?.sets_badge !== false;
}

/** The notification's unread count within 0 to MAX_UNREAD, or undefined when it has none. */
export function unreadOf(notification) {
  const unread = notification.counts?.unread;
  return Number.isInteger(unread) ? Math.min(Math.max(unread, 0), MAX_UNREAD) : undefined;
}

/** What Apple should deliver for one device, or null when there's nothing to send. */
export function apnsPayload(notification, device, wakes = false) {
  const unread = unreadOf(notification);
  const account = accountOf(device);
  const badge = Number.isInteger(unread) && setsBadge(device);
  if (!notification.event_id) {
    // The unread count changed (read on another device, say): just the badge.
    return badge ? { aps: { badge: unread } } : null;
  }
  // Built here, never taken from the pusher's `default_payload`: anyone who knows a device's token
  // could otherwise put their own words on its lock screen.
  const aps = alertAps(wakes);
  if (badge) aps.badge = unread;
  return {
    aps,
    room_id: notification.room_id,
    event_id: notification.event_id,
    ...(account ? { account_id: account } : {}),
    ...(Number.isInteger(unread) ? { unread_count: unread } : {}),
  };
}

/** The APNs request for one device, or a reason it can't have one. */
export function apnsRequest(notification, device) {
  const app = APPS.get(device.app_id);
  if (!app) return { reject: 'unknown app' };
  const { environment, topic } = app;
  // APNs tokens are hex. Anything else is a stale or forged pushkey.
  if (typeof device.pushkey !== 'string' || !/^[0-9a-f]{32,200}$/i.test(device.pushkey)) {
    return { reject: 'malformed pushkey' };
  }
  const payload = apnsPayload(notification, device, app.wakes);
  if (!payload) return { skip: true, environment, token: device.pushkey.toLowerCase() };
  const isMessage = Boolean(notification.event_id);
  return {
    environment,
    token: device.pushkey.toLowerCase(),
    headers: {
      'apns-topic': topic,
      'apns-push-type': 'alert',
      // Messages go out at once, even the ones the homeserver marks low priority (unencrypted
      // group messages without a sound): someone is waiting on them. Badge updates can wait.
      'apns-priority': isMessage ? '10' : '5',
      'apns-expiration': expiresIn(isMessage ? ALERT_TTL_SECONDS : WAKE_TTL_SECONDS),
    },
    payload,
  };
}

/** For a count-only push (read on another device, say): a silent push that wakes Xenia for a
 *  moment, so it can take down the notifications of what was read. Background pushes can carry
 *  nothing for the system to show, so the badge goes separately. Null for message pushes. */
export function wakeRequest(notification, device) {
  if (notification.event_id) return null;
  const unread = unreadOf(notification);
  if (unread === undefined) return null;
  const request = apnsRequest(notification, device);
  if (request.reject) return null;
  return {
    environment: request.environment,
    token: request.token,
    headers: {
      'apns-topic': APPS.get(device.app_id).topic,
      'apns-push-type': 'background',
      'apns-priority': '5',
      'apns-expiration': expiresIn(WAKE_TTL_SECONDS),
    },
    payload: wakePayload(accountOf(device), unread),
  };
}

/** What the wake-up push carries: nothing to show, only a reason to catch up, and for a device
 *  with several accounts, whose count changed and to what, for the app to work its badge out. */
export function wakePayload(account, unread) {
  return {
    aps: { 'content-available': 1 },
    [READ_KEY]: true,
    ...(account ? { account_id: account } : {}),
    ...(account && Number.isInteger(unread) ? { unread_count: unread } : {}),
  };
}

/** Whether APNs said this token is dead. */
export function isDeadToken(status, reason) {
  return status === 410 || (status === 400 && DEAD_TOKEN_REASONS.has(reason));
}

const isObject = (value) => value !== null && typeof value === 'object' && !Array.isArray(value);

/**
 * Handles one `/_matrix/push/v1/notify` body. `send(request, timeoutMs)` delivers to APNs and resolves to
 * `{ status, reason }`; it throws on a network failure. `throttle`, when given, limits pushes per
 * device token (see throttle.js); a device over its limit misses this push but keeps its pusher.
 * `environments`, when given, is an `environmentCache`: each token's known environment, and the
 * tokens both environments lately called bad.
 *
 * Resolves to the HTTP status and body for the homeserver: 200 with the pushkeys to forget, or
 * 502 when Apple couldn't be reached, so the homeserver tries again later.
 */
export async function notify(body, send, log = console, throttle = undefined, environments = undefined) {
  const notification = body?.notification;
  if (!isObject(notification) || !Array.isArray(notification.devices) || !notification.devices.every(isObject)) {
    return { status: 400, body: { errcode: 'M_BAD_JSON', error: 'Expected a notification with devices' } };
  }
  if (notification.devices.length > MAX_DEVICES) {
    return { status: 400, body: { errcode: 'M_BAD_JSON', error: `At most ${MAX_DEVICES} devices per notification` } };
  }
  const { room_id: roomID, event_id: eventID } = notification;
  if (eventID != null && (typeof eventID !== 'string' || !EVENT_ID.test(eventID)
      || typeof roomID !== 'string' || !ROOM_ID.test(roomID))) {
    return { status: 400, body: { errcode: 'M_BAD_JSON', error: 'Expected Matrix room and event IDs' } };
  }
  const attempt = async (each, options, decides) => {
    try {
      const { status, reason, environment } = await deliver(each, send, options);
      if (status === 200) return { verdict: 'sent', environment };
      // Only the request that had both environments' say can call a token bad.
      if (isDeadToken(status, reason) && (decides || reason !== 'BadDeviceToken')) {
        log.warn(`APNs says a ${environment} token is dead (${status} ${reason ?? ''}); asking the homeserver to drop it`);
        return { verdict: 'dead' };
      }
      log.error(`APNs refused a push (${environment}): ${status} ${reason ?? ''}`);
    } catch (error) {
      log.error(`Couldn't reach APNs (${each.environment}): ${error.message}`);
    }
    return { verdict: 'failed' };
  };
  const rejected = [];
  const reject = (device) => { if (typeof device.pushkey === 'string') rejected.push(device.pushkey); };
  const tokens = new Set();
  let retry = false;
  let throttled = 0;
  await Promise.all(notification.devices.map(async (device) => {
    const request = apnsRequest(notification, device);
    if (request.reject) {
      log.warn(`Rejected a pushkey: ${request.reject}`);
      reject(device);
      return;
    }
    // A device named twice gets one push.
    if (tokens.has(request.token)) return;
    tokens.add(request.token);
    if (throttle && !throttle.allow(request.token)) {
      throttled += 1;
      return;
    }
    const wake = wakeRequest(notification, device);
    // The alert (or badge) decides the device's fate and alone gets the second environment's try;
    // without one, the wake-up does. A paired wake-up goes only where the token is known to work.
    const decisive = request.skip ? wake : request;
    const paired = request.skip ? null : wake;
    if (!decisive) return;
    const startedAt = Date.now();
    const known = paired ? environments?.get(request.token) : undefined;
    const sendPaired = (environment, budgetMs) => attempt({ ...paired, environment }, { budgetMs, retry: false }, false);
    // With the environment known, the two go together, so the device costs one round trip.
    const [main, together] = await Promise.all([
      attempt(decisive, { environments, budgetMs: DELIVERY_BUDGET_MS }, true),
      known ? sendPaired(known, DELIVERY_BUDGET_MS) : undefined,
    ]);
    let side = together;
    if (paired && !known && main.verdict === 'sent') {
      const left = DELIVERY_BUDGET_MS - (Date.now() - startedAt);
      if (left >= MIN_RETRY_MS) side = await sendPaired(main.environment, left);
    }
    if (main.verdict === 'dead' || side?.verdict === 'dead') reject(device);
    // A missed wake-up costs nothing: the badge already went, and the app catches up when opened.
    else if (main.verdict === 'failed' && decisive === request) retry = true;
  }));
  if (throttled) log.warn(`Held back pushes to ${throttled} device(s) over their rate`);
  if (retry) return { status: 502, body: { error: 'APNs is unavailable; try again later', rejected } };
  return { status: 200, body: { rejected } };
}
