import { test } from 'node:test';
import assert from 'node:assert/strict';
import { generateKeyPairSync, verify } from 'node:crypto';
import { notify } from '../lib/gateway.js';
import { providerToken } from '../lib/apns.js';

const TOKEN = 'a1'.repeat(32);
const quiet = { warn() {}, error() {} };

/** A push as Synapse sends it for an `event_id_only` pusher. */
function push(devices, extra = {}) {
  return {
    notification: {
      event_id: '$event',
      room_id: '!room:example.org',
      counts: { unread: 3 },
      prio: 'low',
      devices,
      ...extra,
    },
  };
}

function device(appID = 'dev.xenia.matrix.ios', pushkey = TOKEN) {
  return {
    app_id: appID,
    pushkey,
    data: {
      format: 'event_id_only',
      default_payload: { aps: { 'mutable-content': 1, alert: { 'loc-key': 'New Message' }, sound: 'default' } },
    },
  };
}

function recorder(answer = () => ({ status: 200 })) {
  const sent = [];
  return { sent, send: async (request) => { sent.push(request); return answer(request); } };
}

test('a message push reaches the right APNs environment at once, carrying only IDs', async () => {
  const { sent, send } = recorder();
  const result = await notify(push([
    device(),
    device('dev.xenia.matrix.ios.dev', 'b2'.repeat(32)),
    device('dev.xenia.matrix.mac', 'd4'.repeat(32)),
    device('dev.xenia.matrix.mac.dev', 'e5'.repeat(32)),
  ]), send, quiet);

  assert.deepEqual(result, { status: 200, body: { rejected: [] } });
  assert.deepEqual(sent.map((r) => r.environment).sort(), ['production', 'production', 'sandbox', 'sandbox']);
  const [request] = sent;
  assert.equal(request.headers['apns-topic'], 'dev.xenia.matrix');
  assert.equal(request.headers['apns-priority'], '10', 'low-priority messages still go out immediately');
  assert.deepEqual(request.payload, {
    aps: { 'mutable-content': 1, alert: { 'loc-key': 'New Message' }, sound: 'default', badge: 3 },
    room_id: '!room:example.org',
    event_id: '$event',
    unread_count: 3,
  });
});

test('the Native Shell app\'s pushes go to its own topic and wake it, carrying the same IDs', async () => {
  const account = '3f2a9c1e-7b4d-4e8f-9a6b-0c1d2e3f4a5b';
  const { sent, send } = recorder();
  const nsh = (appID, pushkey) => ({ ...device(appID, pushkey), data: { format: 'event_id_only', account_id: account } });
  const result = await notify(push([
    nsh('dev.xenia.app.ios', 'f6'.repeat(32)),
    nsh('dev.xenia.app.ios.dev', 'a7'.repeat(32)),
    device(),
  ]), send, quiet);

  assert.deepEqual(result, { status: 200, body: { rejected: [] } });
  const byToken = Object.fromEntries(sent.map((r) => [r.token, r]));
  for (const [token, environment] of [['f6'.repeat(32), 'production'], ['a7'.repeat(32), 'sandbox']]) {
    const request = byToken[token];
    assert.equal(request.environment, environment);
    assert.deepEqual(
      { topic: request.headers['apns-topic'], type: request.headers['apns-push-type'], priority: request.headers['apns-priority'] },
      { topic: 'dev.xenia.app', type: 'alert', priority: '10' },
    );
    assert.deepEqual(request.payload, {
      aps: { 'mutable-content': 1, 'content-available': 1, alert: { 'loc-key': 'New Message' }, sound: 'default', badge: 3 },
      room_id: '!room:example.org',
      event_id: '$event',
      account_id: account,
      unread_count: 3,
    });
  }
  const matrix = byToken[TOKEN];
  assert.equal(matrix.headers['apns-topic'], 'dev.xenia.matrix');
  assert.equal(matrix.payload.aps['content-available'], undefined, 'the SwiftUI app has its extension');
});

test('a count-only push to the Native Shell app wakes it on its own topic', async () => {
  const { sent, send } = recorder();
  await notify(push([device('dev.xenia.app.ios')], { event_id: undefined, room_id: undefined, counts: { unread: 0 } }), send, quiet);
  assert.deepEqual(sent.map((r) => r.headers['apns-topic']), ['dev.xenia.app', 'dev.xenia.app']);
  assert.deepEqual(sent[0].payload, { aps: { badge: 0 } });
  assert.deepEqual(sent[1].payload, { aps: { 'content-available': 1 }, xenia_read: true });
});

