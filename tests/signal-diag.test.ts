// Per-pair signal counters in the signaling server and the `diag` request: counts only,
// only for pairs the requester is part of, only for ready participants, at most one
// answer per second, and nothing left behind when a participant leaves.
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
import type { Invite, PeerIdentity, RoomState } from '../packages/protocol/index.ts';

const origin = 'http://localhost:4310';
const SECRET = 'x'.repeat(40);
const TOKEN = 'a=candidate:1 1 udp 1 198.51.100.7 5000 typ host';
const settle = (ms = 150) => new Promise((r) => setTimeout(r, ms));
// Just past the rate limit of one `diag` answer per second.
const nextSecond = () => settle(1050);

// Stands in for native/sfu; these tests only need a control connection to exist.
async function fakeSfu() {
  const server = new WebSocketServer({ port: 0, host: '127.0.0.1' });
  await new Promise((resolve) => server.once('listening', resolve));
  return {
    url: `ws://127.0.0.1:${(server.address() as AddressInfo).port}/control`,
    close: () => {
      server.clients.forEach((s) => s.terminate());
      return new Promise((resolve) => server.close(resolve));
    },
  };
}

async function fixture(options: { sfu?: boolean; defaultLog?: boolean } = {}) {
  const lines: { message: string; fields: Record<string, string | number> }[] = [];
  const sfu = options.sfu ? await fakeSfu() : undefined;
  const app = await buildServer({
    database: ':memory:',
    origins: [origin],
    ...(sfu ? { mediaModes: ['p2p', 'sfu'], sfu: { url: sfu.url, secret: SECRET } } : {}),
    ...(options.defaultLog ? {} : { log: (message, fields) => lines.push({ message, fields }) }),
  });
  const keys = await createHostKeys();
  const roomId = crypto.randomUUID();
  const state: RoomState = {
    version: 0,
    locked: false,
    ended: false,
    revoked: [],
    ...(sfu ? { media: 'sfu' as const } : {}),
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
  assert.equal(response.statusCode, 201);
  const body = response.json();
  const invite: Invite = {
    roomId,
    secret: randomSecret(),
    accessToken: body.accessToken,
    hostToken: body.hostToken,
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const address = await app.listen({ port: 0, host: '127.0.0.1' });
  const sockets: WebSocket[] = [];
  return {
    app,
    invite,
    state,
    address,
    lines,
    sockets,
    close: async () => {
      sockets.forEach((s) => s.terminate());
      await app.close();
      await sfu?.close();
    },
  };
}
type Fixture = Awaited<ReturnType<typeof fixture>>;

function client(f: Fixture) {
  const socket = new WebSocket(
    `${f.address.replace('http:', 'ws:')}/api/rooms/${f.invite.roomId}/socket`,
    { headers: { origin } },
  );
  f.sockets.push(socket);
  const messages: Record<string, any>[] = [];
  socket.on('message', (data) => messages.push(JSON.parse(data.toString())));
  socket.on('error', () => {});
  return {
    socket,
    messages,
    send: (m: object) => socket.send(JSON.stringify(m)),
    open: new Promise<void>((resolve) => socket.once('open', () => resolve())),
    closed: new Promise<number>((resolve) => socket.once('close', (code) => resolve(code))),
    wait: async (type: string, timeout = 3000) => {
      const start = Date.now();
      while (Date.now() - start < timeout) {
        const i = messages.findIndex((m) => m.type === type);
        if (i >= 0) return messages.splice(i, 1)[0];
        await settle(10);
      }
      throw new Error(`Timeout waiting for ${type}`);
    },
    count: (type: string) => messages.filter((m) => m.type === type).length,
  };
}
type Client = ReturnType<typeof client> & { identity: PeerIdentity };

// Authenticates and proves the session key; `ready` with a host-signed admission unless
// `ready` is false (a connection the host has not admitted).
async function join(f: Fixture, name: string, host = false, ready = true, identity?: PeerIdentity) {
  const id = identity ?? (await createIdentity(name));
  const c = client(f);
  await c.open;
  c.send({
    type: 'auth',
    peer: id.id,
    session: id.session,
    accessToken: f.invite.accessToken,
    hostToken: host ? f.invite.hostToken : undefined,
  });
  const hello = await c.wait('hello');
  c.send({
    type: 'possession',
    proof: await signPossession(id, f.invite.roomId, hello.challenge),
  });
  if (ready)
    c.send({
      type: 'ready',
      certificate: await issueAdmission(
        f.invite,
        { peer: id.id, session: id.session, name: id.name, key: id.publicKey },
        host ? 'host' : 'guest',
        f.state,
        Date.now() + 3_600_000,
      ),
    });
  return { ...c, identity: id } as Client;
}
// A ready host and a ready guest that the host knows about.
async function pair(f: Fixture) {
  const host = await join(f, 'Host', true);
  const guest = await join(f, 'Gast');
  assert.equal((await host.wait('peer')).id, guest.identity.id);
  return { host, guest };
}
const signal = (from: Client, to: string, times = 1) => {
  for (let i = 0; i < times; i++) from.send({ type: 'signal', to, token: TOKEN });
};
async function diag(from: Client, peer: unknown) {
  from.send({ type: 'diag', peer });
  return from.wait('diag');
}
const counts = (forwarded: number, dropped: number) => ({ forwarded, dropped });

test('/api/config tells clients that the server answers `diag`', async () => {
  const f = await fixture();
  try {
    assert.equal((await f.app.inject('/api/config')).json().diagnostics, true);
  } finally {
    await f.close();
  }
});

test('forwarded signals are counted per ordered pair and reported to both ends', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    signal(host, guest.identity.id, 3);
    signal(guest, host.identity.id, 2);
    for (let i = 0; i < 3; i++) await guest.wait('signal');
    for (let i = 0; i < 2; i++) await host.wait('signal');
    assert.deepEqual(await diag(host, guest.identity.id), {
      type: 'diag',
      peer: guest.identity.id,
      toPeer: counts(3, 0),
      fromPeer: counts(2, 0),
    });
    assert.deepEqual(await diag(guest, host.identity.id), {
      type: 'diag',
      peer: host.identity.id,
      toPeer: counts(2, 0),
      fromPeer: counts(3, 0),
    });
  } finally {
    await f.close();
  }
});

