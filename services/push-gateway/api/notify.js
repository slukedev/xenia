// POST /_matrix/push/v1/notify (vercel.json routes it here).
import { MAX_BODY_BYTES, notify } from '../lib/gateway.js';
import { credentialsFromEnvironment, send } from '../lib/apns.js';
import { isJSON, readBody } from '../lib/request.js';
import { throttle } from '../lib/throttle.js';
import { environmentCache } from '../lib/environments.js';

let credentials;
const limit = throttle();
const environments = environmentCache();

export default async function handler(req, res) {
  if (req.method === 'GET') {
    // A health check: is the gateway up, and does it have Xenia's key?
    return res.status(200).json({ gateway: 'xenia', configured: Boolean(process.env.APNS_KEY && process.env.APNS_KEY_ID) });
  }
  if (req.method !== 'POST') {
    return res.status(405).json({ errcode: 'M_UNRECOGNIZED', error: 'Use POST' });
  }
  if (!isJSON(req)) {
    return res.status(415).json({ errcode: 'M_NOT_JSON', error: 'Send application/json' });
  }
  try {
    credentials ??= credentialsFromEnvironment();
  } catch (error) {
    console.error(`Not configured: ${error.message}`);
    // The homeserver keeps retrying with backoff, so pushes resume once the key is added.
    return res.status(503).json({ error: 'The gateway has no APNs key yet' });
  }
  const { body, size } = readBody(req);
  if (size > MAX_BODY_BYTES) {
    return res.status(413).json({ errcode: 'M_TOO_LARGE', error: 'Too large' });
  }
  const result = await notify(body, (request, timeoutMs) => send(request, credentials, timeoutMs), console, limit, environments);
  return res.status(result.status).json(result.body);
}
