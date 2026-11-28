// A best-effort limit on pushes per device token, per warm function instance. Instances don't
// share it, so it only blunts a flood from one client; the real limits are the Vercel Firewall's
// (see the README).

/** Pushes one device token may get per minute. A busy chat sends a few; a hundred is a flood. */
export const PER_MINUTE = 100;

/** Tokens remembered at once. The least recently pushed is forgotten first. */
export const MAX_TOKENS = 10_000;

const MINUTE_MS = 60_000;

/** Counts recent pushes per key. `allow(key)` is false once a key has had `limit` in the last
 *  minute, and counts the push otherwise. */
export function throttle(limit = PER_MINUTE, maxKeys = MAX_TOKENS) {
  const recent = new Map();
  return {
    allow(key, now = Date.now()) {
      const times = (recent.get(key) ?? []).filter((at) => now - at < MINUTE_MS);
      // Deleting and setting again moves the key to the end: the map stays in order of last use.
      recent.delete(key);
      const allowed = times.length < limit;
      if (allowed) times.push(now);
      recent.set(key, times);
      if (recent.size > maxKeys) recent.delete(recent.keys().next().value);
      return allowed;
    },
  };
}