test('signals to a participant that is not ready are counted as dropped', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    // Authenticated and proven, but not admitted by the host.
    const waiting = await join(f, 'Wartend', false, false);
    signal(host, waiting.identity.id, 2);
    signal(guest, waiting.identity.id);
    await settle();
    assert.equal(waiting.count('signal'), 0);
    assert.deepEqual((await diag(host, waiting.identity.id)).toPeer, counts(0, 2));
    assert.deepEqual((await diag(guest, waiting.identity.id)).toPeer, counts(0, 1));
  } finally {
    await f.close();
  }
});

test('signals to a revoked participant are counted as dropped', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    signal(host, guest.identity.id);
    await guest.wait('signal');
    // The removed guest does not read the server's close frame, so it stays in the room
    // for a while after its revocation.
    guest.socket.pause();
    host.send({
      type: 'admin',
      token: await signAdmin(f.invite, {
        ...f.state,
        room: f.invite.roomId,
        version: 1,
        action: 'remove',
        target: guest.identity.id,
        revoked: [guest.identity.id],
        accessToken: randomSecret(),
        secretHash: await secretHash(randomSecret()),
      }),
    });
    await host.wait('admin');
    signal(host, guest.identity.id, 2);
    assert.deepEqual((await diag(host, guest.identity.id)).toPeer, counts(1, 2));
  } finally {
    await f.close();
  }
});

test('server mode: P2P signals are dropped and counted, never forwarded', async () => {
  const f = await fixture({ sfu: true });
  try {
    const { host, guest } = await pair(f);
    signal(host, guest.identity.id, 2);
    signal(guest, host.identity.id);
    await settle();
    assert.equal(guest.count('signal'), 0);
    assert.equal(host.count('signal'), 0);
    assert.deepEqual(await diag(host, guest.identity.id), {
      type: 'diag',
      peer: guest.identity.id,
      toPeer: counts(0, 2),
      fromPeer: counts(0, 1),
    });
  } finally {
    await f.close();
  }
});

