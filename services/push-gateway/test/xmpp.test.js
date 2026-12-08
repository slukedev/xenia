import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHmac } from 'node:crypto';
import { MAX_BODY_BYTES, WINDOW_MS, relay, relaysFromEnvironment, replayCache, signedText } from '../lib/xmpp.js';
import { throttle } from '../lib/throttle.js';

const SECRET = 'a-long-shared-secret-for-the-test-gateway';
const ACCOUNT = '3f2a9c1e-7b4d-4e8f-9a6b-0c1d2e3f4a5b';
const TOKEN = '5f0c2a4b6d8e1f3a5c7e9b1d3f5a7c9e5f0c2a4b6d8e1f3a5c7e9b1d3f5a7c9e';
const NOW = Date.UTC(2026, 10, 28, 12, 0);
const quiet = { warn() {}, error() {} };
const relays = new Map([['chat.example', SECRET]]);
let counter = 0;

/** A wake-up as Quark sends it. */
function wake(extra = {}) {
  counter += 1;
  return {
    v: 1, key: 'chat.example', id: counter.toString(16).padStart(32, '0'), ts: NOW, platform: 'apns', token: TOKEN,
    topic: 'dev.xenia.matrix', environment: 'sandbox', priority: 'high', account: ACCOUNT, count: 1, ...extra,
  };
}

/** What Quark computes: HMAC-SHA256 over the fields joined by line breaks. */
function quarkSignature(body, secret = SECRET) {
  const lines = ['quark-push-v1', ...['key', 'id', 'ts', 'platform', 'token', 'topic', 'environment', 'priority', 'account', 'count']
    .map((k) => (body[k] == null ? '' : String(body[k])))];
  return `v1=${createHmac('sha256', secret).update(lines.join('\n')).digest('hex')}`;
}

function signed(body, secret) {
  return { body, signature: quarkSignature(body, secret), size: JSON.stringify(body).length };
}

function recorder(answer = () => ({ status: 200 })) {
  const sent = [];
  return { sent, send: async (r) => { sent.push(r); return answer(r); } };
}

function deps(send, extra = {}) {
  return { relays, seen: replayCache(), throttle: throttle(), send, now: NOW, log: quiet, ...extra };
}

/** That an `apns-expiration` header lies about `seconds` from now. */
function assertExpiresIn(header, seconds) {
  const left = Number(header) - Date.now() / 1000;
  assert.ok(left > seconds - 60 && left <= seconds, `${header} is ${left} seconds away`);
}

test('a high-priority wake-up is an alert the extension can handle, naming only the account', async () => {
  const { sent, send } = recorder();
  const result = await relay(signed(wake()), deps(send));
  assert.deepEqual(result, { status: 200, body: { ok: true } });
  assert.equal(sent.length, 1);
  assert.equal(sent[0].environment, 'sandbox');
  assert.equal(sent[0].token, TOKEN);
  const { 'apns-expiration': expiration, ...headers } = sent[0].headers;
  assert.deepEqual(headers, { 'apns-topic': 'dev.xenia.matrix', 'apns-push-type': 'alert', 'apns-priority': '10' });
  assertExpiresIn(expiration, 24 * 3600);
  assert.deepEqual(sent[0].payload, {
    aps: { 'mutable-content': 1, alert: { 'loc-key': 'New Message' }, sound: 'default' },
    network: 'xmpp',
    account_id: ACCOUNT,
  });
});

test('a high-priority wake-up for the Native Shell app also wakes it in the background', async () => {
  const { sent, send } = recorder();
  const result = await relay(signed(wake({ topic: 'dev.xenia.app' })), deps(send));
  assert.deepEqual(result, { status: 200, body: { ok: true } });
  const { 'apns-expiration': expiration, ...headers } = sent[0].headers;
  assert.deepEqual(headers, { 'apns-topic': 'dev.xenia.app', 'apns-push-type': 'alert', 'apns-priority': '10' });
  assertExpiresIn(expiration, 24 * 3600);
  assert.deepEqual(sent[0].payload, {
    aps: { 'mutable-content': 1, 'content-available': 1, alert: { 'loc-key': 'New Message' }, sound: 'default' },
    network: 'xmpp',
    account_id: ACCOUNT,
  });

  await relay(signed(wake({ topic: 'dev.xenia.app', priority: 'normal' })), deps(send));
  assert.equal(sent[1].headers['apns-topic'], 'dev.xenia.app');
  assert.equal(sent[1].headers['apns-push-type'], 'background');
  assert.deepEqual(sent[1].payload, { aps: { 'content-available': 1 }, network: 'xmpp', account_id: ACCOUNT });
});

