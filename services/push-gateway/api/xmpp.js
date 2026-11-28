// POST /api/xmpp: wake-ups from XMPP push servers (Quark's [push_gateway]).
import { relay, relaysFromEnvironment, replayCache } from '../lib/xmpp.js';
import { credentialsFromEnvironment, send } from '../lib/apns.js';

let credentials;
let relays;
const seen = replayCache();

export default async function handler(req, res) {
  if (req.method === 'GET') {
    let configured = false;
    try { configured = relaysFromEnvironment().size > 0 && Boolean(process.env.APNS_KEY && process.env.APNS_KEY_ID); } catch {}
    return res.status(200).json({ gateway: 'xenia', network: 'xmpp', configured });
  }
  if (req.method !== 'POST') {
    return res.status(405).json({ error: 'Use POST' });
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
  let raw;
  try {
    // Vercel parses the body on first access and throws on broken JSON.
    raw = req.body;
  } catch {
    return res.status(400).json({ error: 'Malformed wake-up' });
  }
  const body = typeof raw === 'string' ? safeParse(raw) : raw;
  const declared = Number(req.headers['content-length']);
  const size = declared > 0 ? declared : Buffer.byteLength(typeof raw === 'string' ? raw : JSON.stringify(body ?? null));
  const result = await relay({ body, signature: req.headers['x-quark-signature'], size }, { relays, seen, send: (r) => send(r, credentials) });
  return res.status(result.status).json(result.body);
}

function safeParse(text) {
  try { return JSON.parse(text); } catch { return undefined; }
}
