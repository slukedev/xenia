#!/usr/bin/env node
// Fills the local Quark (localhost:5223, see README "XMPP") with a stress profile, for checking
// that Xenia stays fast with many XMPP accounts, big rosters, many groups and long histories:
//
// - 6 accounts, xstress01 to xstress06@localhost (password relay-dev-password).
// - Each has 300 roster contacts (40 of them real, mutual, with conversations), with absurd names,
//   and 40 to 80 group chat bookmarks on rooms.localhost.
// - xstress01 has the longest histories: a 5,000 message chat with xcrowd001 and two 5,000 message
//   groups, all in the server's archive (MAM), with corrections, replies and reactions.
//
// The other side of every conversation is a crowd of plain accounts (xcrowd001 to xcrowd060).
// Accounts and groups are made with `quark ctl` (QUARK_BIN, from /Volumes/slukedev/xenia-env.sh or
// ../quark), messages by signing in as the crowd over direct TLS. Safe to run again: accounts,
// rosters and bookmarks are set, not added, and the message steps already done are remembered in
// xstress01's private storage (XEP-0049).
//
//   source /Volumes/slukedev/xenia-env.sh && node scripts/dev/seed-stress-xmpp.mjs
import tls from 'node:tls';
import { spawnSync } from 'node:child_process';

const HOST = '127.0.0.1';
// Certificate checks are skipped only for the local dev server on this machine (below).
const LOOPBACK = ['127.0.0.1', '::1', 'localhost'].includes(HOST);
const DOMAIN = 'localhost';
const GROUPS = 'rooms.localhost';
const PASSWORD = 'relay-dev-password';
const QUARK = process.env.QUARK_BIN ?? '../quark/target/release/quark';
const CONFIG = process.env.QUARK_CONFIG ?? 'target/quark-dev/quark.toml';
const LONG = Number(process.env.STRESS_XMPP_HISTORY ?? 5000);
const MAIN = Array.from({ length: 6 }, (_, i) => `xstress${String(i + 1).padStart(2, '0')}`);
const CROWD = Array.from({ length: 60 }, (_, i) => `xcrowd${String(i + 1).padStart(3, '0')}`);
const ROOMS = 80;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let seed = 99;
const random = () => (seed = (seed * 1103515245 + 12345) % 2 ** 31) / 2 ** 31;
const pick = (list) => list[Math.floor(random() * list.length)];
// Quark refuses zero-width joiners and the like in nicknames (jid-malformed), so nicks go without.
const nickname = (s) => [...s.replace(/[\u200B-\u200D\u2060\uFEFF\uFE0F]/g, '')].slice(0, 40).join('');
const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&apos;');

const LONG_NAMES = [
  'Wolfgang Amadeus Theophilus Bartholomew Mozart-Mendelssohn von Hohenzollern-Sigmaringen und Liechtenstein, der Dritte',
  '山田太郎左衛門之助藤原朝臣・東京大学大学院情報理工学系研究科コンピュータ科学専攻・名誉教授兼特別顧問兼研究会会長',
  'محمد بن عبد الله بن عبد المطلب بن هاشم بن عبد مناف القرشي الهاشمي المكي المدني، رئيس الجمعية الدولية',
  '🦄🌈✨ Sparkle Unicorn Princess of the Eternal Rainbow Kingdom 👨‍👩‍👧‍👦🏳️‍🌈🧑🏽‍🚀 and Friends of the Galaxy ✨🌈🦄',
  'Zero\u200BWidth\u200BJoiner\u200DPerson\u2060With\u200BInvisible\u200BCharacters\u200BEverywhere\u200BIn\u200BTheir\u200BName',
  'Sam (سام) Reyes-Natarajan 山田 שלום Ωmega, mixed bidirectional text that flips direction several times',
];
const LINES = ['ok', 'Sounds good', 'On my way', 'Haha', 'Lunch?', 'Thanks!!', '👍', 'Can you send it again?', 'Running late, sorry'];
const LONG_TEXT = Array.from({ length: 25 }, (_, i) => `Paragraph ${i + 1}: a deliberately long message that wraps across many lines. `).join('\n\n');
const EMOJI_RUN = '😀😃😄😁😆😅🤣😂🙂🙃🫠😉😊😇🥰😍🤩😘👨‍👩‍👧‍👦🏳️‍🌈🧑🏽‍🚀'.repeat(15);

function ctl(cmd, args) {
  const r = spawnSync(QUARK, ['--config', CONFIG, 'ctl'], { input: JSON.stringify({ cmd, args }), encoding: 'utf8' });
  if (r.status !== 0) throw new Error(`quark ctl ${cmd}: ${r.stderr || r.error}`);
  return JSON.parse(r.stdout);
}