test('a wake-up naming no topic goes to the SwiftUI app', async () => {
  const { sent, send } = recorder();
  await relay(signed(wake({ topic: null })), deps(send));
  assert.equal(sent[0].headers['apns-topic'], 'dev.xenia.matrix');
  assert.equal(sent[0].payload.aps['content-available'], undefined);
});

test('a normal-priority wake-up is a silent background push', async () => {
  const { sent, send } = recorder();
  await relay(signed(wake({ priority: 'normal', environment: null, account: null })), deps(send));
  assert.equal(sent[0].environment, 'production', 'production unless the device said otherwise');
  const { 'apns-expiration': expiration, ...headers } = sent[0].headers;
  assert.deepEqual(headers, { 'apns-topic': 'dev.xenia.matrix', 'apns-push-type': 'background', 'apns-priority': '5' });
  assertExpiresIn(expiration, 3600);
  assert.equal(sent[0].headers['apns-collapse-id'], undefined, 'Apple keeps only the newest background push anyway');
  assert.deepEqual(sent[0].payload, { aps: { 'content-available': 1 }, network: 'xmpp' });
});

test('the signature is Quark\'s, over every field', () => {
  const body = wake({ id: '00ff'.padStart(32, '0'), ts: 1700000000000, count: 2 });
  assert.equal(signedText(body), `quark-push-v1\nchat.example\n${body.id}\n1700000000000\napns\n${TOKEN}\ndev.xenia.matrix\nsandbox\nhigh\n${ACCOUNT}\n2`);
});

test('wrong secrets, unknown relays and changed fields are refused before Apple is asked', async () => {
  const { sent, send } = recorder();
  assert.equal((await relay(signed(wake(), 'another-long-secret-nobody-shared-with-us'), deps(send))).status, 401);
  assert.equal((await relay(signed(wake({ key: 'stranger' })), deps(send))).status, 401);
  const tampered = signed(wake());
  tampered.body = { ...tampered.body, token: 'ab'.repeat(32) };
  assert.equal((await relay(tampered, deps(send))).status, 401);
  const unsigned = signed(wake());
  unsigned.signature = undefined;
  assert.equal((await relay(unsigned, deps(send))).status, 401);
  assert.equal(sent.length, 0);
});

test('stale, future and replayed requests are refused', async () => {
  const { sent, send } = recorder();
  assert.equal((await relay(signed(wake({ ts: NOW - WINDOW_MS - 1 })), deps(send))).status, 401);
  assert.equal((await relay(signed(wake({ ts: NOW + WINDOW_MS + 1 })), deps(send))).status, 401);
  assert.equal((await relay(signed(wake({ id: 'not-hex' })), deps(send))).status, 401);
  const seen = replayCache();
  const once = signed(wake());
  assert.equal((await relay(once, deps(send, { seen }))).status, 200);
  assert.equal((await relay(once, deps(send, { seen }))).status, 409);
  assert.equal(sent.length, 1);
});

test('the replay cache forgets IDs only once they are past the window, and is full rather than forgetful', () => {
  const seen = replayCache(3);
  assert.equal(seen.remember('a', 0), 'new');
  assert.equal(seen.remember('a', 1), 'seen');
  assert.equal(seen.remember('a', 2 * WINDOW_MS + 1), 'new', 'long past the window');
  for (const id of ['b', 'c']) assert.equal(seen.remember(id, 2 * WINDOW_MS + 2), 'new');
  assert.equal(seen.remember('d', 2 * WINDOW_MS + 3), 'full');
  assert.equal(seen.remember('a', 2 * WINDOW_MS + 3), 'seen', 'still remembered while full');
  assert.equal(seen.remember('d', 4 * WINDOW_MS + 2), 'new', 'room again once the oldest expire');
});

test('a full replay cache refuses wake-ups for the relay to retry, without asking Apple', async () => {
  const { sent, send } = recorder();
  const seen = replayCache(1);
  assert.equal((await relay(signed(wake()), deps(send, { seen }))).status, 200);
  assert.equal((await relay(signed(wake()), deps(send, { seen }))).status, 503);
  assert.equal(sent.length, 1);
});

test('one device gets a limited number of wake-ups a minute, then 429 so the relay keeps it', async () => {
  const { sent, send } = recorder();
  const limit = throttle(2);
  const each = () => relay(signed(wake()), deps(send, { throttle: limit }));
  assert.deepEqual([(await each()).status, (await each()).status, (await each()).status], [200, 200, 429]);
  assert.equal((await relay(signed(wake({ token: 'ab'.repeat(32) })), deps(send, { throttle: limit }))).status, 200, 'other devices are not held back');
  assert.equal(sent.length, 3);
});

