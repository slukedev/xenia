import { test } from 'node:test';
import assert from 'node:assert/strict';
import { environmentCache } from '../lib/environments.js';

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
