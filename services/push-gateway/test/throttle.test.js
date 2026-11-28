import { test } from 'node:test';
import assert from 'node:assert/strict';
import { throttle } from '../lib/throttle.js';

test('a key gets its limit each minute, and others are counted apart', () => {
  const limit = throttle(2);
  assert.deepEqual([limit.allow('a', 0), limit.allow('a', 1), limit.allow('a', 2)], [true, true, false]);
  assert.ok(limit.allow('b', 2));
  assert.ok(!limit.allow('a', 59_999), 'refused pushes do not count against it');
  assert.ok(limit.allow('a', 60_000), 'the first one is a minute old');
  assert.ok(!limit.allow('a', 60_000));
});

test('it remembers a bounded number of keys, forgetting the least recently pushed', () => {
  const limit = throttle(1, 2);
  limit.allow('a', 0);
  limit.allow('b', 0);
  assert.ok(!limit.allow('a', 1));
  limit.allow('c', 1);
  assert.ok(limit.allow('b', 2), 'b was the least recent, so it was forgotten');
  assert.ok(!limit.allow('c', 2));
});
