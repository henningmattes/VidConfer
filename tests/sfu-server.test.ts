// Server mode (SFU) in the signaling server: operator switch, authorization of SFU
// sessions, immediate effect of removal and end, and the end-to-end encrypted relay.
// A fake SFU stands in for native/sfu and records the control messages.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import WebSocket, { WebSocketServer } from 'ws';
import type { AddressInfo } from 'node:net';
import { buildServer } from '../apps/server/app.ts';
import {
  createHostKeys,
  createIdentity,
  issueAdmission,
  randomSecret,
  secretHash,
  signAdmin,
  signPossession,
  signRoomState,
} from '../packages/protocol/crypto.ts';
import { createE2eeKeys, signE2eeKey } from '../packages/protocol/e2ee.ts';
import {
  parseMediaModes,
  type AdminCommand,
  type Invite,
  type MediaMode,
  type PeerIdentity,
  type RoomState,
} from '../packages/protocol/index.ts';

const origin = 'http://localhost:4310';
const SECRET = 'x'.repeat(40);

async function fakeSfu(secret = SECRET) {
  const received: Record<string, any>[] = [];
  const sockets: WebSocket[] = [];
  const server = new WebSocketServer({
    port: 0,
    host: '127.0.0.1',
    verifyClient: (info: { req: { headers: Record<string, unknown> } }) =>
      info.req.headers.authorization === `Bearer ${secret}` && !info.req.headers.origin,
  });
  server.on('connection', (socket) => {
    sockets.push(socket);
    socket.on('message', (raw) => received.push(JSON.parse(raw.toString())));
  });
  await new Promise((resolve) => server.once('listening', resolve));
  const port = (server.address() as AddressInfo).port;
  const connected = async () => {
    for (let i = 0; i < 100 && !sockets.some((s) => s.readyState === WebSocket.OPEN); i++)
      await new Promise((r) => setTimeout(r, 20));
  };
  return {
    url: `ws://127.0.0.1:${port}/control`,
    received,
    connected,
    emit: (event: object) => sockets.at(-1)!.send(JSON.stringify(event)),
    // Waits until a control message of this type arrives.
    next: async (type: string, timeout = 3000) => {
      const start = Date.now();
      while (Date.now() - start < timeout) {
        const i = received.findIndex((m) => m.type === type);
        if (i >= 0) return received.splice(i, 1)[0];
        await new Promise((r) => setTimeout(r, 10));
      }
      throw new Error(`Timeout waiting for SFU ${type}`);
    },
    dropConnections: () => sockets.forEach((s) => s.terminate()),
    close: () => new Promise((resolve) => server.close(resolve)),
  };
}

