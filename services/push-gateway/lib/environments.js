// Which APNs environment a token belongs to. A pusher's app ID (or a relay's `environment`) says
// which, but a device can be wrong about it, and Apple answers BadDeviceToken alike for a garbage
// token and for a good one sent to the other environment. So a token called bad is tried once in
// the other environment before anyone is told to drop it, and a token both environments called
// bad is refused for a while without asking Apple again.

import { TIMEOUT_MS } from './apns.js';

export const OTHER_ENVIRONMENT = { production: 'sandbox', sandbox: 'production' };

/** Tokens whose environment is remembered at once. The least recently used is forgotten first. */
export const MAX_CORRECTED = 10_000;

/** Tokens both environments called bad, remembered at once, and for how long. */
export const MAX_REFUSED = 10_000;
export const REFUSED_TTL_MS = 10 * 60_000;

/** The least time worth giving the second try. With less left, the push is retried later instead. */
export const MIN_RETRY_MS = 1_000;

/** Per warm instance: the environment each token last took a push in, so later pushes go straight
 *  there, and the tokens both environments lately called bad. */
export function environmentCache(maxTokens = MAX_CORRECTED, { maxRefused = MAX_REFUSED, refusedTtlMs = REFUSED_TTL_MS } = {}) {
  const known = new Map();
  const refused = new Map();
  const touch = (map, key, value, max) => {
    map.delete(key);
    map.set(key, value);
    if (map.size > max) map.delete(map.keys().next().value);
  };
  return {
    get(token) {
      const environment = known.get(token);
      if (environment) touch(known, token, environment, maxTokens);
      return environment;
    },
    set(token, environment) {
      refused.delete(token);
      touch(known, token, environment, maxTokens);
    },
    delete(token) { known.delete(token); },
    get size() { return known.size; },
    /** Remembers that both environments called `token` bad. */
    refuse(token, now = Date.now()) {
      known.delete(token);
      touch(refused, token, now + refusedTtlMs, maxRefused);
    },
    /** Whether both environments called `token` bad within the last REFUSED_TTL_MS. */
    refused(token, now = Date.now()) {
      const until = refused.get(token);
      if (until === undefined) return false;
      if (until <= now) {
        refused.delete(token);
        return false;
      }
      return true;
    },
    get refusedSize() { return refused.size; },
  };
}

/**
 * Sends `request` (`{ environment, token, ... }`) with `send(request, timeoutMs)`, to the
 * environment `environments` remembers for the token or else the request's own. On BadDeviceToken
 * it tries the other environment once, within `budgetMs` for both. Resolves to the last answer,
 * `{ status, reason, environment }`; BadDeviceToken only when both environments said so, now or
 * within REFUSED_TTL_MS (then without calling `send`), or `retry` is false. Throws when Apple couldn't be reached, or
 * no time was left for the second try.
 */
export async function deliver(request, send, { environments, budgetMs, retry = true, now = Date.now } = {}) {
  const first = environments?.get(request.token) ?? request.environment;
  const startedAt = now();
  if (environments?.refused(request.token, startedAt)) {
    return { status: 400, reason: 'BadDeviceToken', environment: first, remembered: true };
  }
  const answer = await send({ ...request, environment: first }, Math.min(TIMEOUT_MS, budgetMs));
  if (answer.status === 200) environments?.set(request.token, first);
  if (!retry || answer.status !== 400 || answer.reason !== 'BadDeviceToken') return { ...answer, environment: first };
  const left = budgetMs - (now() - startedAt);
  if (left < MIN_RETRY_MS) throw new Error(`No time left to try the token outside ${first}`);
  const second = OTHER_ENVIRONMENT[first];
  const retried = await send({ ...request, environment: second }, Math.min(TIMEOUT_MS, left));
  if (retried.status === 200) environments?.set(request.token, second);
  else if (retried.status === 400 && retried.reason === 'BadDeviceToken') environments?.refuse(request.token, now());
  return { ...retried, environment: second };
}
