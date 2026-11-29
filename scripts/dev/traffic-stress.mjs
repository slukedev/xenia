#!/usr/bin/env node
// Live traffic for the stress profile (scripts/dev/seed-stress.mjs): crowd members post into
// @stress01's rooms at a steady rate, so the cost of each arriving message can be measured with
// many accounts open. Local test server only. Stops after --seconds (default 60).
//
//   node scripts/dev/traffic-stress.mjs --rate 5 --seconds 60
const HOMESERVER = process.env.XENIA_HOMESERVER ?? 'http://localhost:8008';
const AS_TOKEN = 'relay-dev-history-as-token';
const PASSWORD = 'relay-dev-password';

if (!/^https?:\/\/(localhost|127\.0\.0\.1|\[::1\])(:\d+)?$/.test(HOMESERVER)) {
  console.error(`Refusing to send to ${HOMESERVER}: this script only talks to a local test server.`);
  process.exit(1);
}
const arg = (name, fallback) => {
  const i = process.argv.indexOf(name);
  return i > 0 ? Number(process.argv[i + 1]) : fallback;
};
const rate = arg('--rate', 5);
const seconds = arg('--seconds', 60);

async function call(method, path, { token, as, body } = {}) {
  const url = new URL(`${HOMESERVER}/_matrix/client/v3${path}`);
  if (as) url.searchParams.set('user_id', as);
  const res = await fetch(url, {
    method,
    headers: { 'Content-Type': 'application/json', ...(token ? { Authorization: `Bearer ${token}` } : {}) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const json = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${json.errcode ?? ''}`);
  return json;
}

const login = await call('POST', '/login', {
  body: { type: 'm.login.password', identifier: { type: 'm.id.user', user: 'stress01' }, password: PASSWORD, initial_device_display_name: 'Traffic' },
});
const rooms = (await call('GET', '/joined_rooms', { token: login.access_token })).joined_rooms;
// Who can post where: each room's crowd members.
const posters = new Map();
for (const roomId of rooms.slice(0, 200)) {
  const members = await call('GET', `/rooms/${encodeURIComponent(roomId)}/joined_members`, { token: login.access_token });
  const crowd = Object.keys(members.joined).filter((id) => id.startsWith('@history_crowd'));
  if (crowd.length) posters.set(roomId, crowd);
}
const targets = [...posters.keys()];
console.log(`Posting ${rate}/s into ${targets.length} rooms for ${seconds}s`);
let sent = 0;
let txn = Date.now();
const end = Date.now() + seconds * 1000;
while (Date.now() < end) {
  const started = Date.now();
  const roomId = targets[Math.floor(Math.random() * targets.length)];
  const crowd = posters.get(roomId);
  const as = crowd[Math.floor(Math.random() * crowd.length)];
  call('PUT', `/rooms/${encodeURIComponent(roomId)}/send/m.room.message/t${txn++}`, {
    token: AS_TOKEN,
    as,
    body: { msgtype: 'm.text', body: `Live message ${sent}` },
  }).catch((e) => console.error(e.message));
  sent++;
  await new Promise((r) => setTimeout(r, Math.max(0, 1000 / rate - (Date.now() - started))));
}
console.log(`Sent ${sent} messages`);