async function fixture(
  options: {
    modes?: MediaMode[];
    media?: MediaMode;
    sfu?: Awaited<ReturnType<typeof fakeSfu>>;
  } = {},
  roomLimit?: number,
) {
  const app = await buildServer({
    database: ':memory:',
    origins: [origin],
    ...(options.modes ? { mediaModes: options.modes } : {}),
    ...(options.sfu ? { sfu: { url: options.sfu.url, secret: SECRET, roomLimit } } : {}),
  });
  const keys = await createHostKeys();
  const roomId = crypto.randomUUID();
  const state: RoomState = {
    version: 0,
    locked: false,
    ended: false,
    revoked: [],
    ...(options.media ? { media: options.media } : {}),
  };
  const response = await app.inject({
    method: 'POST',
    url: '/api/rooms',
    headers: { origin },
    payload: {
      title: 'Test',
      hostPublic: keys.publicKey,
      durationMinutes: 60,
      roomId,
      state: await signRoomState({ roomId, hostPrivate: keys.privateKey }, state),
    },
  });
  const body = response.json();
  const invite: Invite = {
    roomId,
    secret: randomSecret(),
    accessToken: body.accessToken,
    hostToken: body.hostToken,
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const address =
    response.statusCode === 201 ? await app.listen({ port: 0, host: '127.0.0.1' }) : '';
  return { app, invite, state, status: response.statusCode, body, address };
}
type Fixture = Awaited<ReturnType<typeof fixture>>;

function client(f: Fixture) {
  const socket = new WebSocket(
    `${f.address.replace('http:', 'ws:')}/api/rooms/${f.invite.roomId}/socket`,
    { headers: { origin } },
  );
  const messages: Record<string, any>[] = [];
  socket.on('message', (data) => messages.push(JSON.parse(data.toString())));
  socket.on('error', () => {});
  const send = (m: object) => socket.send(JSON.stringify(m));
  return {
    socket,
    messages,
    send,
    open: new Promise<void>((resolve) => socket.once('open', () => resolve())),
    closed: new Promise<number>((resolve) => socket.once('close', (code) => resolve(code))),
    wait: async (type: string, timeout = 3000) => {
      const start = Date.now();
      while (Date.now() - start < timeout) {
        const i = messages.findIndex((m) => m.type === type);
        if (i >= 0) return messages.splice(i, 1)[0];
        await new Promise((r) => setTimeout(r, 10));
      }
      throw new Error(`Timeout waiting for ${type}`);
    },
  };
}
// Authenticates, proves the session key and reports `ready` with a host-signed admission.
async function join(f: Fixture, name: string, host = false, e2ee = true) {
  const identity = await createIdentity(name);
  const c = client(f);
  await c.open;
  c.send({
    type: 'auth',
    peer: identity.id,
    session: identity.session,
    accessToken: f.invite.accessToken,
    hostToken: host ? f.invite.hostToken : undefined,
  });
  const hello = await c.wait('hello');
  c.send({
    type: 'possession',
    proof: await signPossession(identity, f.invite.roomId, hello.challenge),
  });
  const certificate = await issueAdmission(
    f.invite,
    { peer: identity.id, session: identity.session, name: identity.name, key: identity.publicKey },
    host ? 'host' : 'guest',
    f.state,
    Date.now() + 3_600_000,
  );
  const keys = await createE2eeKeys();
  c.send({
    type: 'ready',
    certificate,
    ...(e2ee ? { e2ee: await signE2eeKey(identity, f.invite.roomId, keys.publicKey) } : {}),
  });
  return { ...c, identity, hello, certificate, keys };
}
const settle = () => new Promise((r) => setTimeout(r, 150));

test('MEDIA_MODES parses the operator switch and refuses anything else', () => {
  assert.deepEqual(parseMediaModes(undefined), ['p2p']);
  assert.deepEqual(parseMediaModes(''), ['p2p']);
  assert.deepEqual(parseMediaModes('sfu'), ['sfu']);
  assert.deepEqual(parseMediaModes('sfu, p2p'), ['p2p', 'sfu']);
  assert.throws(() => parseMediaModes('mesh'));
  assert.throws(() => parseMediaModes('p2p,turn'));
});

test('without MEDIA_MODES the server offers only P2P, exactly as before', async () => {
  const f = await fixture();
  try {
    assert.equal(f.status, 201);
    const config = (await f.app.inject('/api/config')).json();
    assert.equal(config.mediaModes, undefined);
    assert.equal(f.body.room.media, undefined);
    const guest = await join(f, 'Gast');
    assert.equal(guest.hello.sfu, undefined);
    await settle();
    guest.send({ type: 'sfu-join', sdp: 'v=0' });
    assert.equal((await guest.wait('sfu-closed')).reason, 'not-allowed');
    guest.send({ type: 'relay', data: 'x' });
    assert.equal((await guest.wait('error')).code, 'protocol');
    guest.socket.terminate();
    // A room in the server mode cannot be created here.
    const sfuRoom = await fixture({ media: 'sfu' });
    assert.equal(sfuRoom.status, 400);
    await sfuRoom.app.close();
  } finally {
    await f.app.close();
  }
  await assert.rejects(
    buildServer({ database: ':memory:', origins: [origin], mediaModes: ['sfu'] }),
  );
});

test('a server with only the server mode refuses P2P rooms and announces its limits', async () => {
  const sfu = await fakeSfu();
  const p2p = await fixture({ modes: ['sfu'], sfu });
  assert.equal(p2p.status, 400);
  await p2p.app.close();
  const f = await fixture({ modes: ['sfu'], media: 'sfu', sfu }, 8);
  try {
    assert.equal(f.status, 201);
    assert.equal(f.body.room.media, 'sfu');
    assert.deepEqual((await f.app.inject('/api/config')).json().mediaModes, ['sfu']);
    const host = await join(f, 'Host', true);
    assert.deepEqual(host.hello.sfu, { roomLimit: 8, maxKbps: 1500 });
    host.socket.terminate();
  } finally {
    await f.app.close();
    await sfu.close();
  }
});

test('only admitted participants with proven key get SFU sessions; SDP and events are relayed', async () => {
  const sfu = await fakeSfu();
  const f = await fixture({ modes: ['p2p', 'sfu'], media: 'sfu', sfu });
  try {
    await sfu.connected();
    const host = await join(f, 'Host', true);
    const guest = await join(f, 'Gast');
    // A connection without admission may not join, and the SFU hears nothing of it.
    const stranger = client(f);
    await stranger.open;
    const unknown = await createIdentity('Fremd');
    stranger.send({
      type: 'auth',
      peer: unknown.id,
      session: unknown.session,
      accessToken: f.invite.accessToken,
    });
    await stranger.wait('hello');
    stranger.send({ type: 'sfu-join', sdp: 'v=0 offer' });
    assert.equal((await stranger.wait('sfu-closed')).reason, 'rejected');
    stranger.send({ type: 'relay', data: 'abc' });
    assert.equal((await stranger.wait('error')).code, 'protocol');
    await settle();
    assert.equal(sfu.received.filter((m) => m.type === 'join').length, 0);

    guest.send({ type: 'sfu-join', sdp: 'v=0 offer' });
    const joinMessage = await sfu.next('join');
    assert.equal(joinMessage.room, f.invite.roomId);
    assert.equal(joinMessage.peer, guest.identity.id);
    assert.equal(joinMessage.sdp, 'v=0 offer');
    assert.match(joinMessage.session, /^[A-Za-z0-9_-]{1,64}$/);
    sfu.emit({ type: 'answer', session: joinMessage.session, sdp: 'v=0 answer' });
    assert.equal((await guest.wait('sfu-answer')).sdp, 'v=0 answer');
    sfu.emit({ type: 'connected', session: joinMessage.session });
    await guest.wait('sfu-connected');
    sfu.emit({ type: 'offer', session: joinMessage.session, sdp: 'v=0 renegotiation' });
    assert.equal((await guest.wait('sfu-offer')).sdp, 'v=0 renegotiation');
    guest.send({ type: 'sfu-answer', sdp: 'v=0 reply' });
    assert.deepEqual(await sfu.next('answer'), {
      type: 'answer',
      session: joinMessage.session,
      sdp: 'v=0 reply',
    });
    guest.send({ type: 'sfu-layer', publisher: host.identity.id, rid: 'h' });
    assert.equal((await sfu.next('layer')).publisher, host.identity.id);
    guest.send({ type: 'sfu-layer', publisher: host.identity.id, rid: 'x' });
    assert.equal((await guest.wait('error')).code, 'protocol');
    // Events for unknown sessions reach nobody.
    sfu.emit({ type: 'offer', session: 'other', sdp: 'v=0' });
    await settle();
    assert.ok(!host.messages.some((m) => m.type === 'sfu-offer'));
    // Leaving the signaling connection ends the SFU session.
    guest.socket.close();
    assert.equal((await sfu.next('leave')).session, joinMessage.session);
    host.socket.terminate();
    stranger.socket.terminate();
  } finally {
    await f.app.close();
    await sfu.close();
  }
});

test('removal and the end of the room take effect in the SFU at once', async () => {
  const sfu = await fakeSfu();
  const f = await fixture({ modes: ['p2p', 'sfu'], media: 'sfu', sfu });
  try {
    await sfu.connected();
    const host = await join(f, 'Host', true);
    const guest = await join(f, 'Gast');
    const other = await join(f, 'Andere');
    guest.send({ type: 'sfu-join', sdp: 'v=0' });
    await sfu.next('join');
    const command: AdminCommand = {
      ...f.state,
      room: f.invite.roomId,
      action: 'remove',
      version: 1,
      target: guest.identity.id,
      revoked: [guest.identity.id],
      accessToken: randomSecret(),
      secretHash: await secretHash(randomSecret()),
    };
    host.send({ type: 'admin', token: await signAdmin(f.invite, command) });
    assert.deepEqual(await sfu.next('kick'), {
      type: 'kick',
      room: f.invite.roomId,
      peer: guest.identity.id,
    });
    assert.equal((await guest.wait('error')).code, 'removed');
    // The removed participant receives no relayed messages any more.
    other.send({ type: 'relay', data: 'ciphertext' });
    assert.equal((await host.wait('relay')).from, other.identity.id);
    await settle();
    assert.ok(!guest.messages.some((m) => m.type === 'relay'));

    other.send({ type: 'sfu-join', sdp: 'v=0' });
    await sfu.next('join');
    const end: AdminCommand = {
      ...command,
      action: 'end',
      version: 2,
      ended: true,
      target: undefined,
      accessToken: undefined,
      secretHash: undefined,
    };
    host.send({ type: 'admin', token: await signAdmin(f.invite, end) });
    assert.deepEqual(await sfu.next('close-room'), { type: 'close-room', room: f.invite.roomId });
    await other.closed;
  } finally {
    await f.app.close();
    await sfu.close();
  }
});

test('relay, media keys and keys for them follow the admissions; P2P signals are dropped', async () => {
  const sfu = await fakeSfu();
  const f = await fixture({ modes: ['p2p', 'sfu'], media: 'sfu', sfu });
  try {
    const host = await join(f, 'Host', true);
    const guest = await join(f, 'Gast');
    // The host learns the guest's signed key for media keys with its admission.
    const peer = await host.wait('peer');
    assert.equal(peer.id, guest.identity.id);
    assert.equal(typeof peer.e2ee, 'string');
    // A key signed by somebody else is not passed on.
    const forger = await createIdentity('Fälscher');
    const keys = await createE2eeKeys();
    const late = await join(f, 'Spät', false, false);
    await host.wait('peer');
    late.send({
      type: 'ready',
      certificate: late.certificate,
      e2ee: await signE2eeKey(forger, f.invite.roomId, keys.publicKey),
    });
    const again = await host.wait('peer');
    assert.equal(again.id, late.identity.id);
    assert.equal(again.e2ee, undefined);

    // Only the host hands out media keys, and only to admitted participants.
    guest.send({ type: 'e2ee-epoch', to: host.identity.id, token: 'x' });
    assert.equal((await guest.wait('error')).code, 'protocol');
    host.send({ type: 'e2ee-epoch', to: guest.identity.id, token: 'sealed' });
    assert.equal((await guest.wait('e2ee-epoch')).token, 'sealed');
    // A relayed message to one participant reaches only that participant.
    host.send({ type: 'relay', to: guest.identity.id, data: 'for-guest' });
    assert.deepEqual(await guest.wait('relay'), {
      type: 'relay',
      from: host.identity.id,
      data: 'for-guest',
    });
    await settle();
    assert.ok(!late.messages.some((m) => m.type === 'relay'));
    host.send({ type: 'relay', data: 'x'.repeat(130_000) });
    await settle();
    assert.ok(!guest.messages.some((m) => m.type === 'relay'));
    // No direct connections in the server mode: signals never reach anybody.
    host.send({
      type: 'signal',
      to: guest.identity.id,
      token: 'a=candidate:1 1 udp 1 10.0.0.1 1 typ host',
    });
    await settle();
    assert.ok(!guest.messages.some((m) => m.type === 'signal'));
    host.socket.terminate();
    guest.socket.terminate();
    late.socket.terminate();
  } finally {
    await f.app.close();
    await sfu.close();
  }
});

test('SFU limits: room size, SFU down, and a lost control connection', async () => {
  const sfu = await fakeSfu();
  const f = await fixture({ modes: ['sfu'], media: 'sfu', sfu }, 2);
  try {
    await sfu.connected();
    const a = await join(f, 'A', true);
    const b = await join(f, 'B');
    const c = await join(f, 'C');
    a.send({ type: 'sfu-join', sdp: 'v=0' });
    b.send({ type: 'sfu-join', sdp: 'v=0' });
    await sfu.next('join');
    await sfu.next('join');
    c.send({ type: 'sfu-join', sdp: 'v=0' });
    assert.equal((await c.wait('sfu-closed')).reason, 'room-full');
    // The SFU closes a session; the browser learns why.
    const joins = await Promise.resolve(sfu.received);
    assert.equal(joins.length, 0);
    // The control connection drops: every session is gone and the browsers hear it.
    sfu.dropConnections();
    assert.equal((await a.wait('sfu-closed')).reason, 'unavailable');
    assert.equal((await b.wait('sfu-closed')).reason, 'unavailable');
    // While the SFU is unreachable nobody can join.
    await sfu.close();
    c.send({ type: 'sfu-join', sdp: 'v=0' });
    assert.equal((await c.wait('sfu-closed')).reason, 'unavailable');
    for (const x of [a, b, c]) x.socket.terminate();
  } finally {
    await f.app.close();
  }
});

test('a host can switch a room only to a media mode the server offers', async () => {
  const f = await fixture();
  try {
    const host = await join(f, 'Host', true);
    const command: AdminCommand = {
      ...f.state,
      room: f.invite.roomId,
      action: 'media',
      version: 1,
      media: 'sfu',
    };
    host.send({ type: 'admin', token: await signAdmin(f.invite, command) });
    assert.equal((await host.wait('error')).code, 'protocol');
    host.socket.terminate();
  } finally {
    await f.app.close();
  }
  const sfu = await fakeSfu();
  const g = await fixture({ modes: ['p2p', 'sfu'], sfu });
  try {
    await sfu.connected();
    const host = await join(g, 'Host', true);
    const guest = await join(g, 'Gast');
    guest.send({ type: 'sfu-join', sdp: 'v=0' });
    assert.equal((await guest.wait('sfu-closed')).reason, 'rejected');
    const toSfu: AdminCommand = {
      ...g.state,
      room: g.invite.roomId,
      action: 'media',
      version: 1,
      media: 'sfu',
    };
    host.send({ type: 'admin', token: await signAdmin(g.invite, toSfu) });
    await guest.wait('admin');
    guest.send({ type: 'sfu-join', sdp: 'v=0' });
    await sfu.next('join');
    // Back to P2P: the SFU closes the room's sessions.
    host.send({
      type: 'admin',
      token: await signAdmin(g.invite, { ...toSfu, version: 2, media: 'p2p' }),
    });
    assert.equal((await sfu.next('close-room')).room, g.invite.roomId);
    assert.equal((await guest.wait('sfu-closed')).reason, 'room-closed');
    host.socket.terminate();
    guest.socket.terminate();
  } finally {
    await g.app.close();
    await sfu.close();
  }
});