test('unknown peers, oneself and random strings give zeros; malformed requests no answer', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    signal(host, guest.identity.id);
    await guest.wait('signal');
    for (const peer of [crypto.randomUUID(), host.identity.id, 'kein Teilnehmer']) {
      assert.deepEqual(await diag(host, peer), {
        type: 'diag',
        peer,
        toPeer: counts(0, 0),
        fromPeer: counts(0, 0),
      });
      await nextSecond();
    }
    // Not a string or too long: ignored silently, without `protocol` error or disconnect.
    for (const peer of [undefined, 42, { id: guest.identity.id }, 'x'.repeat(65)])
      host.send({ type: 'diag', peer });
    await settle();
    assert.equal(host.count('diag'), 0);
    assert.equal(host.count('error'), 0);
    // A malformed request does not use up the answer of this second.
    assert.deepEqual((await diag(host, guest.identity.id)).toPeer, counts(1, 0));
    assert.equal(host.socket.readyState, WebSocket.OPEN);
  } finally {
    await f.close();
  }
});

test('connections that are not ready get no answer and no error', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    signal(host, guest.identity.id);
    await guest.wait('signal');
    // Proven session key, but not admitted: e.g. in the waiting room.
    const waiting = await join(f, 'Wartend', false, false);
    // Authenticated with the access token only, without proof of a session key.
    const lurker = client(f);
    await lurker.open;
    const id = await createIdentity('Lauscher');
    lurker.send({
      type: 'auth',
      peer: id.id,
      session: id.session,
      accessToken: f.invite.accessToken,
    });
    await lurker.wait('hello');
    for (const c of [waiting, lurker]) {
      c.send({ type: 'diag', peer: host.identity.id });
      c.send({ type: 'diag', peer: guest.identity.id });
    }
    await settle(300);
    for (const c of [waiting, lurker]) {
      assert.equal(c.count('diag'), 0);
      assert.equal(c.count('error'), 0);
      assert.equal(c.socket.readyState, WebSocket.OPEN);
    }
  } finally {
    await f.close();
  }
});

test('at most one answer per second per connection; extra requests are ignored silently', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    for (let i = 0; i < 5; i++) host.send({ type: 'diag', peer: guest.identity.id });
    // Another connection has its own allowance.
    guest.send({ type: 'diag', peer: host.identity.id });
    await settle(300);
    assert.equal(host.count('diag'), 1);
    assert.equal(guest.count('diag'), 1);
    assert.equal(host.count('error'), 0);
    host.messages.length = 0;
    await nextSecond();
    host.send({ type: 'diag', peer: guest.identity.id });
    await host.wait('diag');
    assert.equal(host.socket.readyState, WebSocket.OPEN);
  } finally {
    await f.close();
  }
});

test('a participant learns only the counts of pairs it is part of', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    const third = await join(f, 'Dritte');
    await host.wait('peer');
    signal(host, guest.identity.id, 4);
    signal(guest, host.identity.id, 3);
    for (let i = 0; i < 4; i++) await guest.wait('signal');
    for (let i = 0; i < 3; i++) await host.wait('signal');
    // Whatever it names, the third participant is always one end of the pair.
    assert.deepEqual(await diag(third, host.identity.id), {
      type: 'diag',
      peer: host.identity.id,
      toPeer: counts(0, 0),
      fromPeer: counts(0, 0),
    });
    await nextSecond();
    assert.deepEqual(await diag(third, guest.identity.id), {
      type: 'diag',
      peer: guest.identity.id,
      toPeer: counts(0, 0),
      fromPeer: counts(0, 0),
    });
    // The third participant's own signal shows up only in its own pair.
    signal(third, guest.identity.id);
    await guest.wait('signal');
    assert.deepEqual(await diag(guest, host.identity.id), {
      type: 'diag',
      peer: host.identity.id,
      toPeer: counts(3, 0),
      fromPeer: counts(4, 0),
    });
  } finally {
    await f.close();
  }
});

