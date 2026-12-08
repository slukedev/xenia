// Which APNs environment a token belongs to. A pusher's app ID (or a relay's `environment`) says
// which, but a device can be wrong about it, and Apple answers BadDeviceToken alike for a garbage
// token and for a good one sent to the other environment. So a token called bad is tried once in
// the other environment before anyone is told to drop it.

import { TIMEOUT_MS } from './apns.js';

export const OTHER_ENVIRONMENT = { production: 'sandbox', sandbox: 'production' };

/** Corrected tokens remembered at once. The least recently used is forgotten first. */
export const MAX_CORRECTED = 10_000;

/** The least time worth giving the second try. With less left, the push is retried later instead. */
export const MIN_RETRY_MS = 1_000;

/** Per warm instance: the environment each token turned out to be in, where it isn't the one its
 *  device names, so later pushes go straight there. */
export function environmentCache(maxTokens = MAX_CORRECTED) {
  const corrected = new Map();
  return {
    get(token) {
      const environment = corrected.get(token);
      if (environment) {
        corrected.delete(token);
        corrected.set(token, environment);
      }
      return environment;
    },
    set(token, environment) {
      corrected.delete(token);
      corrected.set(token, environment);
      if (corrected.size > maxTokens) corrected.delete(corrected.keys().next().value);
    },
    delete(token) { corrected.delete(token); },
    get size() { return corrected.size; },
  };
}

/**
 * Sends `request` (`{ environment, token, ... }`) with `send(request, timeoutMs)`, to the
 * environment `environments` remembers for the token or else the request's own. On BadDeviceToken
 * it tries the other environment once, within `budgetMs` for both. Resolves to the last answer,
 * `{ status, reason, environment }`; BadDeviceToken only when both environments said so. Throws
 * when Apple couldn't be reached, or no time was left for the second try.
 */
export async function deliver(request, send, { environments, budgetMs, now = Date.now } = {}) {
  const first = environments?.get(request.token) ?? request.environment;
  const startedAt = now();
  const answer = await send({ ...request, environment: first }, Math.min(TIMEOUT_MS, budgetMs));
  if (answer.status !== 400 || answer.reason !== 'BadDeviceToken') return { ...answer, environment: first };
  const left = budgetMs - (now() - startedAt);
  if (left < MIN_RETRY_MS) throw new Error(`No time left to try the token outside ${first}`);
  const second = OTHER_ENVIRONMENT[first];
  const retried = await send({ ...request, environment: second }, Math.min(TIMEOUT_MS, left));
  if (retried.status === 200 && environments) {
    if (second === request.environment) environments.delete(request.token);
    else environments.set(request.token, second);
  }
  return { ...retried, environment: second };
}