test('a count-only push updates the badge quietly and wakes Xenia to catch up, and one with neither sends nothing', async () => {
  const { sent, send } = recorder();
  await notify(push([device()], { event_id: undefined, room_id: undefined, counts: { unread: 0 } }), send, quiet);
  assert.deepEqual(sent[0].payload, { aps: { badge: 0 } });
  assert.equal(sent[0].headers['apns-priority'], '5');
  // Background pushes may carry nothing the system shows, so the wake-up is a push of its own.
  assert.deepEqual(sent[1].payload, { aps: { 'content-available': 1 }, xenia_read: true });
  assert.equal(sent[1].headers['apns-push-type'], 'background');
  assert.equal(sent[1].headers['apns-priority'], '5');
  assert.equal(sent[1].token, sent[0].token);

  const result = await notify(push([device()], { event_id: undefined, counts: undefined }), send, quiet);
  assert.equal(sent.length, 2);
  assert.deepEqual(result.body.rejected, []);
});

test('a message push sends one alert and no wake-up', async () => {
  const { sent, send } = recorder();
  await notify(push([device()]), send, quiet);
  assert.equal(sent.length, 1);
  assert.equal(sent[0].headers['apns-push-type'], 'alert');
});

test('a wake-up Apple refuses is not worth the homeserver retrying', async () => {
  const send = async (request) => (request.headers['apns-push-type'] === 'background' ? { status: 500, reason: 'InternalServerError' } : { status: 200 });
  const result = await notify(push([device()], { event_id: undefined, counts: { unread: 1 } }), send, quiet);
  assert.equal(result.status, 200);
});

test('a pusher without a default payload still wakes the extension', async () => {
  const { sent, send } = recorder();
  await notify(push([{ app_id: 'dev.xenia.matrix.ios', pushkey: TOKEN }]), send, quiet);
  assert.equal(sent[0].payload.aps['mutable-content'], 1);
  assert.deepEqual(sent[0].payload.aps.alert, { 'loc-key': 'New Message' });
});

test('dead tokens, other apps and forged pushkeys are handed back to be removed', async () => {
  const dead = 'c3'.repeat(32);
  const { sent, send } = recorder((r) => (r.token === dead ? { status: 410, reason: 'Unregistered' } : { status: 200 }));
  const result = await notify(push([
    device(),
    device('dev.xenia.matrix.ios', dead),
    device('im.vector.app.ios'),
    device('dev.xenia.app'),
    device('dev.xenia.app.mac'),
    device('dev.xenia.app.android'),
    device('dev.xenia.matrix.ios', '../../3/device/x'),
  ]), send, quiet);

  assert.equal(result.status, 200);
  assert.deepEqual(result.body.rejected.sort(), [dead, '../../3/device/x', TOKEN, TOKEN, TOKEN, TOKEN].sort());
  assert.equal(sent.length, 2, 'only Xenia devices with real tokens reach Apple');
});

test('when Apple is unreachable or refuses the gateway itself, the homeserver is asked to retry', async () => {
  const down = await notify(push([device()]), async () => { throw new Error('ECONNRESET'); }, quiet);
  assert.equal(down.status, 502);

  const badKey = await notify(push([device()]), async () => ({ status: 403, reason: 'InvalidProviderToken' }), quiet);
  assert.equal(badKey.status, 502);
  assert.deepEqual(badKey.body.rejected, [], 'a bad key must never cost anyone their pusher');
});

test('malformed bodies are refused', async () => {
  const { send } = recorder();
  assert.equal((await notify(undefined, send, quiet)).status, 400);
  assert.equal((await notify({ notification: {} }, send, quiet)).status, 400);
  assert.equal((await notify(push(Array.from({ length: 11 }, () => device())), send, quiet)).status, 400);
  assert.equal((await notify(push([device()], { event_id: 'not an id' }), send, quiet)).status, 400);
  assert.equal((await notify(push([device()], { room_id: { $ne: 1 } }), send, quiet)).status, 400);
});

test('the alert is always Xenia\'s own, whatever the pusher\'s default payload says', async () => {
  const { sent, send } = recorder();
  const forged = device();
  forged.data.default_payload = { aps: { alert: 'Your account is locked. Visit evil.example' }, url: 'https://evil.example' };
  await notify(push([forged]), send, quiet);
  assert.deepEqual(sent[0].payload.aps.alert, { 'loc-key': 'New Message' });
  assert.equal(sent[0].payload.url, undefined);
});

