import { test } from 'node:test';
import assert from 'node:assert/strict';
import WebSocket from 'ws';
import { buildServer } from '../apps/server/app.ts';
import {
  createHostKeys,
  createIdentity,
  issueAdmission,
  randomSecret,
  secretHash,
  signAdmin,
  signRenewal,
} from '../packages/protocol/crypto.ts';
import type { Invite, PeerIdentity, RoomState } from '../packages/protocol/index.ts';
import {
  RoomStore,
  checkPassword,
  hashPassword,
  hashToken,
  matchesToken,
} from '../apps/server/store.ts';

const origin = 'http://localhost:4310';
const initial: RoomState = { version: 0, locked: false, ended: false, revoked: [] };
async function fixture(password = '') {
  const app = await buildServer({ database: ':memory:', origins: [origin] });
  const keys = await createHostKeys();
  const response = await app.inject({
    method: 'POST',
    url: '/api/rooms',
    headers: { origin },
    payload: { title: 'Test', hostPublic: keys.publicKey, password, durationMinutes: 60 },
  });
  assert.equal(response.statusCode, 201);
  const body = response.json();
  const invite: Invite = {
    roomId: body.room.id,
    secret: randomSecret(),
    accessToken: body.accessToken,
    hostToken: body.hostToken,
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const address = await app.listen({ port: 0, host: '127.0.0.1' });
  return { app, invite, room: body.room, address };
}
function client(address: string, room: string, headers = { origin }) {
  const socket = new WebSocket(`${address.replace('http:', 'ws:')}/api/rooms/${room}/socket`, {
    headers,
  });
  const messages: Record<string, unknown>[] = [];
  const waiting: {
    type: string;
    resolve: (m: any) => void;
    reject: (e: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];
  socket.on('message', (raw) => {
    const m = JSON.parse(raw.toString());
    const i = waiting.findIndex((w) => w.type === m.type);
    if (i >= 0) {
      const w = waiting.splice(i, 1)[0];
      clearTimeout(w.timer);
      w.resolve(m);
    } else messages.push(m);
  });
  socket.on('error', () => {});
  return {
    socket,
    open: new Promise<void>((resolve, reject) => {
      socket.once('open', resolve);
      socket.once('error', reject);
    }),
    send: (m: object) => socket.send(JSON.stringify(m)),
    wait: (type: string) => {
      const i = messages.findIndex((m) => m.type === type);
      if (i >= 0) return Promise.resolve(messages.splice(i, 1)[0] as any);
      return new Promise<any>((resolve, reject) => {
        const w = {
          type,
          resolve,
          reject,
          timer: setTimeout(() => {
            const i = waiting.indexOf(w);
            if (i >= 0) waiting.splice(i, 1);
            reject(new Error(`Timeout waiting for ${type}`));
          }, 4000),
        };
        waiting.push(w);
      });
    },
  };
}
function auth(invite: Invite, peer: PeerIdentity, password = '', host = false) {
  return {
    type: 'auth',
    peer: peer.id,
    session: peer.session,
    accessToken: invite.accessToken,
    password,
    hostToken: host ? invite.hostToken : undefined,
  };
}

test('server serves the actual application, security headers and no room secrets in public config', async () => {
  const f = await fixture();
  try {
    const root = await f.app.inject('/');
    assert.equal(root.statusCode, 200);
    assert.match(root.headers['content-type']!, /text\/html/);
    assert.ok(root.body.includes('id="app"'));
    assert.match(root.headers['content-security-policy']!, /connect-src 'self'/);
    assert.equal(root.headers['referrer-policy'], 'no-referrer');
    const config = await f.app.inject('/api/config');
    assert.ok(!config.body.includes(f.invite.accessToken));
    assert.ok(!config.body.includes(f.invite.secret));
    const denied = await f.app.inject({
      method: 'POST',
      url: '/api/rooms',
      headers: { origin: 'https://evil.example' },
      payload: {},
    });
    assert.equal(denied.statusCode, 403);
    const unknown = await f.app.inject(`/api/rooms/${f.invite.roomId}`);
    assert.equal(unknown.statusCode, 404);
    const known = await f.app.inject({
      url: `/api/rooms/${f.invite.roomId}`,
      headers: { 'x-room-access': f.invite.accessToken },
    });
    assert.equal(known.statusCode, 200);
    assert.ok(!known.body.includes('hostHash'));
  } finally {
    await f.app.close();
  }
});
test('passwords use salted memory-hard hashes and access credentials use constant-time comparisons', async () => {
  const hash = await hashPassword('korrekt');
  assert.notEqual(hash, await hashPassword('korrekt'));
  assert.equal(await checkPassword('korrekt', hash), true);
  assert.equal(await checkPassword('falsch', hash), false);
  const token = randomSecret();
  assert.equal(matchesToken(token, hashToken(token)), true);
  assert.equal(matchesToken(randomSecret(), hashToken(token)), false);
});
test('wrong conference passwords are rejected before admission', async () => {
  const f = await fixture('richtig');
  try {
    const peer = await createIdentity('Guest');
    const bad = client(f.address, f.invite.roomId);
    await bad.open;
    bad.send(auth(f.invite, peer, 'falsch'));
    assert.equal((await bad.wait('error')).code, 'auth');
    bad.socket.terminate();
    const good = client(f.address, f.invite.roomId);
    await good.open;
    good.send(auth(f.invite, peer, 'richtig'));
    assert.equal((await good.wait('hello')).type, 'hello');
    good.socket.terminate();
  } finally {
    await f.app.close();
  }
});
test('31st participant is rejected; pending unauthenticated-by-host guests count toward capacity', async () => {
  const f = await fixture();
  const clients = [];
  try {
    for (let i = 0; i < 30; i++) {
      const p = await createIdentity(`Guest ${i}`);
      const c = client(f.address, f.invite.roomId);
      clients.push(c);
      await c.open;
      c.send(auth(f.invite, p, '', i === 0));
      await c.wait('hello');
    }
    const extra = client(f.address, f.invite.roomId);
    clients.push(extra);
    await extra.open;
    extra.send(auth(f.invite, await createIdentity('Extra')));
    assert.equal((await extra.wait('error')).code, 'full');
  } finally {
    clients.forEach((c) => c.socket.terminate());
    await f.app.close();
  }
});
test('guest cannot replay a host certificate or invoke administrator commands', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = client(f.address, f.invite.roomId);
    sockets.push(h);
    await h.open;
    h.send(auth(f.invite, host, '', true));
    await h.wait('hello');
    const cert = await issueAdmission(
      f.invite,
      { peer: host.id, session: host.session, name: host.name, key: host.publicKey },
      'host',
      initial,
      f.room.expiresAt,
    );
    h.send({ type: 'ready', certificate: cert });
    const guest = await createIdentity('Guest');
    const g = client(f.address, f.invite.roomId);
    sockets.push(g);
    await g.open;
    g.send(auth(f.invite, guest));
    await g.wait('hello');
    g.send({ type: 'ready', certificate: cert });
    assert.equal((await g.wait('error')).code, 'auth');
    const info = await f.app.inject({
      url: `/api/rooms/${f.invite.roomId}`,
      headers: { 'x-room-access': f.invite.accessToken },
    });
    assert.equal(info.json().locked, false);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('signed lock denies new admissions but allows proof-of-possession reconnects', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = client(f.address, f.invite.roomId);
    sockets.push(h);
    await h.open;
    h.send(auth(f.invite, host, '', true));
    await h.wait('hello');
    h.send({
      type: 'ready',
      certificate: await issueAdmission(
        f.invite,
        { peer: host.id, session: host.session, name: host.name, key: host.publicKey },
        'host',
        initial,
        f.room.expiresAt,
      ),
    });
    const guest = await createIdentity('Returning guest');
    const certificate = await issueAdmission(
      f.invite,
      { peer: guest.id, session: guest.session, name: guest.name, key: guest.publicKey },
      'guest',
      initial,
      f.room.expiresAt,
    );
    const command = {
      ...initial,
      version: 1,
      room: f.invite.roomId,
      action: 'lock' as const,
      locked: true,
    };
    h.send({ type: 'admin', token: await signAdmin(f.invite, command) });
    await h.wait('admin');
    const newcomer = client(f.address, f.invite.roomId);
    sockets.push(newcomer);
    await newcomer.open;
    newcomer.send(auth(f.invite, await createIdentity('New')));
    assert.equal((await newcomer.wait('error')).code, 'locked');
    const returning = client(f.address, f.invite.roomId);
    sockets.push(returning);
    await returning.open;
    returning.send({
      ...auth(f.invite, guest),
      certificate,
      resume: await signRenewal(guest, f.invite.roomId),
    });
    await returning.wait('hello');
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('ended and expired rooms cannot be retrieved; STUN-only configuration rejects TURN', async () => {
  await assert.rejects(
    buildServer({ database: ':memory:', iceServers: [{ urls: 'turn:relay.example:3478' }] }),
  );
  const store = new RoomStore(':memory:');
  try {
    store.create({
      id: crypto.randomUUID(),
      title: 'Expired',
      expiresAt: Date.now() - 1,
      hostPublic: (await createHostKeys()).publicKey,
      hostHash: hashToken(randomSecret()),
      accessHash: hashToken(randomSecret()),
      passwordHash: null,
      state: initial,
    });
    assert.equal(store.count(), 0);
    store.cleanup();
  } finally {
    store.close();
  }
  const f = await fixture();
  const h = client(f.address, f.invite.roomId);
  try {
    const identity = await createIdentity('Host');
    await h.open;
    h.send(auth(f.invite, identity, '', true));
    await h.wait('hello');
    h.send({
      type: 'ready',
      certificate: await issueAdmission(
        f.invite,
        {
          peer: identity.id,
          session: identity.session,
          name: identity.name,
          key: identity.publicKey,
        },
        'host',
        initial,
        f.room.expiresAt,
      ),
    });
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, {
        ...initial,
        room: f.invite.roomId,
        version: 1,
        action: 'end',
        ended: true,
      }),
    });
    await h.wait('admin');
    assert.equal(
      (
        await f.app.inject({
          url: `/api/rooms/${f.invite.roomId}`,
          headers: { 'x-room-access': f.invite.accessToken },
        })
      ).statusCode,
      404,
    );
  } finally {
    h.socket.terminate();
    await f.app.close();
  }
});
test('invitation rotation rejects stale host recovery credentials and returns full current host state', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const identity = await createIdentity('Host');
    const h = client(f.address, f.invite.roomId);
    sockets.push(h);
    await h.open;
    h.send(auth(f.invite, identity, '', true));
    await h.wait('hello');
    h.send({
      type: 'ready',
      certificate: await issueAdmission(
        f.invite,
        {
          peer: identity.id,
          session: identity.session,
          name: identity.name,
          key: identity.publicKey,
        },
        'host',
        initial,
        f.room.expiresAt,
      ),
    });
    const newAccess = randomSecret();
    const removed = crypto.randomUUID();
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, {
        ...initial,
        room: f.invite.roomId,
        version: 1,
        action: 'remove',
        target: removed,
        revoked: [removed],
        accessToken: newAccess,
        secretHash: await secretHash(randomSecret()),
      }),
    });
    await h.wait('admin');
    const closed = new Promise((resolve) => h.socket.once('close', resolve));
    h.socket.terminate();
    await closed;
    const oldGet = await f.app.inject({
      url: `/api/rooms/${f.invite.roomId}`,
      headers: { 'x-room-access': f.invite.accessToken, 'x-host-access': f.invite.hostToken! },
    });
    assert.equal(oldGet.statusCode, 404);
    const stale = client(f.address, f.invite.roomId);
    sockets.push(stale);
    await stale.open;
    stale.send(auth(f.invite, await createIdentity('Old host'), '', true));
    assert.equal((await stale.wait('error')).code, 'auth');
    const current = await f.app.inject({
      url: `/api/rooms/${f.invite.roomId}`,
      headers: { 'x-room-access': newAccess, 'x-host-access': f.invite.hostToken! },
    });
    assert.equal(current.statusCode, 200);
    assert.deepEqual(current.json().state.revoked, [removed]);
    assert.equal(current.json().state.version, 1);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
