#!/usr/bin/env node
// Adds what the demo needs on top of scripts/dev/seed-homeserver.mjs: photos and files, replies,
// reactions, edits, a poll, pinned conversations, and read state (some conversations read, some
// waiting). Runs once: it marks @luke:localhost's account data (dev.xenia.demo) when done.
// Needs ImageMagick (`convert`) for the photos.
//
//   node scripts/dev/seed-homeserver.mjs && node apps/xenia/scripts/demo-seed.mjs
import { execFileSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { HOMESERVER, PASSWORD } from '../../../scripts/dev/seed-homeserver.mjs';

const VERSION = 1;
const MARK = 'dev.xenia.demo';
const repo = join(dirname(fileURLToPath(import.meta.url)), '../../..');

if (!/^https?:\/\/(localhost|127\.0\.0\.1|\[::1\])(:\d+)?$/.test(HOMESERVER)) {
  console.error(`Refusing to seed ${HOMESERVER}: the demo only fills a local test server.`);
  process.exit(1);
}

async function api(token, method, path, body, base = '/_matrix/client/v3') {
  const res = await fetch(`${HOMESERVER}${base}${path}`, {
    method,
    headers: { 'Content-Type': 'application/json', ...(token ? { Authorization: `Bearer ${token}` } : {}) },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const json = await res.json().catch(() => ({}));
  if (!res.ok) {
    const err = new Error(`${method} ${path}: ${res.status} ${json.errcode ?? ''} ${json.error ?? ''}`);
    err.errcode = json.errcode;
    throw err;
  }
  return json;
}

async function login(user) {
  const r = await api(null, 'POST', '/login', {
    type: 'm.login.password',
    identifier: { type: 'm.id.user', user },
    password: PASSWORD,
    initial_device_display_name: 'Demo seed',
  });
  return { name: user, userId: r.user_id, token: r.access_token };
}

const room = async (user, alias) =>
  (await api(user.token, 'GET', `/directory/room/${encodeURIComponent(`#${alias}:localhost`)}`)).room_id;

async function dm(user, other) {
  const direct = await api(user.token, 'GET', `/user/${encodeURIComponent(user.userId)}/account_data/m.direct`);
  const id = direct[`@${other}:localhost`]?.[0];
  if (!id) throw new Error(`No DM between ${user.userId} and @${other}:localhost; run seed-homeserver.mjs first`);
  return id;
}

let txn = Date.now();
const send = async (user, roomId, type, content) =>
  (await api(user.token, 'PUT', `/rooms/${encodeURIComponent(roomId)}/send/${type}/${txn++}`, content)).event_id;
const say = (user, roomId, body) => send(user, roomId, 'm.room.message', { msgtype: 'm.text', body });

/** The newest text message in a room whose body contains `words`. */
async function find(user, roomId, words) {
  const { chunk } = await api(user.token, 'GET', `/rooms/${encodeURIComponent(roomId)}/messages?dir=b&limit=100`);
  const event = chunk.find((e) => e.type === 'm.room.message' && e.content?.body?.includes(words));
  if (!event) throw new Error(`No message with "${words}" in ${roomId}`);
  return event;
}

const react = (user, roomId, event, key) =>
  send(user, roomId, 'm.reaction', { 'm.relates_to': { rel_type: 'm.annotation', event_id: event.event_id, key } });

async function replyTo(user, roomId, event, body) {
  return send(user, roomId, 'm.room.message', {
    msgtype: 'm.text',
    body,
    'm.relates_to': { 'm.in_reply_to': { event_id: event.event_id } },
  });
}

async function edit(user, roomId, event, body) {
  return send(user, roomId, 'm.room.message', {
    msgtype: 'm.text',
    body: `* ${body}`,
    'm.new_content': { msgtype: 'm.text', body },
    'm.relates_to': { rel_type: 'm.replace', event_id: event.event_id },
  });
}

async function upload(user, bytes, mimetype, filename) {
  const res = await fetch(`${HOMESERVER}/_matrix/media/v3/upload?filename=${encodeURIComponent(filename)}`, {
    method: 'POST',
    headers: { 'Content-Type': mimetype, Authorization: `Bearer ${user.token}` },
    body: bytes,
  });
  const { content_uri: uri } = await res.json();
  if (!uri) throw new Error(`Upload of ${filename} failed: ${res.status}`);
  return uri;
}

/** A soft, photo-like JPEG from ImageMagick's plasma, the same for the same seed. */
function picture(seed, w, h, colors) {
  return execFileSync('convert', ['-seed', String(seed), '-size', `${w}x${h}`, `plasma:${colors}`, '-blur', '0x6', '-quality', '82', 'jpg:-']);
}

async function photo(user, roomId, { seed, w, h, colors, name, caption }) {
  const bytes = picture(seed, w, h, colors);
  const url = await upload(user, bytes, 'image/jpeg', name);
  const info = { mimetype: 'image/jpeg', size: bytes.length, w, h };
  return send(user, roomId, 'm.room.message', caption
    ? { msgtype: 'm.image', body: caption, filename: name, url, info }
    : { msgtype: 'm.image', body: name, url, info });
}

/** A one-page PDF with a few lines of text. */
function pdf(lines) {
  const text = lines.map((l, i) => `BT /F1 14 Tf 72 ${720 - i * 22} Td (${l.replace(/[()\\]/g, '\\$&')}) Tj ET`).join('\n');
  const objects = [
    '<< /Type /Catalog /Pages 2 0 R >>',
    '<< /Type /Pages /Kids [3 0 R] /Count 1 >>',
    '<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>',
    `<< /Length ${text.length} >>\nstream\n${text}\nendstream`,
    '<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>',
  ];
  let out = '%PDF-1.4\n';
  const offsets = objects.map((body, i) => {
    const at = out.length;
    out += `${i + 1} 0 obj\n${body}\nendobj\n`;
    return at;
  });
  const xref = out.length;
  out += `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n${offsets.map((o) => `${String(o).padStart(10, '0')} 00000 n \n`).join('')}`;
  out += `trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return Buffer.from(out, 'latin1');
}

async function file(user, roomId, bytes, mimetype, name) {
  const url = await upload(user, bytes, mimetype, name);
  return send(user, roomId, 'm.room.message', { msgtype: 'm.file', body: name, url, info: { mimetype, size: bytes.length } });
}

async function markRead(user, roomId) {
  const { chunk } = await api(user.token, 'GET', `/rooms/${encodeURIComponent(roomId)}/messages?dir=b&limit=1`);
  if (!chunk[0]) return;
  await api(user.token, 'POST', `/rooms/${encodeURIComponent(roomId)}/read_markers`, {
    'm.fully_read': chunk[0].event_id,
    'm.read': chunk[0].event_id,
  });
}

const pin = (user, roomId, order) =>
  api(user.token, 'PUT', `/user/${encodeURIComponent(user.userId)}/rooms/${encodeURIComponent(roomId)}/tags/m.favourite`, { order });

async function main() {
  const luke = await login('luke');
  const done = await api(luke.token, 'GET', `/user/${encodeURIComponent(luke.userId)}/account_data/${MARK}`).catch(() => ({}));
  if (done.version >= VERSION) {
    console.log('Demo data already there.');
    return;
  }
  const [maya, sam, priya, jordan, alex] = await Promise.all(['maya', 'sam', 'priya', 'jordan', 'alex'].map(login));

  // Everything Luke has so far counts as read; what follows is what waits for him.
  const { joined_rooms: joined } = await api(luke.token, 'GET', '/joined_rooms');
  for (const id of joined) await markRead(luke, id);

  const mayaDm = await dm(luke, 'maya');
  const samDm = await dm(luke, 'sam');
  const alexDm = await dm(luke, 'alex');
  const trip = await room(luke, 'weekend-trip');
  const crit = await room(luke, 'design-crit');
  const book = await room(luke, 'book-club');
  const launch = await room(luke, 'launch-planning');
  const walks = await room(luke, 'photo-walks');

  // Maya: a reply, a reaction, then a photo Luke hasn't seen.
  await replyTo(luke, mayaDm, await find(luke, mayaDm, 'Bring chalk'), 'Already in my bag. Two of them.');
  await react(luke, mayaDm, await find(luke, mayaDm, 'eleven tries'), '🎉');
  await react(maya, mayaDm, await find(maya, mayaDm, 'Already in my bag'), '😂');
  await photo(maya, mayaDm, { seed: 7, w: 1200, h: 1600, colors: '#3f7d5a-#d9c27a', name: 'overhang.jpg', caption: 'Proof. The green one, top left' });

  // Sam: an edited message, and Luke's answer read.
  const review = await find(sam, samDm, 'move the review');
  await edit(sam, samDm, review, 'Also, the client asked if we can move the review to next Wednesday afternoon. Does that work for you?');
  await replyTo(luke, samDm, review, 'Wednesday works. 2pm?');
  await react(sam, samDm, await find(sam, samDm, 'Wednesday works'), '👍');

  // Weekend trip: files and reactions from everyone.
  await file(priya, trip, pdf(['Weekend trip: packing list', '', 'Tent and footprint', 'Sleeping bags (rated 0C)', 'Headlamps and spare batteries', 'Stove, two fuel canisters', 'First aid kit', 'Rain jackets']), 'application/pdf', 'Packing list.pdf');
  await file(jordan, trip, Buffer.from('Day,Start,Stop,Miles\nFriday,17:30,Cabin,142\nSaturday,08:00,Coast,96\nSunday,15:00,Home,231\n'), 'text/csv', 'route.csv');
  const packing = await find(priya, trip, 'Packing list');
  await react(maya, trip, packing, '🙏');
  await react(jordan, trip, packing, '🙏');
  await react(luke, trip, packing, '👍');
  await say(maya, trip, 'I can bring the second stove if we want hot breakfast and coffee at the same time');

  // Photo walks: a set of photos.
  await photo(jordan, walks, { seed: 21, w: 1600, h: 1067, colors: '#e8a25c-#4a6fa5', name: 'harbor-sunrise.jpg', caption: 'Harbor at 6:12' });
  await photo(alex, walks, { seed: 34, w: 1200, h: 1200, colors: '#2d3b55-#c7d3e0', name: 'fog.jpg' });
  await photo(priya, walks, { seed: 55, w: 1067, h: 1600, colors: '#8c5a3c-#f0d9b5', name: 'alley.jpg', caption: 'The alley behind the bakery' });
  await react(jordan, walks, await find(jordan, walks, 'alley behind'), '😍');

  // Design crit: a mention and a reply to Luke.
  await api(alex.token, 'PUT', `/rooms/${encodeURIComponent(crit)}/send/m.room.message/${txn++}`, {
    msgtype: 'm.text',
    body: 'Luke, can you look at the new onboarding flow before Friday?',
    format: 'org.matrix.custom.html',
    formatted_body: '<a href="https://matrix.to/#/@luke:localhost">Luke</a>, can you look at the new onboarding flow before Friday?',
    'm.mentions': { user_ids: ['@luke:localhost'] },
  });
  await photo(alex, crit, { seed: 89, w: 1440, h: 900, colors: '#f4f4f6-#7a5cfa', name: 'onboarding-v3.jpg', caption: 'Onboarding v3, first screen' });

  // Launch planning: a reaction pile on the latest message.
  const { chunk } = await api(luke.token, 'GET', `/rooms/${encodeURIComponent(launch)}/messages?dir=b&limit=30`);
  const latest = chunk.find((e) => e.type === 'm.room.message');
  if (latest) for (const [who, key] of [[maya, '🚀'], [sam, '🚀'], [priya, '🚀'], [alex, '❤️']]) await react(who, launch, latest, key);

  // Book club: a poll, read.
  execFileSync('node', [join(repo, 'scripts/dev/poll.mjs'), 'priya', '#book-club', 'Next book?', 'Piranesi', 'Dune', 'The Overstory'], {
    env: { ...process.env, VOTES: 'maya:0 sam:1 alex:0 jordan:2' },
    stdio: 'ignore',
  });
  await markRead(luke, book);

  // Alex: one more unread message.
  await say(alex, alexDm, 'Also, are you coming to the meetup on the 14th?');

  // Pinned, in Messages' order.
  await pin(luke, mayaDm, 0.1);
  await pin(luke, trip, 0.2);
  await pin(luke, launch, 0.3);
  await pin(luke, samDm, 0.4);

  await api(luke.token, 'PUT', `/user/${encodeURIComponent(luke.userId)}/account_data/${MARK}`, { version: VERSION });
  for (const user of [luke, maya, sam, priya, jordan, alex]) await api(user.token, 'POST', '/logout', {});
  console.log('Demo data added.');
}

main().catch((e) => {
  console.error(e.message);
  process.exit(1);
});
