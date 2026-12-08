#!/usr/bin/env node
// Fills the demo's local Quark (127.0.0.1:5223, started by apps/xenia/scripts/demo.sh) with a
// few XMPP conversations for luke@localhost: contacts, chats with a correction, a reply and a
// reaction, and a group chat. The accounts and the group are made by demo.sh with `quark ctl`.
// Runs once: it remembers in luke's private storage (XEP-0049) that it's done.
//
//   XENIA_DEMO_CA=target/demo/quark/ca.crt node apps/xenia/scripts/demo-seed-xmpp.mjs
import tls from 'node:tls';
import { readFileSync } from 'node:fs';

const HOST = '127.0.0.1';
const DOMAIN = 'localhost';
const GROUP = 'climbing@rooms.localhost';
const PASSWORD = 'relay-dev-password';
// The demo's own CA signs Quark's certificate, so it's checked like any other.
const CA = readFileSync(process.env.XENIA_DEMO_CA ?? 'target/demo/quark/ca.crt');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const esc = (s) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/'/g, '&apos;');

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
    this.sock = tls.connect({ host: HOST, port: 5223, servername: DOMAIN, ca: CA });
    await new Promise((ok, fail) => this.sock.once('secureConnect', ok).once('error', fail));
    this.sock.setEncoding('utf8');
    this.sock.on('data', (d) => {
      this.buf += d;
      this.wake();
    });
    const open = () =>
      this.raw(`<?xml version='1.0'?><stream:stream to='${DOMAIN}' xmlns='jabber:client' xmlns:stream='http://etherx.jabber.org/streams' version='1.0'>`);
    open();
    await this.until(/<\/stream:features>/);
    this.raw(`<auth xmlns='urn:ietf:params:xml:ns:xmpp-sasl' mechanism='PLAIN'>${Buffer.from(`\0${this.user}\0${PASSWORD}`).toString('base64')}</auth>`);
    const m = await this.until(/<(success|failure)\b/);
    if (m[1] !== 'success') throw new Error(`${this.jid} couldn't sign in`);
    this.buf = '';
    open();
    await this.until(/<\/stream:features>/);
    await this.iq(`<bind xmlns='urn:ietf:params:xml:ns:xmpp-bind'><resource>demo</resource></bind>`, 'set');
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
  until(re, ms = 30_000) {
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
  async message(to, body, { type = 'chat', extra = '' } = {}) {
    const id = `m${Date.now().toString(36)}${++this.n}`;
    const text = body === null ? '' : `<body>${esc(body)}</body>`;
    await this.raw(`<message to='${to}' type='${type}' id='${id}'>${text}${extra}<origin-id xmlns='urn:xmpp:sid:0' id='${id}'/></message>`);
    // Archived in order, a moment apart.
    await sleep(60);
    return id;
  }
  flush() {
    return this.iq(`<ping xmlns='urn:xmpp:ping'/>`, 'get', DOMAIN);
  }
  async joinRoom(room, nick) {
    await this.raw(`<presence to='${room}/${esc(nick)}'><x xmlns='http://jabber.org/protocol/muc'><history maxstanzas='0'/></x></presence>`);
    const r = room.replaceAll('.', '\\.');
    const m = await this.until(new RegExp(`<presence\\b[^>]*from=["']${r}/[^>]*>[\\s\\S]*?code=["']110["']|<presence\\b[^>]*type=["']error["'][\\s\\S]*?</presence>`));
    if (/type=["']error["']/.test(m[0])) throw new Error(`${this.jid} couldn't join ${room}: ${m[0].slice(0, 400)}`);
  }
  close() {
    this.raw('</stream:stream>');
    this.sock.end();
  }
}

const PEOPLE = { maya: 'Maya Okafor', sam: 'Sam Reyes', nina: 'Nina Park', theo: 'Theo Lindqvist' };

async function main() {
  const luke = await new Client('luke').connect();
  const stored = await luke.iq(`<query xmlns='jabber:iq:private'><demo xmlns='dev.xenia.demo'/></query>`);
  if (/<demo[^>]*>1</.test(stored)) {
    console.log('XMPP demo data already there.');
    luke.close();
    return;
  }
  const people = {};
  for (const user of Object.keys(PEOPLE)) people[user] = await new Client(user).connect();

  // Mutual contacts, with names.
  for (const [user, name] of Object.entries(PEOPLE)) {
    const other = people[user];
    await luke.iq(`<query xmlns='jabber:iq:roster'><item jid='${other.jid}' name='${esc(name)}'/></query>`, 'set');
    await other.iq(`<query xmlns='jabber:iq:roster'><item jid='${luke.jid}' name='Luke'/></query>`, 'set');
    await luke.raw(`<presence to='${other.jid}' type='subscribe'/>`);
    await other.raw(`<presence to='${luke.jid}' type='subscribed'/><presence to='${luke.jid}' type='subscribe'/>`);
    await luke.raw(`<presence to='${other.jid}' type='subscribed'/>`);
  }
  await luke.flush();

  const { maya, sam, nina, theo } = people;
  // Maya: a correction and a reaction, ending on her question.
  await maya.message(luke.jid, 'Gym tonight or tomorrow?');
  const tonight = await luke.message(maya.jid, 'Tonight works, 7?');
  const typo = await maya.message(luke.jid, 'See you at 7, bring the tape');
  await maya.message(luke.jid, 'See you at 7, bring the finger tape', {
    extra: `<replace xmlns='urn:xmpp:message-correct:0' id='${typo}'/>`,
  });
  await luke.message(maya.jid, null, {
    extra: `<reactions xmlns='urn:xmpp:reactions:0' id='${typo}'><reaction>👍</reaction></reactions><store xmlns='urn:xmpp:hints'/>`,
  });
  await maya.message(luke.jid, 'Also, did you book the campsite for the 21st?', {
    extra: `<reply xmlns='urn:xmpp:reply:0' id='${tonight}' to='${luke.jid}'/>`,
  });

  // Sam: read, Luke wrote last.
  await sam.message(luke.jid, 'Pushed the fix for the calendar sync');
  await luke.message(sam.jid, 'Thanks, testing it now');

  // Nina: a longer exchange, unread at the end.
  await nina.message(luke.jid, 'Are you around this weekend? I could use a hand moving the bookshelf');
  await luke.message(nina.jid, 'Saturday morning works for me');
  await nina.message(luke.jid, 'Perfect. Coffee and pastries are on me');
  await nina.message(luke.jid, 'The building has no elevator, just so you know');

  // Theo: one message.
  await theo.message(luke.jid, 'Here are the slides from Tuesday, let me know what you think');

  // The group, bookmarked for Luke.
  for (const [client, nick] of [[maya, 'Maya'], [theo, 'Theo'], [nina, 'Nina']]) await client.joinRoom(GROUP, nick);
  await maya.message(GROUP, 'Who is in for Thursday?', { type: 'groupchat' });
  await theo.message(GROUP, 'Me, but I might be 15 minutes late', { type: 'groupchat' });
  await nina.message(GROUP, 'In. Bringing the new rope', { type: 'groupchat' });
  for (const client of [maya, theo, nina]) await client.flush();
  const options = `<publish-options><x xmlns='jabber:x:data' type='submit'><field var='FORM_TYPE' type='hidden'><value>http://jabber.org/protocol/pubsub#publish-options</value></field><field var='pubsub#persist_items'><value>true</value></field><field var='pubsub#max_items'><value>max</value></field><field var='pubsub#send_last_published_item'><value>never</value></field><field var='pubsub#access_model'><value>whitelist</value></field></x></publish-options>`;
  await luke.iq(`<pubsub xmlns='http://jabber.org/protocol/pubsub'><publish node='urn:xmpp:bookmarks:1'><item id='${GROUP}'><conference xmlns='urn:xmpp:bookmarks:1' name='Climbing crew' autojoin='true'><nick>Luke</nick></conference></item></publish>${options}</pubsub>`, 'set');

  await luke.iq(`<query xmlns='jabber:iq:private'><demo xmlns='dev.xenia.demo'>1</demo></query>`, 'set');
  for (const client of [luke, ...Object.values(people)]) client.close();
  await sleep(300);
  console.log('XMPP demo data added.');
}

main().catch((e) => {
  console.error(e.stack ?? e.message);
  process.exit(1);
});
