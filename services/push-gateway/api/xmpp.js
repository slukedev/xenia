// POST /api/xmpp: wake-ups from XMPP push servers (Quark's [push_gateway]).
import { relay, relaysFromEnvironment, replayCache } from '../lib/xmpp.js';
import { credentialsFromEnvironment, send } from '../lib/apns.js';
import { isJSON, readBody } from '../lib/request.js';
import { throttle } from '../lib/throttle.js';
import { environmentCache } from '../lib/environments.js';

let credentials;
let relays;
const seen = replayCache();
const limit = throttle();
const environments = environmentCache();

export default async function handler(req, res) {
  if (req.method === 'GET') {
    let configured = false;
    try { configured = relaysFromEnvironment().size > 0 && Boolean(process.env.APNS_KEY && process.env.APNS_KEY_ID); } catch {}
    return res.status(200).json({ gateway: 'xenia', network: 'xmpp', configured });
  }
  if (req.method !== 'POST') {
    return res.status(405).json({ error: 'Use POST' });
  }
  if (!isJSON(req)) {
    return res.status(415).json({ error: 'Send application/json' });
  }
  try {
    credentials ??= credentialsFromEnvironment();
    relays ??= relaysFromEnvironment();
    if (relays.size === 0) throw new Error('XMPP_RELAY_SECRETS is empty');
  } catch (error) {
    console.error(`Not configured: ${error.message}`);
    relays = undefined;
    // The relay keeps its devices and tries again on the next message.
    return res.status(503).json({ error: 'The gateway is not set up for XMPP yet' });
  }
  const { body, size } = readBody(req);
  const result = await relay(
    { body, signature: req.headers['x-quark-signature'], size },
    { relays, seen, throttle: limit, environments, send: (r, timeoutMs) => send(r, credentials, timeoutMs) },
  );
  return res.status(result.status).json(result.body);
}
