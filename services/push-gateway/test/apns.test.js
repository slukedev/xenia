import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createServer } from 'node:net';
import { generateKeyPairSync } from 'node:crypto';
import { HOSTS, currentToken, send } from '../lib/apns.js';

const credentials = () => ({ keyID: 'KEY123', teamID: 'TEAM456', key: generateKeyPairSync('ec', { namedCurve: 'P-256' }).privateKey });

test('the provider token is signed once per window, not once per push', () => {
  const key = credentials();
  const now = Date.UTC(2026, 9, 1, 12, 5);
  // ES256 signatures are randomized, so an equal token is one that wasn't signed again.
  const token = currentToken(key, now);
  assert.equal(currentToken(key, now + 20 * 60_000), token);
  assert.notEqual(currentToken(key, now + 30 * 60_000), token);
  assert.notEqual(currentToken(credentials(), now + 30 * 60_000), currentToken(key, now + 30 * 60_000), 'another key signs its own');
});

test('a push to a host that never answers gives up in time', async () => {
  // Takes the connection and says nothing, like a socket the network silently dropped.
  const server = createServer(() => {}).listen(0);
  await new Promise((resolve) => server.once('listening', resolve));
  HOSTS.silent = `https://127.0.0.1:${server.address().port}`;
  const started = Date.now();
  try {
    await assert.rejects(send({ environment: 'silent', token: 'ab'.repeat(32), headers: {}, payload: {} }, credentials(), 200), /No answer/);
    assert.ok(Date.now() - started < 2_000);
  } finally {
    delete HOSTS.silent;
    server.close();
  }
});
