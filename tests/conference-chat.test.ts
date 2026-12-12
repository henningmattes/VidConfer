import { test } from 'node:test';
import assert from 'node:assert/strict';
import { Conference } from '../apps/web/src/conference.ts';
import {
  createHostKeys,
  createIdentity,
  randomSecret,
  signChatDeletion,
  verifyChatDeletion,
} from '../packages/protocol/crypto.ts';
import {
  CHAT_RECEIVE_RATE,
  CHAT_SEND_RATE,
  MAX_CHAT_TEXT,
  parseChatPayload,
} from '../packages/protocol/chat.ts';
import { initialState, type ChatMode, type Invite } from '../packages/protocol/index.ts';

async function participant(role: 'host' | 'guest', chat: ChatMode) {
  const keys = await createHostKeys();
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: keys.publicKey,
    ...(role === 'host' ? { hostPrivate: keys.privateKey } : {}),
  };
  const c = new Conference() as any;
  c.invite = invite;
  c.identity = await createIdentity(role === 'host' ? 'Gastgeberin' : 'Gast');
  c.state.host = role === 'host';
  c.state.authenticated = true;
  c.stopped = false;
  c.applyState({ ...initialState(), version: 1, chat });
  const broadcasts: { message: any; except?: string }[] = [];
  // Open data channels; a test sets 0 to simulate that nobody is directly connected.
  const channels = { open: 2 };
  c.mesh = {
    reachable: () => channels.open,
    broadcast: (message: object, except?: string) => {
      broadcasts.push({ message, except });
      return channels.open;
    },
    applyRevocations() {},
    announceDeparture: () => false,
    dispose() {},
  };
  return {
    c,
    invite,
    broadcasts,
    channels,
    hostInvite: { ...invite, hostPrivate: keys.privateKey },
  };
}
const message = (text: string) => ({
  type: 'chat',
  id: crypto.randomUUID(),
  sentAt: Date.now(),
  text,
});
const sender = (name: string, role: 'host' | 'guest') => ({
  peer: crypto.randomUUID(),
  name,
  role,
});
const setMode = (c: any, chat: ChatMode) =>
  c.applyState({ ...c.roomState, version: c.roomState.version + 1, chat });

test('receivers enforce the chat mode and the rate limit and show the admitted sender', async () => {
  const { c } = await participant('guest', 'host');
  try {
    const mallory = sender('Mallory', 'guest');
    const host = sender('Gastgeberin', 'host');
    c.receiveChat(mallory, message('umgangen'));
    assert.equal(c.state.chat.length, 0);
    c.receiveChat(host, message('Hallo'));
    assert.deepEqual(
      c.state.chat.map((e: any) => [e.name, e.host, e.self, e.text]),
      [['Gastgeberin', true, false, 'Hallo']],
    );
    assert.equal(c.state.chatIncoming, 1);
    assert.equal(c.state.chatAnnouncement, 'Gastgeber Gastgeberin: Hallo');
    setMode(c, 'off');
    c.receiveChat(host, message('aus'));
    assert.equal(c.state.chat.length, 1);

    setMode(c, 'all');
    // Attribution inside a message is a forgery and drops it.
    c.receiveChat(mallory, { ...message('Ich bin die Gastgeberin'), role: 'host' });
    c.receiveChat(mallory, { ...message('Ich bin die Gastgeberin'), name: 'Gastgeberin' });
    const once = message('einmal');
    c.receiveChat(mallory, once);
    c.receiveChat(mallory, once);
    assert.deepEqual(
      c.state.chat.map((e: any) => [e.name, e.host, e.text]),
      [
        ['Gastgeberin', true, 'Hallo'],
        ['Mallory', false, 'einmal'],
      ],
    );
    // Four attempts so far count toward Mallory's window; the rest of it is accepted.
    for (let i = 0; i < 20; i++) c.receiveChat(mallory, message(`Flut ${i}`));
    assert.equal(
      c.state.chat.filter((e: any) => e.from === mallory.peer).length,
      1 + CHAT_RECEIVE_RATE.messages - 4,
    );
    // Other senders have their own limit.
    c.receiveChat(host, message('weiter'));
    assert.equal(c.state.chat.at(-1).text, 'weiter');
    // Removed participants are ignored.
    c.applyState({ ...c.roomState, version: c.roomState.version + 1, revoked: [mallory.peer] });
    const before = c.state.chat.length;
    c.receiveChat(mallory, message('nach dem Entfernen'));
    assert.equal(c.state.chat.length, before);
  } finally {
    c.dispose();
  }
});

test('host deletions are verified, applied once and passed on; forged ones are ignored', async () => {
  const { c, invite, hostInvite, broadcasts } = await participant('guest', 'all');
  try {
    const anna = sender('Anna', 'guest');
    const first = message('bitte löschen');
    c.receiveChat(anna, first);
    const relay = crypto.randomUUID();
    const forger = await createHostKeys();
    await c.receiveChatDeletion(
      await signChatDeletion(
        { ...invite, hostPrivate: forger.privateKey },
        { peer: anna.peer, message: first.id },
      ),
      relay,
    );
    assert.equal(c.state.chat[0].deleted, false);
    assert.equal(c.state.chat[0].text, 'bitte löschen');
    assert.match(c.state.toast, /ungültige Gastgebernachricht/);
    assert.equal(broadcasts.length, 0);

    const token = await signChatDeletion(hostInvite, { peer: anna.peer, message: first.id });
    await c.receiveChatDeletion(token, relay);
    assert.equal(c.state.chat[0].deleted, true);
    assert.equal(c.state.chat[0].text, '');
    // Passed on once, not back to where it came from.
    assert.deepEqual(broadcasts, [{ message: { type: 'chat-delete', token }, except: relay }]);
    await c.receiveChatDeletion(token, crypto.randomUUID());
    assert.equal(broadcasts.length, 1);

    // A deletion that overtakes its message keeps the message hidden.
    const later = message('später');
    await c.receiveChatDeletion(
      await signChatDeletion(hostInvite, { peer: anna.peer, message: later.id }),
      relay,
    );
    c.receiveChat(anna, later);
    assert.deepEqual(
      c.state.chat.map((e: any) => [e.text, e.deleted]),
      [
        ['', true],
        ['', true],
      ],
    );
    assert.equal(c.state.chatIncoming, 1);
  } finally {
    c.dispose();
  }
});