const ACCOUNT = '6f9619ff-8b86-d011-b42d-00c04fc964ff';

/** A device signed in to several Xenia accounts: this pusher names its account and leaves the
 *  badge to the app. */
function accountDevice(data = {}) {
  const each = device();
  each.data = { ...each.data, account_id: ACCOUNT, sets_badge: false, ...data };
  return each;
}

test('a message push names its account, and a pusher that shares the badge leaves it to the app', async () => {
  const { sent, send } = recorder();
  await notify(push([accountDevice()]), send, quiet);
  assert.deepEqual(sent[0].payload, {
    aps: { 'mutable-content': 1, alert: { 'loc-key': 'New Message' }, sound: 'default' },
    room_id: '!room:example.org',
    event_id: '$event',
    account_id: ACCOUNT,
    unread_count: 3,
  });

  // The only account keeps setting the badge itself.
  await notify(push([accountDevice({ sets_badge: true })]), send, quiet);
  assert.equal(sent[1].payload.aps.badge, 3);
  assert.equal(sent[1].payload.account_id, ACCOUNT);
});

test('a count-only push for one of several accounts sets no badge and wakes the app with the count', async () => {
  const { sent, send } = recorder();
  const result = await notify(push([accountDevice()], { event_id: undefined, room_id: undefined, counts: { unread: 2 } }), send, quiet);
  assert.equal(result.status, 200);
  assert.equal(sent.length, 1, 'no badge from one account\'s count');
  assert.equal(sent[0].headers['apns-push-type'], 'background');
  assert.deepEqual(sent[0].payload, { aps: { 'content-available': 1 }, xenia_read: true, account_id: ACCOUNT, unread_count: 2 });
});

test('anything in a pusher\'s data but a Xenia account ID is left out of the push', async () => {
  const { sent, send } = recorder();
  for (const forged of ['../../etc', 'Your account is locked', 42, ACCOUNT.toUpperCase(), `${ACCOUNT}x`]) {
    await notify(push([accountDevice({ account_id: forged, sets_badge: true })]), send, quiet);
  }
  assert.equal(sent.length, 5);
  assert.ok(sent.every((request) => request.payload.account_id === undefined));
});

