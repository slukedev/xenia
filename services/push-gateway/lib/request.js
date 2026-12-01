// What both endpoints need from a Vercel request before they look at the push.

/** Whether the request says it carries JSON. A page on another site can POST text/plain to the
 *  gateway without asking first, but never application/json. */
export function isJSON(req) {
  return /^application\/json\s*(;|$)/i.test(req.headers?.['content-type'] ?? '');
}

/** The parsed body, undefined when it isn't JSON, and its length in bytes. */
export function readBody(req) {
  let raw;
  try {
    // Vercel parses the body on first access and throws on broken JSON.
    raw = req.body;
  } catch {
    return { body: undefined, size: Number(req.headers?.['content-length']) || 0 };
  }
  const body = typeof raw === 'string' ? safeParse(raw) : raw;
  const declared = Number(req.headers?.['content-length']);
  const size = declared > 0 ? declared : Buffer.byteLength(typeof raw === 'string' ? raw : JSON.stringify(body ?? null));
  return { body, size };
}

function safeParse(text) {
  try { return JSON.parse(text); } catch { return undefined; }
}
