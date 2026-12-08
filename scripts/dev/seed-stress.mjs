#!/usr/bin/env node
// Fills the local test homeserver (http://localhost:8008 only) with a stress profile, for checking
// that Xenia stays fast with many accounts, many rooms and huge histories:
//
// - 12 accounts, @stress01 to @stress12:localhost (password relay-dev-password), with absurd
//   display names (100+ characters, CJK, RTL, emoji, zero-width and combining marks).
// - @stress01 is the heavy one: about 800 rooms. DMs, small groups, medium and big rooms (320+
//   members), pending invitations, spaces with children, and three rooms of 20,000+ messages
//   (long text, emoji runs, reactions, edits, replies, threads, photos and files), backdated.
// - The other accounts share some of those rooms and DM @stress01.
//
// Room members besides the 12 are app service users (@history_crowdNNN, see
// scripts/dev/homeserver.sh), so they need no passwords, no rate limits, and may backdate messages.
// Safe to run again: progress is kept in @stress01's account data (dev.xenia.stress), so a run
// picks up where the last one stopped. Takes a while on SQLite (see the progress line).
//
//   scripts/dev/homeserver.sh && node scripts/dev/seed-stress.mjs
//   STRESS_HISTORY=2000 node scripts/dev/seed-stress.mjs   # smaller history rooms
import { deflateSync } from 'node:zlib';

const HOMESERVER = process.env.XENIA_HOMESERVER ?? 'http://localhost:8008';
const PASSWORD = 'relay-dev-password';
const AS_TOKEN = 'relay-dev-history-as-token';
const HISTORY = Number(process.env.STRESS_HISTORY ?? 20000);
const CONCURRENCY = Number(process.env.STRESS_CONCURRENCY ?? 6);
const PLAN = { history: 3, big: 12, medium: 30, small: 280, dm: 420, invite: 40, space: 4, peer: 11 };
const CROWD = 400;

if (!/^https?:\/\/(localhost|127\.0\.0\.1|\[::1\])(:\d+)?$/.test(HOMESERVER)) {
  console.error(`Refusing to seed ${HOMESERVER}: this script only fills a local test server.`);
  process.exit(1);
}