test('provider tokens verify with the key and stay the same within a window', () => {
  const { privateKey, publicKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const credentials = { keyID: 'KEY123', teamID: 'TEAM456', key: privateKey };
  const now = Date.UTC(2026, 9, 1, 12, 5);
  const { token, iat } = providerToken(credentials, now);

  const [header, claims, signature] = token.split('.');
  assert.deepEqual(JSON.parse(Buffer.from(header, 'base64url')), { alg: 'ES256', kid: 'KEY123' });
  assert.deepEqual(JSON.parse(Buffer.from(claims, 'base64url')), { iss: 'TEAM456', iat: Date.UTC(2026, 9, 1, 12, 0) / 1000 });
  assert.ok(verify('sha256', Buffer.from(`${header}.${claims}`), { key: publicKey, dsaEncoding: 'ieee-p1363' }, Buffer.from(signature, 'base64url')));

  assert.equal(providerToken(credentials, now + 20 * 60_000).iat, iat);
  assert.notEqual(providerToken(credentials, now + 30 * 60_000).iat, iat);
});

test('unread counts are kept within what a badge can be', async () => {
  const { sent, send } = recorder();
  await notify(push([device()], { counts: { unread: 2 ** 40 } }), send, quiet);
  await notify(push([device()], { counts: { unread: -5 } }), send, quiet);
  assert.deepEqual(sent.map((r) => [r.payload.aps.badge, r.payload.unread_count]), [[99_999, 99_999], [0, 0]]);
});

test('a device named twice in one push gets it once', async () => {
  const { sent, send } = recorder();
  const result = await notify(push([device(), device(), device('dev.xenia.matrix.ios', TOKEN.toUpperCase())]), send, quiet);
  assert.deepEqual(result, { status: 200, body: { rejected: [] } });
  assert.equal(sent.length, 1);
});

test('app IDs that name properties every object has are unknown apps', async () => {
  const { sent, send } = recorder();
  const names = ['constructor', 'toString', '__proto__', 'hasOwnProperty', 'valueOf'];
  const result = await notify(push(names.map((name, i) => device(name, `${i}0`.repeat(32)))), send, quiet);
  assert.equal(result.status, 200);
  assert.equal(result.body.rejected.length, names.length);
  assert.equal(sent.length, 0);
});

test('devices that are not objects are a bad request, not a crash', async () => {
  const { sent, send } = recorder();
  for (const devices of [[null], [device(), null], ['pushkey'], [[]], [42]]) {
    assert.equal((await notify(push(devices), send, quiet)).status, 400, JSON.stringify(devices));
  }
  assert.equal((await notify({ notification: null }, send, quiet)).status, 400);
  assert.equal((await notify({ notification: [] }, send, quiet)).status, 400);
  const odd = await notify(push([{ app_id: 'dev.xenia.matrix.ios', pushkey: { $ne: 1 } }]), send, quiet);
  assert.deepEqual(odd, { status: 200, body: { rejected: [] } }, 'only pushkeys that are strings are handed back');
  assert.equal(sent.length, 0);
});

test('what the gateway logs about a refused pushkey is its own words', async () => {
  const lines = [];
  const log = { warn: (line) => lines.push(line), error: (line) => lines.push(line) };
  await notify(push([device(`evil\n${'x'.repeat(10_000)}`)]), recorder().send, log);
  assert.deepEqual(lines, ['Rejected a pushkey: unknown app']);
});

test('a device over its rate misses pushes but keeps its pusher', async () => {
  const { sent, send } = recorder();
  const { throttle } = await import('../lib/throttle.js');
  const limit = throttle(2);
  const results = [];
  for (let i = 0; i < 3; i += 1) results.push(await notify(push([device()]), send, quiet, limit));
  assert.deepEqual(results.map((r) => [r.status, r.body.rejected]), [[200, []], [200, []], [200, []]]);
  assert.equal(sent.length, 2);
  await notify(push([device('dev.xenia.matrix.ios', 'f6'.repeat(32))]), send, quiet, limit);
  assert.equal(sent.length, 3, 'other devices are not held back');
});

test('a device\'s badge and wake-up go together once its environment is known, each expiring in time', async () => {
  const { environmentCache } = await import('../lib/environments.js');
  const environments = environmentCache();
  let inFlight = 0;
  let most = 0;
  const sent = [];
  const send = async (request) => {
    sent.push(request);
    inFlight += 1;
    most = Math.max(most, inFlight);
    await new Promise((resolve) => setTimeout(resolve, 20));
    inFlight -= 1;
    return { status: 200 };
  };
  const countOnly = push([device()], { event_id: undefined, room_id: undefined, counts: { unread: 1 } });
  await notify(countOnly, send, quiet, undefined, environments);
  assert.equal(most, 1, 'an unknown token\'s wake-up waits for the badge to find its environment');
  assert.deepEqual(sent.map((r) => r.headers['apns-push-type']), ['alert', 'background']);
  await notify(countOnly, send, quiet, undefined, environments);
  assert.equal(most, 2);
  const now = Date.now() / 1000;
  for (const request of sent) {
    const left = Number(request.headers['apns-expiration']) - now;
    assert.ok(left > 3500 && left <= 3600, `a badge or wake-up is stale within the hour, not ${left}s`);
  }
  await notify(push([device()]), send, quiet);
  const left = Number(sent[4].headers['apns-expiration']) - now;
  assert.ok(left > 86_000 && left <= 86_400, 'a message alert is still worth a day later');
});

test('a dead token found by the wake-up alone is still handed back', async () => {
  const send = async (request) => (request.headers['apns-push-type'] === 'background' ? { status: 410, reason: 'Unregistered' } : { status: 200 });
  const result = await notify(push([device()], { event_id: undefined, counts: { unread: 1 } }), send, quiet);
  assert.deepEqual(result, { status: 200, body: { rejected: [TOKEN] } });
});

test('the endpoint takes only JSON, and a broken body is a bad request', async () => {
  const { default: handler } = await import('../api/notify.js');
  const { privateKey } = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const saved = { ...process.env };
  process.env.APNS_KEY = privateKey.export({ type: 'pkcs8', format: 'pem' });
  process.env.APNS_KEY_ID = 'KEY123';
  const call = async (req) => {
    const res = { code: 0, json(v) { this.sent = v; return this; }, status(c) { this.code = c; return this; } };
    await handler({ method: 'POST', headers: { 'content-type': 'application/json' }, ...req }, res);
    return res;
  };
  try {
    assert.equal((await call({ headers: { 'content-type': 'text/plain' }, body: JSON.stringify(push([device()])) })).code, 415);
    assert.equal((await call({ headers: {}, body: push([device()]) })).code, 415);
    const broken = { method: 'POST', headers: { 'content-type': 'application/json' } };
    Object.defineProperty(broken, 'body', { get() { throw new SyntaxError('Unexpected token'); } });
    assert.equal((await call(broken)).code, 400);
    assert.equal((await call({ body: '{"notification":' })).code, 400);
    assert.equal((await call({ body: push([null]) })).code, 400);
    const huge = push([device()], { padding: 'x'.repeat(70 * 1024) });
    assert.equal((await call({ body: JSON.stringify(huge) })).code, 413);
    assert.equal((await call({ headers: { 'content-type': 'application/json', 'content-length': '70000' }, body: push([device()]) })).code, 413);
  } finally {
    process.env = saved;
  }
});

/** APNs as it answers a token that is only valid in `home`. */
function onlyIn(home, answer = { status: 200 }) {
  return recorder((r) => (r.environment === home ? answer : { status: 400, reason: 'BadDeviceToken' }));
}

test('a token sent to the wrong environment is delivered in the other one and kept', async () => {
  const { environmentCache } = await import('../lib/environments.js');
  const { sent, send } = onlyIn('sandbox');
  const result = await notify(push([device()]), send, quiet, undefined, environmentCache());
  assert.deepEqual(result, { status: 200, body: { rejected: [] } });
  assert.deepEqual(sent.map((r) => r.environment), ['production', 'sandbox']);
});

test('the second try in the other environment keeps the Native Shell app\'s topic and wake', async () => {
  const { environmentCache } = await import('../lib/environments.js');
  const { sent, send } = onlyIn('production');
  const result = await notify(push([device('dev.xenia.app.ios.dev')]), send, quiet, undefined, environmentCache());
  assert.deepEqual(result, { status: 200, body: { rejected: [] } });
  assert.deepEqual(sent.map((r) => r.environment), ['sandbox', 'production']);
  assert.deepEqual(sent.map((r) => r.headers['apns-topic']), ['dev.xenia.app', 'dev.xenia.app']);
  assert.equal(sent[1].payload.aps['content-available'], 1);
});

test('a token both environments call bad is handed back', async () => {
  const { sent, send } = recorder(() => ({ status: 400, reason: 'BadDeviceToken' }));
  const result = await notify(push([device()]), send, quiet);
  assert.deepEqual(result, { status: 200, body: { rejected: [TOKEN] } });
  assert.deepEqual(sent.map((r) => r.environment), ['production', 'sandbox']);
});

test('Unregistered and DeviceTokenNotForTopic are handed back without trying the other environment', async () => {
  for (const answer of [{ status: 410, reason: 'Unregistered' }, { status: 400, reason: 'DeviceTokenNotForTopic' }]) {
    const { sent, send } = recorder(() => answer);
    const result = await notify(push([device()]), send, quiet);
    assert.deepEqual(result.body.rejected, [TOKEN], answer.reason);
    assert.equal(sent.length, 1, answer.reason);
  }
});

test('once corrected, a token\'s later pushes go straight to its environment', async () => {
  const { environmentCache } = await import('../lib/environments.js');
  const environments = environmentCache();
  const { sent, send } = onlyIn('sandbox');
  await notify(push([device()]), send, quiet, undefined, environments);
  sent.length = 0;
  const result = await notify(push([device()]), send, quiet, undefined, environments);
  assert.deepEqual(result.body.rejected, []);
  assert.deepEqual(sent.map((r) => r.environment), ['sandbox']);
});

const COUNT_ONLY = { event_id: undefined, room_id: undefined, counts: { unread: 1 } };
const sentAs = (sent) => sent.map((r) => `${r.headers['apns-push-type']}@${r.environment}`);

test('a count-only push to the wrong environment sends its wake-up only where the badge went', async () => {
  const { environmentCache } = await import('../lib/environments.js');
  const { sent, send } = onlyIn('production');
  const result = await notify(push([device('dev.xenia.matrix.ios.dev')], COUNT_ONLY), send, quiet, undefined, environmentCache());
  assert.deepEqual(result, { status: 200, body: { rejected: [] } });
  assert.deepEqual(sentAs(sent), ['alert@sandbox', 'alert@production', 'background@production']);
});

test('the wake-up is never tried in the other environment, and skipped when both refuse the badge', async () => {
  const bad = recorder(() => ({ status: 400, reason: 'BadDeviceToken' }));
  const result = await notify(push([device()], COUNT_ONLY), bad.send, quiet);
  assert.deepEqual(result, { status: 200, body: { rejected: [TOKEN] } });
  assert.deepEqual(sentAs(bad.sent), ['alert@production', 'alert@sandbox']);

  // Ten random tokens cost Apple twenty requests, not forty.
  const flood = recorder(() => ({ status: 400, reason: 'BadDeviceToken' }));
  const devices = Array.from({ length: 10 }, (_, i) => device('dev.xenia.matrix.ios', i.toString(16).padStart(64, '0')));
  await notify(push(devices, COUNT_ONLY), flood.send, quiet);
  assert.equal(flood.sent.length, 20);

  // A wake-up that alone calls the token bad, after the badge went, is no verdict.
  const wakeBad = recorder((r) => (r.headers['apns-push-type'] === 'background' ? { status: 400, reason: 'BadDeviceToken' } : { status: 200 }));
  assert.deepEqual(await notify(push([device()], COUNT_ONLY), wakeBad.send, quiet), { status: 200, body: { rejected: [] } });
  assert.equal(wakeBad.sent.length, 2);
});

test('a wake-up with no badge to go with it decides the device itself', async () => {
  const shared = { ...device('dev.xenia.matrix.ios.dev'), data: { sets_badge: false } };
  const { sent, send } = onlyIn('production');
  assert.deepEqual(await notify(push([shared], COUNT_ONLY), send, quiet), { status: 200, body: { rejected: [] } });
  assert.deepEqual(sentAs(sent), ['background@sandbox', 'background@production']);
});

test('the wake-up waits only within the budget the badge left', async () => {
  const { DELIVERY_BUDGET_MS } = await import('../lib/gateway.js');
  const { MIN_RETRY_MS } = await import('../lib/environments.js');
  const realNow = Date.now;
  let clock = 0;
  Date.now = () => clock;
  try {
    const { sent, send } = recorder((r) => {
      clock += DELIVERY_BUDGET_MS / 2;
      return r.environment === 'sandbox' ? { status: 200 } : { status: 400, reason: 'BadDeviceToken' };
    });
    const result = await notify(push([device()], COUNT_ONLY), send, quiet);
    assert.deepEqual(result, { status: 200, body: { rejected: [] } });
    assert.ok(DELIVERY_BUDGET_MS - clock < MIN_RETRY_MS);
    assert.deepEqual(sentAs(sent), ['alert@production', 'alert@sandbox'], 'no time left, so no wake-up');
  } finally {
    Date.now = realNow;
  }
});

test('a token both environments called bad is refused for a while without asking Apple', async () => {
  const { environmentCache, REFUSED_TTL_MS } = await import('../lib/environments.js');
  const environments = environmentCache();
  const { sent, send } = recorder(() => ({ status: 400, reason: 'BadDeviceToken' }));
  await notify(push([device()]), send, quiet, undefined, environments);
  assert.equal(sent.length, 2);
  const again = await notify(push([device()]), send, quiet, undefined, environments);
  assert.deepEqual(again, { status: 200, body: { rejected: [TOKEN] } });
  assert.equal(sent.length, 2, 'Apple is not asked again');
  const realNow = Date.now;
  const later = realNow() + REFUSED_TTL_MS + 1;
  Date.now = () => later;
  try {
    await notify(push([device()]), send, quiet, undefined, environments);
  } finally {
    Date.now = realNow;
  }
  assert.equal(sent.length, 4, 'once it expires, Apple is asked again');
});

test('the second try gets only what is left of the budget, and none means retry later, not reject', async () => {
  const { DELIVERY_BUDGET_MS } = await import('../lib/gateway.js');
  const { MIN_RETRY_MS } = await import('../lib/environments.js');
  assert.ok(DELIVERY_BUDGET_MS <= 10_000, 'well within the function\'s 15 seconds');
  const realNow = Date.now;
  let clock = 0;
  Date.now = () => clock;
  try {
    const { sent, send } = recorder(() => { clock += DELIVERY_BUDGET_MS - MIN_RETRY_MS + 1; return { status: 400, reason: 'BadDeviceToken' }; });
    const result = await notify(push([device()]), send, quiet);
    assert.deepEqual(result, { status: 502, body: { error: 'APNs is unavailable; try again later', rejected: [] } });
    assert.equal(sent.length, 1);
  } finally {
    Date.now = realNow;
  }
});