test('oversized, malformed and unservable requests never reach Apple', async () => {
  const { sent, send } = recorder();
  const big = signed(wake());
  big.size = MAX_BODY_BYTES + 1;
  assert.equal((await relay(big, deps(send))).status, 413);
  assert.equal((await relay({ body: undefined, size: 2 }, deps(send))).status, 400);
  assert.equal((await relay(signed({ ...wake(), extra: 'field' }), deps(send))).status, 400);
  assert.equal((await relay(signed(wake({ account: 'line\nbreak' })), deps(send))).status, 400);
  assert.equal((await relay(signed(wake({ count: -1 })), deps(send))).status, 400);
  assert.equal((await relay(signed(wake({ v: 2 })), deps(send))).status, 501, 'a newer format is retried, never a reason to forget the device');
  assert.equal((await relay(signed(wake({ v: undefined })), deps(send))).status, 501);
  assert.equal((await relay(signed(wake({ platform: 'fcm', token: 'eeDX:APA91b' })), deps(send))).status, 422);
  assert.equal((await relay(signed(wake({ token: '../../3/device/x' })), deps(send))).status, 400);
  assert.equal((await relay(signed(wake({ topic: 'im.vector.app' })), deps(send))).status, 400);
  assert.equal((await relay(signed(wake({ topic: 'dev.xenia.other' })), deps(send))).status, 400);
  assert.equal((await relay(signed(wake({ topic: 'constructor' })), deps(send))).status, 400);
  assert.equal((await relay(signed(wake({ environment: 'staging' })), deps(send))).status, 400);
  assert.equal((await relay(signed(wake({ priority: 'urgent' })), deps(send))).status, 400);
  assert.equal(sent.length, 0);
});

test('Apple\'s answers become ones the relay acts on', async () => {
  const dead = await relay(signed(wake()), deps(async () => ({ status: 410, reason: 'Unregistered' })));
  assert.deepEqual(dead, { status: 410, body: { error: 'unregistered' } });
  const badToken = await relay(signed(wake()), deps(async () => ({ status: 400, reason: 'BadDeviceToken' })));
  assert.equal(badToken.status, 410);
  assert.equal((await relay(signed(wake()), deps(async () => ({ status: 429, reason: 'TooManyRequests' })))).status, 429);
  const badKey = await relay(signed(wake()), deps(async () => ({ status: 403, reason: 'InvalidProviderToken' })));
  assert.equal(badKey.status, 502, 'a gateway problem must never cost a device its registration');
  assert.equal((await relay(signed(wake()), deps(async () => { throw new Error('ECONNRESET'); }))).status, 502);
});

test('relay secrets come from the environment, one per server', () => {
  const parsed = relaysFromEnvironment({ XMPP_RELAY_SECRETS: ` chat.example=${SECRET}, other-server=${SECRET}x ` });
  assert.deepEqual([...parsed.keys()], ['chat.example', 'other-server']);
  assert.equal(parsed.get('other-server'), `${SECRET}x`);
  assert.equal(relaysFromEnvironment({}).size, 0);
  assert.throws(() => relaysFromEnvironment({ XMPP_RELAY_SECRETS: 'chat.example=short' }));
  assert.throws(() => relaysFromEnvironment({ XMPP_RELAY_SECRETS: SECRET }));
  assert.throws(() => relaysFromEnvironment({ XMPP_RELAY_SECRETS: `bad key=${SECRET}` }));
  assert.throws(() => relaysFromEnvironment({ XMPP_RELAY_SECRETS: `chat.example=${SECRET},chat.example=${SECRET}x` }), /twice/);
});

test('the endpoint answers 503 until it has a key and relay secrets, so relays keep their devices', async () => {
  const { default: handler } = await import('../api/xmpp.js');
  const saved = { ...process.env };
  delete process.env.APNS_KEY;
  delete process.env.XMPP_RELAY_SECRETS;
  const call = async (req) => {
    const res = { code: 0, json(v) { this.sent = v; return this; }, status(c) { this.code = c; return this; } };
    await handler({ headers: {}, ...req }, res);
    return res;
  };
  try {
    const health = await call({ method: 'GET' });
    assert.deepEqual([health.code, health.sent], [200, { gateway: 'xenia', network: 'xmpp', configured: false }]);
    const json = { 'content-type': 'application/json' };
    assert.equal((await call({ method: 'POST', headers: json, body: signed(wake()).body })).code, 503);
    assert.equal((await call({ method: 'POST', headers: { 'content-type': 'text/plain' }, body: JSON.stringify(signed(wake()).body) })).code, 415);
    assert.equal((await call({ method: 'POST', body: signed(wake()).body })).code, 415);
    assert.equal((await call({ method: 'PUT' })).code, 405);
  } finally {
    process.env = saved;
  }
});