// Fixed seed: every run makes the same rooms with the same names.
let seed = 42;
const random = () => (seed = (seed * 1103515245 + 12345) % 2 ** 31) / 2 ** 31;
const pick = (list) => list[Math.floor(random() * list.length)];
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const LONG_NAMES = [
  'Wolfgang Amadeus Theophilus Bartholomew Mozart-Mendelssohn von Hohenzollern-Sigmaringen und Liechtenstein, der Dritte',
  '山田太郎左衛門之助藤原朝臣・東京大学大学院情報理工学系研究科コンピュータ科学専攻・名誉教授兼特別顧問兼研究会会長',
  'محمد بن عبد الله بن عبد المطلب بن هاشم بن عبد مناف القرشي الهاشمي المكي المدني، رئيس الجمعية الدولية للمراسلة الفورية',
  'שלמה בן דוד המלך מירושלים, יושב ראש הוועדה המיוחדת לבדיקת אפליקציות הודעות עם שמות ארוכים במיוחד ובלתי נגמרים',
  '🦄🌈✨ Sparkle Unicorn Princess of the Eternal Rainbow Kingdom 👨‍👩‍👧‍👦🏳️‍🌈🧑🏽‍🚀 and Friends of the Galaxy ✨🌈🦄',
  'Zero​Width​Joiner‍Person⁠With﻿Invisible​Characters​Everywhere​In​Their​Very​Long​Name',
  'Z̴̧̛̛a̷̢̛l̸̨̛g̶̢̛ơ̵̧ ̷̢̛T̸̨̛ȩ̵̛x̷̢̛t̸̨̛ ̶̢̛Ṕ̵̧e̷̢̛r̸̨̛s̶̢̛ǫ̵̛ń̷̢ with combining marks stacked as high as the renderer allows',
  'Sam (سام) Reyes-Natarajan 山田 שלום Ωmega — mixed bidirectional text that flips direction several times mid-name',
  'Supercalifragilisticexpialidocious' + 'Pneumonoultramicroscopicsilicovolcanoconiosis' + 'Hippopotomonstrosesquippedaliophobia',
  'Christopher Montgomery-Wellington III, Esq., Chief Executive Officer, Chairman of the Board and Head of Long Names',
  '김민준 박서연 이도윤 최하은 정시우 강지호 조수아 윤예준 장지유 임하준 한서윤 오지안 서도현 신하린 권우진',
];
const SHORT_NAMES = ['Ana', 'Bo', 'Cy', 'Dee', 'Eli', 'Fay', 'Gus', 'Hal', 'Ivy', 'Jo', 'Kai', 'Lu', 'Mo', 'Ned', 'Oz'];
const ROOM_WORDS = [
  'Weekend plans', 'Design review', 'Book club', 'Climbing', 'Release train', 'Moving day', 'Gardening',
  'Infra on-call', 'Board games', 'Recipes', 'Photography', 'Neighborhood watch', 'Marathon training',
];
const LONG_ROOM_NAMES = [
  'The Extremely Long Room Name That Goes On And On Because Someone Thought It Was Funny To See What Breaks First In Every Client',
  '週末の計画とその他のいろいろな話題について話し合うためのとても長い名前のグループチャット・東京・大阪・名古屋・福岡・札幌',
  'غرفة الدردشة الخاصة بفريق التصميم والتطوير والاختبار والإطلاق والدعم الفني وكل شيء آخر يخطر على البال',
  '🔥🔥🔥 THE ROOM 🔥🔥🔥 👨‍👩‍👧‍👦🏳️‍🌈🧑🏽‍🚀🫶🏾🤌🏼🥹🫠 emoji everywhere in the name too 🎉🎊🎈🎁🎂🍰🧁',
  'Zero​Width​Room​Name​With​No​Spaces​Anywhere​At​All​So​Wrapping​Is​Hard',
];
const LINES = [
  'ok', 'Sounds good', 'On my way', 'Haha', 'Can you send the file again?', 'Running ten minutes late',
  'Did anyone see the update?', 'Let me check and get back to you', 'Lunch?', 'Thanks!!', '👍',
  'That is the best news I have heard all week', 'Pushed a fix, can you pull and try again?',
];
const LONG_TEXT = Array.from({ length: 40 }, (_, i) =>
  `Paragraph ${i + 1}: this is a deliberately long message that keeps going, with enough words to wrap across many lines and force the timeline to measure a very tall bubble. `,
).join('\n\n');
const EMOJI_RUN = '😀😃😄😁😆😅🤣😂🙂🙃🫠😉😊😇🥰😍🤩😘😗☺️😚😙🥲😋😛😜🤪😝🤑🤗🤭🫢🫣🤫🤔🫡👨‍👩‍👧‍👦🏳️‍🌈🧑🏽‍🚀'.repeat(12);
const NO_SPACES = 'https://example.com/' + 'a-very-long-path-segment-without-any-spaces/'.repeat(30);
const REACTIONS = ['👍', '❤️', '😂', '🎉', '🔥', '👀', '🙏', '✅', '💯', '🥹', '🫠', '🤌🏼', '🏳️‍🌈', '👨‍👩‍👧‍👦', 'custom text reaction'];

class HttpError extends Error {}

/** One request, retried with backoff on rate limits, timeouts and server errors. */
async function call(method, path, { token, as, ts, body, raw, contentType, base = '/_matrix/client/v3' } = {}) {
  const url = new URL(`${HOMESERVER}${base}${path}`);
  if (as) url.searchParams.set('user_id', as);
  if (ts) url.searchParams.set('ts', String(ts));
  for (let attempt = 0; ; attempt++) {
    let res;
    try {
      res = await fetch(url, {
        method,
        headers: {
          'Content-Type': contentType ?? 'application/json',
          ...(token ? { Authorization: `Bearer ${token}` } : {}),
        },
        body: raw ?? (body === undefined ? undefined : JSON.stringify(body)),
        signal: AbortSignal.timeout(120_000),
      });
    } catch (e) {
      if (attempt > 8) throw e;
      await sleep(500 * 2 ** Math.min(attempt, 5));
      continue;
    }
    const json = await res.json().catch(() => ({}));
    if (res.ok) return json;
    if ((res.status === 429 || res.status >= 500) && attempt < 10) {
      await sleep(json.retry_after_ms ?? 300 * 2 ** Math.min(attempt, 6));
      continue;
    }
    const err = new HttpError(`${method} ${path}: ${res.status} ${json.errcode ?? ''} ${json.error ?? ''}`);
    err.errcode = json.errcode;
    throw err;
  }
}