test('a pair is forgotten when either participant leaves; a returning participant starts at zero', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    signal(host, guest.identity.id, 2);
    signal(guest, host.identity.id, 2);
    for (let i = 0; i < 2; i++) await guest.wait('signal');
    for (let i = 0; i < 2; i++) await host.wait('signal');
    guest.socket.close();
    assert.equal((await host.wait('left')).id, guest.identity.id);
    assert.deepEqual(await diag(host, guest.identity.id), {
      type: 'diag',
      peer: guest.identity.id,
      toPeer: counts(0, 0),
      fromPeer: counts(0, 0),
    });
    // Signals to a participant that has left are not stored under its ID.
    signal(host, guest.identity.id, 5);
    const back = await join(f, 'Gast', false, true, guest.identity);
    assert.equal((await host.wait('peer')).id, guest.identity.id);
    await nextSecond();
    assert.deepEqual((await diag(host, guest.identity.id)).toPeer, counts(0, 0));
    assert.deepEqual((await diag(back, host.identity.id)).fromPeer, counts(0, 0));
    // Healthy pairs leave no log line.
    assert.deepEqual(f.lines, []);
  } finally {
    await f.close();
  }
});

test('signals to IDs not in the room share one counter per sender', async () => {
  const f = await fixture();
  try {
    const { host, guest } = await pair(f);
    const randomIds = Array.from({ length: 200 }, () => crypto.randomUUID());
    for (const to of randomIds) host.send({ type: 'signal', to, token: TOKEN });
    // Also strings that are no peer ID at all.
    for (let i = 0; i < 50; i++)
      host.send({ type: 'signal', to: `x${i}`.repeat(30), token: TOKEN });
    // One dropped signal to a real participant makes the pair worth a log line.
    const waiting = await join(f, 'Wartend', false, false);
    signal(host, waiting.identity.id);
    await settle();
    for (const id of randomIds.slice(0, 3)) {
      assert.deepEqual((await diag(host, id)).toPeer, counts(0, 0));
      await nextSecond();
    }
    host.socket.close();
    await guest.wait('left');
    await settle();
    // Only the pair with the waiting participant is logged; the 250 random targets appear
    // only as the sender's single counter.
    assert.deepEqual(f.lines, [
      {
        message: 'signal pair',
        fields: {
          peer: host.identity.id.slice(0, 8),
          other: waiting.identity.id.slice(0, 8),
          sentForwarded: 0,
          sentDropped: 1,
          receivedForwarded: 0,
          receivedDropped: 0,
          strayDropped: 250,
        },
      },
    ]);
  } finally {
    await f.close();
  }
});

test('the leave log names only counts and shortened peer IDs, and only for pairs that look wrong', async () => {
  const f = await fixture({ defaultLog: true });
  const printed: string[] = [];
  const info = console.info;
  console.info = (...args: unknown[]) => void printed.push(args.map(String).join(' '));
  try {
    const host = await join(f, 'Host', true);
    const healthy = await join(f, 'Gesund');
    const oneWay = await join(f, 'Einseitig');
    await host.wait('peer');
    await host.wait('peer');
    // Healthy: both ways forwarded. One-way: the host's offer arrives, nothing comes back.
    signal(host, healthy.identity.id, 2);
    signal(healthy, host.identity.id, 2);
    signal(host, oneWay.identity.id, 3);
    for (let i = 0; i < 2; i++) await healthy.wait('signal');
    for (let i = 0; i < 2; i++) await host.wait('signal');
    for (let i = 0; i < 3; i++) await oneWay.wait('signal');
    host.socket.close();
    await healthy.wait('left');
    await settle();
    assert.equal(printed.length, 1);
    assert.deepEqual(JSON.parse(printed[0]), {
      level: 'info',
      msg: 'signal pair',
      peer: host.identity.id.slice(0, 8),
      other: oneWay.identity.id.slice(0, 8),
      sentForwarded: 3,
      sentDropped: 0,
      receivedForwarded: 0,
      receivedDropped: 0,
    });
    for (const secret of [
      f.invite.roomId,
      host.identity.id,
      oneWay.identity.id,
      host.identity.name,
      '198.51.100.7',
      '127.0.0.1',
      'candidate',
    ])
      assert.ok(!printed[0].includes(secret), secret);
    // Nothing is logged again when the other end of a forgotten pair leaves.
    oneWay.socket.close();
    await healthy.wait('left');
    await settle();
    assert.equal(printed.length, 1);
  } finally {
    console.info = info;
    await f.close();
  }
});