test('sending follows the chat mode and the own rate limit and uses the strict shape', async () => {
  const guest = await participant('guest', 'host');
  const host = await participant('host', 'host');
  try {
    assert.equal(guest.c.sendChat('Hallo'), false);
    assert.equal(guest.broadcasts.length, 0);
    setMode(guest.c, 'all');
    assert.equal(guest.c.sendChat('  Hallo  '), true);
    const sent = guest.broadcasts[0].message;
    assert.deepEqual(parseChatPayload(sent), sent);
    assert.equal(sent.text, 'Hallo');
    assert.deepEqual(
      guest.c.state.chat.map((e: any) => [e.self, e.host, e.name, e.text]),
      [[true, false, 'Gast', 'Hallo']],
    );
    assert.equal(guest.c.sendChat(' \n '), false);
    assert.equal(guest.c.sendChat('x'.repeat(MAX_CHAT_TEXT + 1)), false);
    for (let i = 0; i < 20; i++) guest.c.sendChat(`Nachricht ${i}`);
    assert.equal(guest.broadcasts.length, CHAT_SEND_RATE.messages);
    assert.match(guest.c.state.toast, /langsamer/);

    // The host may write in host-only mode; nobody may when the chat is off.
    assert.equal(host.c.sendChat('Ansage'), true);
    assert.equal(host.c.state.chat[0].host, true);
    setMode(host.c, 'off');
    assert.equal(host.c.sendChat('aus'), false);
    // Only the host signs deletions; they go to everybody and apply locally.
    const entry = host.c.state.chat[0];
    await host.c.deleteChat(entry.key);
    assert.equal(host.c.state.chat[0].deleted, true);
    const deletion = host.broadcasts.at(-1)!.message;
    assert.equal(deletion.type, 'chat-delete');
    assert.deepEqual(
      await verifyChatDeletion(deletion.token, host.invite.hostPublic, host.invite.roomId),
      { peer: host.c.identity.id, message: entry.id },
    );
    const count = guest.broadcasts.length;
    await guest.c.deleteChat(guest.c.state.chat[0].key);
    assert.equal(guest.broadcasts.length, count);
    assert.equal(guest.c.state.chat[0].deleted, false);
  } finally {
    guest.c.dispose();
    host.c.dispose();
  }
});

test('a message that reaches nobody is reported as not sent and costs no rate budget', async () => {
  const { c, broadcasts, channels } = await participant('guest', 'all');
  try {
    channels.open = 0;
    assert.equal(c.sendChat('Hallo?'), false);
    assert.equal(c.state.chat.length, 0);
    assert.equal(broadcasts.length, 0);
    assert.match(c.state.toast, /niemand direkt verbunden/);
    for (let i = 0; i < 20; i++) c.sendChat(`ins Leere ${i}`);
    channels.open = 1;
    for (let i = 0; i < 20; i++) c.sendChat(`Nachricht ${i}`);
    assert.equal(c.state.chat.length, CHAT_SEND_RATE.messages);
    // A channel that closes between the check and sending also counts as not sent.
    c.mesh.reachable = () => 1;
    channels.open = 0;
    c.ownChatLimit.clear();
    assert.equal(c.sendChat('zu spät'), false);
    assert.equal(c.state.chat.at(-1).text, `Nachricht ${CHAT_SEND_RATE.messages - 1}`);
  } finally {
    c.dispose();
  }
});

test('receivers accept everything a regular sender may send, despite varying delays', async (t) => {
  t.mock.timers.enable({ apis: ['Date'], now: 1_000_000 });
  const start = Date.now();
  const alice = await participant('guest', 'all');
  const bob = await participant('guest', 'all');
  try {
    // Alice writes as fast as her own limit allows, for 25 seconds.
    const sent: { at: number; message: unknown }[] = [];
    for (let at = 0; at <= 25_000; at += 100) {
      t.mock.timers.setTime(start + at);
      if (alice.c.sendChat(`Nachricht ${at}`))
        sent.push({ at, message: alice.broadcasts.at(-1)!.message });
    }
    assert.equal(sent.length, 3 * CHAT_SEND_RATE.messages);
    // The ordered channel delivers her first burst 900 ms late and the others at once,
    // so two bursts fall into one receiver window.
    const from = { peer: alice.c.identity.id, name: 'Gast', role: 'guest' };
    for (const [i, { at, message }] of sent.entries()) {
      t.mock.timers.setTime(start + at + (i < CHAT_SEND_RATE.messages ? 900 : 0));
      bob.c.receiveChat(from, message);
    }
    assert.equal(bob.c.state.chat.length, sent.length);
  } finally {
    alice.c.dispose();
    bob.c.dispose();
  }
});