test('an account label that is not a Xenia account ID is signed but not forwarded', async () => {
  const { sent, send } = recorder();
  const result = await relay(signed(wake({ account: 'alice@chat.example' })), deps(send));
  assert.equal(result.status, 200);
  assert.deepEqual(sent[0].payload, {
    aps: { 'mutable-content': 1, alert: { 'loc-key': 'New Message' }, sound: 'default' },
    network: 'xmpp',
  });
});

test('an XMPP wake-up names its account the way a Matrix push does', async () => {
  const { apnsPayload } = await import('../lib/gateway.js');
  const { sent, send } = recorder();
  await relay(signed(wake()), deps(send));
  const matrix = apnsPayload({ room_id: '!r:x', event_id: '$e', counts: {} }, { data: { account_id: ACCOUNT } });
  assert.equal(sent[0].payload.account_id, matrix.account_id);
});

test('a wake-up to the wrong environment is delivered in the other one, not refused', async () => {
  const { environmentCache } = await import('../lib/environments.js');
  const environments = environmentCache();
  const { sent, send } = recorder((r) => (r.environment === 'production' ? { status: 200 } : { status: 400, reason: 'BadDeviceToken' }));
  assert.deepEqual(await relay(signed(wake()), deps(send, { environments })), { status: 200, body: { ok: true } });
  assert.deepEqual(sent.map((r) => r.environment), ['sandbox', 'production']);

  sent.length = 0;
  assert.equal((await relay(signed(wake()), deps(send, { environments }))).status, 200);
  assert.deepEqual(sent.map((r) => r.environment), ['production'], 'later wake-ups go straight there');
});

test('a token is 410 only when both environments call it bad, and Unregistered at once', async () => {
  const bad = recorder(() => ({ status: 400, reason: 'BadDeviceToken' }));
  assert.equal((await relay(signed(wake()), deps(bad.send))).status, 410);
  assert.deepEqual(bad.sent.map((r) => r.environment), ['sandbox', 'production']);

  const gone = recorder(() => ({ status: 410, reason: 'Unregistered' }));
  assert.equal((await relay(signed(wake()), deps(gone.send))).status, 410);
  assert.equal(gone.sent.length, 1);

  const otherApp = recorder(() => ({ status: 400, reason: 'DeviceTokenNotForTopic' }));
  assert.equal((await relay(signed(wake()), deps(otherApp.send))).status, 410);
  assert.equal(otherApp.sent.length, 1);

  const keyThere = recorder((r) => (r.environment === 'sandbox' ? { status: 400, reason: 'BadDeviceToken' } : { status: 403, reason: 'InvalidProviderToken' }));
  assert.equal((await relay(signed(wake()), deps(keyThere.send))).status, 502, 'no verdict from the other environment keeps the device');
});

test('a wake-up and its second try fit within Quark\'s 10 seconds', async () => {
  const { DELIVERY_BUDGET_MS } = await import('../lib/xmpp.js');
  const { deliver } = await import('../lib/environments.js');
  const { TIMEOUT_MS } = await import('../lib/apns.js');
  // The first answer comes as late as it can; the second try gets only what is left.
  let clock = 0;
  const timeouts = [];
  const send = async (r, timeoutMs) => { timeouts.push(timeoutMs); clock += timeoutMs; return { status: 400, reason: 'BadDeviceToken' }; };
  await deliver({ environment: 'sandbox', token: TOKEN }, send, { budgetMs: DELIVERY_BUDGET_MS, now: () => clock });
  assert.equal(timeouts[0], TIMEOUT_MS);
  assert.ok(TIMEOUT_MS + timeouts[1] <= DELIVERY_BUDGET_MS && DELIVERY_BUDGET_MS <= 7_000);
});

test('a token both environments called bad gets 410 again without asking Apple', async () => {
  const { environmentCache } = await import('../lib/environments.js');
  const environments = environmentCache();
  const bad = recorder(() => ({ status: 400, reason: 'BadDeviceToken' }));
  assert.equal((await relay(signed(wake()), deps(bad.send, { environments }))).status, 410);
  assert.equal(bad.sent.length, 2);
  assert.equal((await relay(signed(wake()), deps(bad.send, { environments }))).status, 410);
  assert.equal(bad.sent.length, 2, 'Apple is not asked again');
});
