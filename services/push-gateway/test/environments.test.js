import { test } from 'node:test';
import assert from 'node:assert/strict';
import { REFUSED_TTL_MS, deliver, environmentCache } from '../lib/environments.js';

test('the corrected environments are bounded, forgetting the least recently used', () => {
  const environments = environmentCache(2);
  environments.set('a', 'sandbox');
  environments.set('b', 'sandbox');
  assert.equal(environments.get('a'), 'sandbox');
  environments.set('c', 'production');
  assert.equal(environments.size, 2);
  assert.equal(environments.get('b'), undefined, 'b was the least recent, so it was forgotten');
  assert.equal(environments.get('a'), 'sandbox');
  environments.delete('a');
  assert.equal(environments.get('a'), undefined);
});

test('tokens both environments called bad are remembered for a while, bounded', () => {
  const environments = environmentCache(10, { maxRefused: 2, refusedTtlMs: 1000 });
  environments.set('a', 'sandbox');
  environments.refuse('a', 0);
  assert.equal(environments.get('a'), undefined, 'a refused token has no known environment');
  assert.equal(environments.refused('a', 999), true);
  assert.equal(environments.refused('a', 1000), false, 'expired');
  assert.equal(environments.refusedSize, 0);
  environments.refuse('b', 0);
  environments.refuse('c', 0);
  environments.refuse('d', 0);
  assert.equal(environments.refusedSize, 2);
  assert.equal(environments.refused('b', 1), false, 'b was the oldest, so it was forgotten');
});

test('a refused token short-circuits without calling Apple, and a wake-up without retry is sent once', async () => {
  const environments = environmentCache();
  let clock = 0;
  const sent = [];
  const send = async (r) => { sent.push(r.environment); return { status: 400, reason: 'BadDeviceToken' }; };
  const options = { environments, budgetMs: 9_000, now: () => clock };
  assert.equal((await deliver({ environment: 'production', token: 't' }, send, options)).reason, 'BadDeviceToken');
  assert.deepEqual(sent, ['production', 'sandbox']);
  assert.equal((await deliver({ environment: 'production', token: 't' }, send, options)).reason, 'BadDeviceToken');
  assert.equal(sent.length, 2);
  clock = REFUSED_TTL_MS;
  await deliver({ environment: 'production', token: 't' }, send, options);
  assert.equal(sent.length, 4, 'asked again once it expired');

  sent.length = 0;
  await deliver({ environment: 'sandbox', token: 'u' }, send, { budgetMs: 9_000, retry: false });
  assert.deepEqual(sent, ['sandbox']);
});