/** Runs `work` over `items`, at most `n` at a time. */
async function pool(items, n, work) {
  let next = 0;
  await Promise.all(
    Array.from({ length: Math.min(n, items.length) }, async () => {
      while (next < items.length) await work(items[next++]);
    }),
  );
}

// People: real accounts sign in with a password; the crowd are app service users.
async function signIn(username) {
  try {
    const r = await call('POST', '/register', {
      body: { username, password: PASSWORD, auth: { type: 'm.login.dummy' }, initial_device_display_name: 'Stress seed' },
    });
    return { id: r.user_id, token: r.access_token };
  } catch (e) {
    if (e.errcode !== 'M_USER_IN_USE') throw e;
    const r = await call('POST', '/login', {
      body: {
        type: 'm.login.password',
        identifier: { type: 'm.id.user', user: username },
        password: PASSWORD,
        initial_device_display_name: 'Stress seed',
      },
    });
    return { id: r.user_id, token: r.access_token };
  }
}

const asUser = (id) => ({ id, token: AS_TOKEN, as: id });
const crowd = Array.from({ length: CROWD }, (_, i) => asUser(`@history_crowd${String(i + 1).padStart(3, '0')}:localhost`));

async function ensureCrowd() {
  await pool(crowd, CONCURRENCY * 2, async (u, i) => {
    const localpart = u.id.slice(1).split(':')[0];
    try {
      await call('POST', '/register', { token: AS_TOKEN, body: { type: 'm.login.application_service', username: localpart } });
    } catch (e) {
      if (e.errcode !== 'M_USER_IN_USE') throw e;
    }
  });
  // Every crowd member gets a name: most short, every seventh absurdly long.
  await pool(crowd.map((u, i) => [u, i]), CONCURRENCY * 2, async ([u, i]) => {
    const name = i % 7 === 0 ? `${LONG_NAMES[i % LONG_NAMES.length]} #${i + 1}` : `${SHORT_NAMES[i % SHORT_NAMES.length]} Crowd ${i + 1}`;
    await call('PUT', `/profile/${encodeURIComponent(u.id)}/displayname`, { ...u, body: { displayname: name } });
  });
}

// Requests on behalf of a person, whichever kind.
const req = (u, method, path, extra = {}) => call(method, path, { token: u.token, as: u.as, ...extra });
let txn = Date.now();
const send = (u, roomId, type, content, ts) =>
  req(u, 'PUT', `/rooms/${encodeURIComponent(roomId)}/send/${type}/s${txn++}`, { body: content, ts: u.as ? ts : undefined }).then((r) => r.event_id);
const join = (u, roomId) => req(u, 'POST', `/join/${encodeURIComponent(roomId)}`, { body: {} });
const state = (u, roomId, type, key, content) =>
  req(u, 'PUT', `/rooms/${encodeURIComponent(roomId)}/state/${type}/${encodeURIComponent(key)}`, { body: content });