/** Just enough of an XMPP client: direct TLS, SASL PLAIN, bind, and raw stanzas. */
class Client {
  constructor(user) {
    this.user = user;
    this.jid = `${user}@${DOMAIN}`;
    this.buf = '';
    this.waiters = [];
    this.n = 0;
  }
  async connect() {
    // The local server's certificate comes from mkcert or Quark's self-signed fallback, so it isn't
    // checked; any other host would be, and this script refuses to talk to one anyway.
    if (!LOOPBACK) throw new Error(`${HOST} isn't this machine; the seed script only fills a local Quark`);
    this.sock = tls.connect({ host: HOST, port: 5223, servername: DOMAIN, rejectUnauthorized: !LOOPBACK });
    await new Promise((ok, fail) => this.sock.once('secureConnect', ok).once('error', fail));
    this.sock.setEncoding('utf8');
    this.sock.on('data', (d) => {
      this.buf += d;
      this.wake();
      // Stanzas nobody waits for (messages, roster pushes) pile up; answers come last, so keep the tail.
      if (this.buf.length > 1_000_000) this.buf = this.buf.slice(-65_536);
    });
    this.sock.on('error', (e) => console.error(`\n${this.jid}: ${e.message}`));
    const open = () => this.raw(`<?xml version='1.0'?><stream:stream to='${DOMAIN}' xmlns='jabber:client' xmlns:stream='http://etherx.jabber.org/streams' version='1.0'>`);
    open();
    await this.until(/<\/stream:features>/);
    this.raw(`<auth xmlns='urn:ietf:params:xml:ns:xmpp-sasl' mechanism='PLAIN'>${Buffer.from(`\0${this.user}\0${PASSWORD}`).toString('base64')}</auth>`);
    const m = await this.until(/<(success|failure)\b/);
    if (m[1] !== 'success') throw new Error(`${this.jid} couldn't sign in`);
    this.buf = '';
    open();
    await this.until(/<\/stream:features>/);
    await this.iq(`<bind xmlns='urn:ietf:params:xml:ns:xmpp-bind'><resource>seed</resource></bind>`, 'set');
    this.raw('<presence/>');
    return this;
  }
  raw(s) {
    return this.sock.write(s) ? Promise.resolve() : new Promise((r) => this.sock.once('drain', r));
  }
  wake() {
    this.waiters = this.waiters.filter((w) => {
      const m = w.re.exec(this.buf);
      if (!m) return true;
      this.buf = this.buf.slice(m.index + m[0].length);
      w.ok(m);
      return false;
    });
  }
  until(re, ms = 60_000) {
    return new Promise((ok, fail) => {
      const w = { re, ok };
      this.waiters.push(w);
      this.wake();
      setTimeout(() => {
        if (this.waiters.includes(w)) {
          this.waiters = this.waiters.filter((x) => x !== w);
          fail(new Error(`${this.jid}: timed out waiting for ${re}`));
        }
      }, ms);
    });
  }
  async iq(inner, type = 'get', to) {
    const id = `q${++this.n}`;
    await this.raw(`<iq type='${type}' id='${id}'${to ? ` to='${to}'` : ''}>${inner}</iq>`);
    const m = await this.until(new RegExp(`<iq\\b[^>]*\\bid=["']${id}["'][^>]*?(/>|>[\\s\\S]*?</iq>)`));
    if (/type=["']error["']/.test(m[0])) throw new Error(`${this.jid} iq ${inner.slice(0, 60)}: ${m[0].slice(0, 300)}`);
    return m[0];
  }
  /** A message; returns its id so later ones can correct, reply to or react to it. */
  message(to, body, { type = 'chat', extra = '' } = {}) {
    const id = `m${Date.now().toString(36)}${++this.n}`;
    const text = body === null ? '' : `<body>${esc(body)}</body>`;
    return this.raw(`<message to='${to}' type='${type}' id='${id}'>${text}${extra}<origin-id xmlns='urn:xmpp:sid:0' id='${id}'/></message>`).then(() => id);
  }
  /** Waits until the server has handled everything sent so far. */
  flush() {
    return this.iq(`<ping xmlns='urn:xmpp:ping'/>`, 'get', DOMAIN);
  }
  async joinRoom(room, nick) {
    await this.raw(`<presence to='${room}/${esc(nick)}'><x xmlns='http://jabber.org/protocol/muc'><history maxstanzas='0'/></x></presence>`);
    const r = room.replaceAll('.', '\\.');
    const m = await this.until(new RegExp(`<presence\\b[^>]*from=["']${r}/[^>]*>[\\s\\S]*?code=["']110["']|<presence\\b[^>]*type=["']error["'][\\s\\S]*?</presence>`), 30_000);
    if (/type=["']error["']/.test(m[0])) throw new Error(`${this.jid} couldn't join ${room}: ${m[0].slice(0, 400)}`);
  }
  close() {
    this.raw('</stream:stream>');
    this.sock.end();
  }
}

async function track(main) {
  const xml = await main.iq(`<query xmlns='jabber:iq:private'><stress xmlns='dev.xenia.stress'/></query>`);
  const m = /<stress[^>]*>([^<]*)<\/stress>/.exec(xml);
  const done = new Set((m?.[1] ?? '').split(' ').filter(Boolean));
  return {
    has: (k) => done.has(k),
    async add(k) {
      done.add(k);
      await main.iq(`<query xmlns='jabber:iq:private'><stress xmlns='dev.xenia.stress'>${[...done].join(' ')}</stress></query>`, 'set');
    },
  };
}

const roomJid = (n) => `stress-${n}@${GROUPS}`;
const roomName = (n) => (n % 7 === 0 ? `${LONG_NAMES[n % LONG_NAMES.length]} (group ${n})` : `${pick(['Weekend', 'Design', 'Book club', 'Climbing', 'Release', 'Recipes'])} group ${n}`);

async function chat(from, to, count, { type = 'chat' } = {}) {
  const ids = [];
  for (let i = 0; i < count; i++) {
    const roll = i % 40;
    let id;
    if (roll === 11 && ids.length) {
      id = await from.message(to, `${pick(LINES)} (corrected)`, { type, extra: `<replace xmlns='urn:xmpp:message-correct:0' id='${ids.at(-1)}'/>` });
      continue;
    } else if (roll === 17 && ids.length) {
      id = await from.message(to, `Replying: ${pick(LINES)}`, { type, extra: `<reply xmlns='urn:xmpp:reply:0' id='${pick(ids)}' to='${from.jid}'/>` });
    } else if (roll === 23 && ids.length && type === 'chat') {
      await from.message(to, null, { type, extra: `<reactions xmlns='urn:xmpp:reactions:0' id='${ids.at(-1)}'><reaction>👍</reaction><reaction>🎉</reaction></reactions><store xmlns='urn:xmpp:hints'/>` });
      continue;
    } else if (roll === 29) {
      id = await from.message(to, LONG_TEXT, { type });
    } else if (roll === 31) {
      id = await from.message(to, EMOJI_RUN, { type });
    } else {
      id = await from.message(to, `${pick(LINES)} (${i})`, { type });
    }
    ids.push(id);
    if (ids.length > 50) ids.shift();
    if (i % 200 === 199) await from.flush();
  }
  await from.flush();
}

async function main() {
  for (const user of [...MAIN, ...CROWD]) {
    const r = ctl('account.create', { host: DOMAIN, user, password: PASSWORD, role: 'member' });
    if (!r.ok && r.code !== 'exists') throw new Error(`account ${user}: ${r.error}`);
  }
  for (let n = 0; n < ROOMS; n++) {
    const r = ctl('room.create', { service: GROUPS, room: `stress-${n}`, name: roomName(n), description: n % 5 === 0 ? LONG_TEXT.slice(0, 400) : `Group ${n}`, public: true, membersOnly: false, owner: `xcrowd001@${DOMAIN}` });
    if (!r.ok && r.code !== 'exists') throw new Error(`room ${n}: ${r.error}`);
  }
  console.log(`${MAIN.length + CROWD.length} accounts and ${ROOMS} groups ready.`);

  const mains = [];
  for (const u of MAIN) mains.push(await new Client(u).connect());
  const crowd = [];
  for (const u of CROWD) crowd.push(await new Client(u).connect());
  const progress = await track(mains[0]);

  // Rosters: 40 real mutual contacts each, and 260 that are only names.
  for (const [mi, m] of mains.entries()) {
    const real = crowd.slice(mi * 3, mi * 3 + 40);
    for (let i = 0; i < 300; i++) {
      const jid = i < real.length ? real[i].jid : `contact${String(i).padStart(3, '0')}@${DOMAIN}`;
      const name = i % 6 === 0 ? `${LONG_NAMES[i % LONG_NAMES.length]} ${i}` : `Contact ${i}`;
      const group = i % 3 === 0 ? `<group>${esc(i % 9 === 0 ? LONG_NAMES[1] : 'Friends')}</group>` : '';
      await m.iq(`<query xmlns='jabber:iq:roster'><item jid='${jid}' name='${esc(name)}'>${group}</item></query>`, 'set');
    }
    for (const c of real) {
      await m.raw(`<presence to='${c.jid}' type='subscribe'/>`);
      await c.raw(`<presence to='${m.jid}' type='subscribed'/><presence to='${m.jid}' type='subscribe'/>`);
      await m.raw(`<presence to='${c.jid}' type='subscribed'/>`);
    }
    await m.flush();
  }
  console.log('Rosters set.');

  // Bookmarks (XEP-0402): every group for xstress01, fewer for the others.
  const options = `<publish-options><x xmlns='jabber:x:data' type='submit'><field var='FORM_TYPE' type='hidden'><value>http://jabber.org/protocol/pubsub#publish-options</value></field><field var='pubsub#persist_items'><value>true</value></field><field var='pubsub#max_items'><value>max</value></field><field var='pubsub#send_last_published_item'><value>never</value></field><field var='pubsub#access_model'><value>whitelist</value></field></x></publish-options>`;
  for (const [mi, m] of mains.entries()) {
    const count = mi === 0 ? ROOMS : 40 + mi * 8;
    for (let n = 0; n < count; n++) {
      const nick = mi % 2 ? nickname(LONG_NAMES[mi % LONG_NAMES.length]) : m.user;
      await m.iq(`<pubsub xmlns='http://jabber.org/protocol/pubsub'><publish node='urn:xmpp:bookmarks:1'><item id='${roomJid(n)}'><conference xmlns='urn:xmpp:bookmarks:1' name='${esc(roomName(n))}' autojoin='true'><nick>${esc(nick)}</nick></conference></item></publish>${options}</pubsub>`, 'set');
    }
  }
  console.log('Bookmarks set.');

  // Group traffic: crowd members join each group and take turns; groups 0 and 1 get long archives.
  // Quark lets an occupant send 4 messages a second (after a burst of 20), so turns are paced.
  for (let n = 0; n < ROOMS; n++) {
    const key = `group-${n}`;
    if (progress.has(key)) continue;
    const size = n < 2 ? crowd.length : 10;
    const posters = Array.from({ length: size }, (_, i) => crowd[(n + i * 7) % crowd.length]);
    const nicks = new Map();
    for (const [pi, p] of posters.entries()) {
      // A long nickname where the server takes it; some it refuses (jid-malformed).
      if (pi === 1) {
        try {
          const nick = nickname(LONG_NAMES[n % LONG_NAMES.length]);
          await p.joinRoom(roomJid(n), nick);
          nicks.set(p, nick);
          continue;
        } catch {}
      }
      await p.joinRoom(roomJid(n), p.user);
      nicks.set(p, p.user);
    }
    const total = n < 2 ? LONG : 20 + Math.floor(random() * 40);
    let turn = Date.now();
    for (let i = 0; i < total; i++) {
      const p = posters[i % posters.length];
      const roll = i % 40;
      const body = roll === 29 ? LONG_TEXT : roll === 31 ? EMOJI_RUN : `${pick(LINES)} (${i})`;
      await p.message(roomJid(n), body, { type: 'groupchat' });
      if (i % posters.length === posters.length - 1) {
        await sleep(Math.max(0, 330 - (Date.now() - turn)));
        turn = Date.now();
      }
    }
    for (const p of posters) await p.flush();
    for (const p of posters) await p.raw(`<presence to='${roomJid(n)}/${esc(nicks.get(p))}' type='unavailable'/>`);
    await progress.add(key);
    process.stdout.write(`\rgroup ${n + 1} of ${ROOMS}   `);
  }

  // One-to-one archives: xstress01 hears from 40 people, one of them for a very long time.
  for (const [mi, m] of mains.entries()) {
    const real = crowd.slice(mi * 3, mi * 3 + 40);
    for (const [ci, c] of real.entries()) {
      const key = `chat-${mi}-${ci}`;
      if (progress.has(key)) continue;
      const count = mi === 0 && ci === 0 ? LONG : mi === 0 ? 20 + ci * 3 : 5 + (ci % 10);
      for (let i = 0; i < count; i += 100) {
        await chat(c, m.jid, Math.min(80, count - i));
        await chat(m, c.jid, Math.min(20, Math.max(0, count - i - 80)));
      }
      await progress.add(key);
      process.stdout.write(`\rchats of ${m.user}: ${ci + 1} of ${real.length}   `);
    }
  }
  for (const c of [...mains, ...crowd]) c.close();
  await sleep(500);
  console.log(`\nDone. Sign in as xstress01@localhost to xstress06@localhost, password ${PASSWORD}.`);
}

main().catch((e) => {
  console.error(`\n${e.stack ?? e.message}`);
  process.exit(1);
});