// A small real PNG (a gradient), made here so the script needs no files.
function png(size = 48) {
  const crcTable = Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  const crc = (buf) => {
    let c = 0xffffffff;
    for (const b of buf) c = crcTable[(c ^ b) & 0xff] ^ (c >>> 8);
    return (c ^ 0xffffffff) >>> 0;
  };
  const chunk = (type, data) => {
    const out = Buffer.alloc(12 + data.length);
    out.writeUInt32BE(data.length, 0);
    out.write(type, 4, 'ascii');
    data.copy(out, 8);
    out.writeUInt32BE(crc(Buffer.concat([Buffer.from(type, 'ascii'), data])), 8 + data.length);
    return out;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr.set([8, 2, 0, 0, 0], 8);
  const rows = [];
  for (let y = 0; y < size; y++) {
    rows.push(0);
    for (let x = 0; x < size; x++) rows.push((x * 255) / size, (y * 255) / size, 180);
  }
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(Buffer.from(rows))),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

async function uploads(user) {
  const image = png();
  const photo = await call('POST', '/upload?filename=gradient.png', { base: '/_matrix/media/v3', token: user.token, raw: image, contentType: 'image/png' });
  const text = Buffer.from('A small file for the stress seed.\n'.repeat(40));
  const file = await call('POST', '/upload?filename=notes.txt', { base: '/_matrix/media/v3', token: user.token, raw: text, contentType: 'text/plain' });
  return { photo: photo.content_uri, photoSize: image.length, file: file.content_uri, fileSize: text.length };
}

// Progress, kept on the server so a second run resumes.
let heavy;
let done = new Set();
async function loadProgress() {
  try {
    const r = await req(heavy, 'GET', `/user/${encodeURIComponent(heavy.id)}/account_data/dev.xenia.stress`);
    done = new Set(r.done ?? []);
  } catch {
    done = new Set();
  }
}
let saving = Promise.resolve();
function markDone(key) {
  done.add(key);
  saveProgress();
}
function saveProgress() {
  saving = saving.then(() =>
    req(heavy, 'PUT', `/user/${encodeURIComponent(heavy.id)}/account_data/dev.xenia.stress`, { body: { done: [...done] } }),
  );
  return saving;
}

const directs = {};
function noteDirect(otherId, roomId) {
  (directs[otherId] ??= []).push(roomId);
}

async function createRoom(creator, options) {
  const r = await req(creator, 'POST', '/createRoom', { body: options });
  return r.room_id;
}

async function alias(roomId, localpart) {
  try {
    await req(heavy, 'PUT', `/directory/room/${encodeURIComponent(`#${localpart}:localhost`)}`, { body: { room_id: roomId } });
  } catch (e) {
    if (e.errcode !== 'M_UNKNOWN' && e.errcode !== 'M_CONFLICT') console.warn(`\nalias ${localpart}: ${e.message}`);
  }
}

/** Some ordinary chatter, sent now, so the list has fresh previews and unread counts. */
async function chatter(roomId, people, count) {
  for (let i = 0; i < count; i++) {
    const who = pick(people);
    const roll = random();
    const body = roll < 0.05 ? LONG_TEXT : roll < 0.1 ? EMOJI_RUN : roll < 0.13 ? NO_SPACES : pick(LINES);
    await send(who, roomId, 'm.room.message', { msgtype: 'm.text', body });
  }
}

async function seedDm(n, peers) {
  const key = `dm-${n}`;
  if (done.has(key)) return;
  const other = crowd[n % CROWD];
  const roomId = await createRoom(other, { preset: 'trusted_private_chat', is_direct: true, invite: [heavy.id] });
  await join(heavy, roomId);
  noteDirect(other.id, roomId);
  await chatter(roomId, [other, heavy], 1 + Math.floor(random() * 6));
  if (n % 50 === 0) await alias(roomId, `stress-dm-${n}`);
  markDone(key);
}

async function seedPeerDm(peer) {
  const key = `peer-${peer.id}`;
  if (done.has(key)) return;
  const roomId = await createRoom(peer, { preset: 'trusted_private_chat', is_direct: true, invite: [heavy.id] });
  await join(heavy, roomId);
  noteDirect(peer.id, roomId);
  await req(peer, 'PUT', `/user/${encodeURIComponent(peer.id)}/account_data/m.direct`, { body: { [heavy.id]: [roomId] } });
  await chatter(roomId, [peer, heavy], 8);
  markDone(key);
}

function roomName(kind, n) {
  if (n % 9 === 0) return `${LONG_ROOM_NAMES[n % LONG_ROOM_NAMES.length]} (${kind} ${n})`;
  return `${pick(ROOM_WORDS)} ${kind} ${n}`;
}

async function seedGroup(kind, n, size, peers, messages) {
  const key = `${kind}-${n}`;
  if (done.has(key)) return;
  const members = Array.from({ length: size }, (_, i) => crowd[(n * 37 + i * 13) % CROWD]);
  const unique = [...new Map(members.map((m) => [m.id, m])).values()];
  const creator = unique[0];
  const roomId = await createRoom(creator, {
    preset: 'public_chat',
    name: roomName(kind, n),
    topic: n % 4 === 0 ? LONG_TEXT.slice(0, 600) : `Topic of ${kind} ${n}`,
  });
  await pool(unique.slice(1), CONCURRENCY, (m) => join(m, roomId));
  await join(heavy, roomId);
  for (const p of peers) await join(p, roomId);
  await chatter(roomId, [...unique.slice(0, 20), heavy, ...peers], messages);
  if (n % 10 === 0) {
    // Long addresses too: an alias can be up to 255 bytes.
    const slug = `stress-${kind}-${n}-` + 'an-absurdly-long-room-address-'.repeat(6);
    await alias(roomId, slug.slice(0, 220));
  } else {
    await alias(roomId, `stress-${kind}-${n}`);
  }
  markDone(key);
  return roomId;
}

async function seedInvite(n) {
  const key = `invite-${n}`;
  if (done.has(key)) return;
  const inviter = crowd[(n * 11) % CROWD];
  await createRoom(inviter, {
    preset: 'private_chat',
    name: n % 3 === 0 ? `${LONG_ROOM_NAMES[n % LONG_ROOM_NAMES.length]} invite ${n}` : `Invitation ${n}`,
    invite: [heavy.id],
    is_direct: n % 4 === 0,
  });
  markDone(key);
}

async function seedSpace(n, children) {
  const key = `space-${n}`;
  if (done.has(key)) return;
  const spaceId = await createRoom(heavy, {
    preset: 'public_chat',
    name: n === 0 ? LONG_ROOM_NAMES[0] + ' Space' : `Space ${n}: ${pick(ROOM_WORDS)}`,
    creation_content: { type: 'm.space' },
  });
  for (const child of children) {
    await state(heavy, spaceId, 'm.space.child', child, { via: ['localhost'], suggested: random() < 0.3 });
  }
  markDone(key);
}

/**
 * A room with `count` backdated messages over two years: the content the timeline finds hardest.
 * Progress is saved in the room every 500 messages, so a stopped run carries on.
 */
async function seedHistory(n, peers) {
  const key = `history-${n}`;
  if (done.has(key)) return;
  const posters = crowd.slice(n * 20, n * 20 + 20);
  let roomId;
  try {
    roomId = (await req(heavy, 'GET', `/directory/room/${encodeURIComponent(`#stress-history-${n}:localhost`)}`)).room_id;
  } catch {
    roomId = await createRoom(heavy, {
      preset: 'public_chat',
      name: n === 0 ? `${LONG_ROOM_NAMES[0]} (history)` : `History ${n}: twenty thousand messages`,
      room_alias_name: `stress-history-${n}`,
    });
    for (const p of [...posters, ...peers]) await join(p, roomId);
  }
  let progress = 0;
  try {
    progress = (await req(heavy, 'GET', `/rooms/${encodeURIComponent(roomId)}/state/dev.xenia.stress.progress/`)).sent ?? 0;
  } catch {}
  const day = 86_400_000;
  const start = Date.now() - 730 * day;
  const step = (728 * day) / HISTORY;
  const recent = [];
  let threadRoot = null;
  for (let i = progress; i < HISTORY; i++) {
    let who = posters[i % posters.length];
    const ts = Math.floor(start + i * step);
    const roll = i % 50;
    let content;
    if (roll === 7 && recent.length) {
      content = { msgtype: 'm.text', body: `> earlier\n\nReplying: ${pick(LINES)}`, 'm.relates_to': { 'm.in_reply_to': { event_id: pick(recent)[0] } } };
    } else if (roll === 13 && recent.length) {
      // Only the sender may edit a message.
      const [target, author] = recent[recent.length - 1];
      who = author;
      content = {
        msgtype: 'm.text',
        body: `* ${pick(LINES)} (edited)`,
        'm.new_content': { msgtype: 'm.text', body: `${pick(LINES)} (edited)` },
        'm.relates_to': { rel_type: 'm.replace', event_id: target },
      };
    } else if (roll === 19) {
      content = { msgtype: 'm.image', body: 'gradient.png', url: media.photo, info: { mimetype: 'image/png', w: 48, h: 48, size: media.photoSize } };
    } else if (roll === 23) {
      content = { msgtype: 'm.file', body: 'notes with a very long file name that will need truncating somewhere.txt', url: media.file, info: { mimetype: 'text/plain', size: media.fileSize } };
    } else if (roll === 29) {
      content = { msgtype: 'm.text', body: LONG_TEXT };
    } else if (roll === 31) {
      content = { msgtype: 'm.text', body: EMOJI_RUN };
    } else if (roll === 37 && threadRoot) {
      content = { msgtype: 'm.text', body: `Thread reply ${i}`, 'm.relates_to': { rel_type: 'm.thread', event_id: threadRoot, is_falling_back: true, 'm.in_reply_to': { event_id: threadRoot } } };
    } else {
      content = { msgtype: 'm.text', body: `${pick(LINES)} (${i})` };
    }
    const eventId = await send(who, roomId, 'm.room.message', content, ts);
    if (!content['m.relates_to']) {
      recent.push([eventId, who]);
      if (recent.length > 30) recent.shift();
    }
    if (i % 1000 === 3) threadRoot = eventId;
    // Many reactions on some messages, from many people.
    if (i % 97 === 0) {
      for (let r = 0; r < 25; r++) {
        await send(posters[r % posters.length], roomId, 'm.reaction', {
          'm.relates_to': { rel_type: 'm.annotation', event_id: eventId, key: `${REACTIONS[r % REACTIONS.length]}${r >= REACTIONS.length ? ' ' : ''}` },
        }, ts + r);
      }
    }
    if (i % 500 === 499) await state(heavy, roomId, 'dev.xenia.stress.progress', '', { sent: i + 1 });
    historyCount++;
  }
  await state(heavy, roomId, 'dev.xenia.stress.progress', '', { sent: HISTORY });
  markDone(key);
}

let media;
let historyCount = 0;
const started = Date.now();
function report() {
  const s = Math.round((Date.now() - started) / 1000);
  process.stdout.write(`\r${done.size} rooms done, ${historyCount} history messages this run, ${s}s   `);
}

async function main() {
  heavy = await signIn('stress01');
  const peers = [];
  for (let i = 2; i <= 12; i++) peers.push(await signIn(`stress${String(i).padStart(2, '0')}`));
  const accounts = [heavy, ...peers];
  await pool(accounts.map((u, i) => [u, i]), CONCURRENCY, async ([u, i]) => {
    const name = i === 0 ? 'Stress Heavy' : i % 2 === 1 ? LONG_NAMES[i % LONG_NAMES.length] : `Stress ${i + 1}`;
    await req(u, 'PUT', `/profile/${encodeURIComponent(u.id)}/displayname`, { body: { displayname: name } });
  });
  await loadProgress();
  console.log(`Signed in ${accounts.length} accounts; ${done.size} rooms already seeded.`);
  await ensureCrowd();
  media = await uploads(heavy);
  const tick = setInterval(report, 2000);

  // The history rooms run alongside everything else: they are the slowest part.
  const histories = Promise.all(Array.from({ length: PLAN.history }, (_, n) => seedHistory(n, peers)));

  await pool(peers, CONCURRENCY, seedPeerDm);
  const peerSlice = (n) => peers.filter((_, i) => (n + i) % 4 === 0);
  await pool([...Array(PLAN.big).keys()], Math.max(2, CONCURRENCY / 2), (n) => seedGroup('big', n, 320, peerSlice(n), 120));
  await pool([...Array(PLAN.medium).keys()], CONCURRENCY, (n) => seedGroup('medium', n, 40, peerSlice(n).slice(0, 2), 30));
  await pool([...Array(PLAN.small).keys()], CONCURRENCY, (n) => seedGroup('small', n, 3 + (n % 6), n % 5 === 0 ? [peers[n % peers.length]] : [], 6));
  await pool([...Array(PLAN.dm).keys()], CONCURRENCY, (n) => seedDm(n, peers));
  await pool([...Array(PLAN.invite).keys()], CONCURRENCY, seedInvite);

  // Spaces gather some of the small groups, found again by their addresses.
  const smallIds = [];
  for (let n = 1; n < 120 && smallIds.length < 80; n++) {
    if (n % 10 === 0) continue;
    try {
      smallIds.push((await req(heavy, 'GET', `/directory/room/${encodeURIComponent(`#stress-small-${n}:localhost`)}`)).room_id);
    } catch {}
  }
  await pool([...Array(PLAN.space).keys()], 2, (n) => seedSpace(n, smallIds.slice(n * 20, n * 20 + 20)));

  // Keep the DMs that were there, add the new ones.
  let map = {};
  try {
    map = await req(heavy, 'GET', `/user/${encodeURIComponent(heavy.id)}/account_data/m.direct`);
  } catch {}
  for (const [id, rooms] of Object.entries(directs)) map[id] = [...new Set([...(map[id] ?? []), ...rooms])];
  await req(heavy, 'PUT', `/user/${encodeURIComponent(heavy.id)}/account_data/m.direct`, { body: map });
  await saveProgress();

  await histories;
  await saveProgress();
  clearInterval(tick);
  report();
  console.log(`\nDone. Sign in as @stress01:localhost (and stress02 to stress12), password ${PASSWORD}.`);
}

process.on('SIGINT', () => saveProgress().finally(() => process.exit(130)));

main().catch(async (e) => {
  await saveProgress().catch(() => {});
  console.error(`\n${e.stack ?? e.message}`);
  process.exit(1);
});
