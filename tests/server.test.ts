import { test } from 'node:test';
import assert from 'node:assert/strict';
import WebSocket from 'ws';
import { DatabaseSync } from 'node:sqlite';
import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { decodeJwt } from 'jose';
import { buildServer } from '../apps/server/app.ts';
import {
  createHostKeys,
  createIdentity,
  invitationProof,
  issueAdmission,
  randomSecret,
  secretHash,
  signAdmin,
  signMute,
  signPossession,
  signRenewal,
  signRoomState,
  verifyRoomState,
} from '../packages/protocol/crypto.ts';
import type { AdminCommand, Invite, PeerIdentity, RoomState } from '../packages/protocol/index.ts';
import {
  RoomStore,
  checkPassword,
  hashPassword,
  hashToken,
  matchesToken,
} from '../apps/server/store.ts';

const origin = 'http://localhost:4310';
const initial: RoomState = { version: 0, locked: false, ended: false, revoked: [] };
async function fixture(password = '', database = ':memory:') {
  const app = await buildServer({ database, origins: [origin] });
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
  const raw: string[] = [];
  let reason = '';
  let challenge = '';
  let proven = false;
  const closed = new Promise<number>((resolve) =>
    socket.once('close', (code, why) => {
      reason = why.toString();
      resolve(code);
    }),
  );
  const waiting: {
    type: string;
    resolve: (m: any) => void;
    reject: (e: Error) => void;
    timer: ReturnType<typeof setTimeout>;
  }[] = [];
  socket.on('message', (data) => {
    raw.push(data.toString());
    const m = JSON.parse(data.toString());
    if (m.type === 'hello') challenge = m.challenge;
    const i = waiting.findIndex((w) => w.type === m.type);
    if (i >= 0) {
      const w = waiting.splice(i, 1)[0];
      clearTimeout(w.timer);
      w.resolve(m);
    } else messages.push(m);
  });
  socket.on('error', () => {});
  const send = (m: object) => socket.send(JSON.stringify(m));
  // Like the web client after `hello`: sign this connection's challenge with the session key.
  const prove = async (identity: PeerIdentity) => {
    if (proven) return;
    proven = true;
    send({ type: 'possession', proof: await signPossession(identity, room, challenge) });
  };
  return {
    socket,
    raw,
    closed,
    reason: () => reason,
    challenge: () => challenge,
    open: new Promise<void>((resolve, reject) => {
      socket.once('open', resolve);
      socket.once('error', reject);
    }),
    send,
    prove,
    ready: async (identity: PeerIdentity, certificate: string) => {
      await prove(identity);
      send({ type: 'ready', certificate });
    },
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
    // The connection test page is public, with and without a trailing slash.
    for (const url of ['/test', '/test/']) {
      const page = await f.app.inject(url);
      assert.equal(page.statusCode, 200, url);
      assert.ok(page.body.includes('id="app"'), url);
    }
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
test('31st participant is rejected once the host and 29 admitted guests take every seat', async () => {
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
      await c.ready(
        p,
        await issueAdmission(
          f.invite,
          { peer: p.id, session: p.session, name: p.name, key: p.publicKey },
          i === 0 ? 'host' : 'guest',
          initial,
          f.room.expiresAt,
        ),
      );
      if (i) await clients[0].wait('peer');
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
    await h.ready(host, cert);
    const guest = await createIdentity('Guest');
    const g = client(f.address, f.invite.roomId);
    sockets.push(g);
    await g.open;
    g.send(auth(f.invite, guest));
    await g.wait('hello');
    await g.ready(guest, cert);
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
    await h.ready(
      host,
      await issueAdmission(
        f.invite,
        { peer: host.id, session: host.session, name: host.name, key: host.publicKey },
        'host',
        initial,
        f.room.expiresAt,
      ),
    );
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
    await h.ready(
      identity,
      await issueAdmission(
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
    );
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
    await h.ready(
      identity,
      await issueAdmission(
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
    );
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
type Fixture = Awaited<ReturnType<typeof fixture>>;
async function connect(
  f: Fixture,
  sockets: ReturnType<typeof client>[],
  identity: PeerIdentity,
  extra: object = {},
  host = false,
) {
  const c = client(f.address, f.invite.roomId);
  sockets.push(c);
  await c.open;
  c.send({ ...auth(f.invite, identity, '', host), ...extra });
  return c;
}
function admission(f: Fixture, identity: PeerIdentity, role: 'host' | 'guest') {
  return issueAdmission(
    f.invite,
    { peer: identity.id, session: identity.session, name: identity.name, key: identity.publicKey },
    role,
    initial,
    f.room.expiresAt,
  );
}
const types = (c: ReturnType<typeof client>) => c.raw.map((m) => JSON.parse(m).type);
// The close code, or -1 if the socket is still open after the wait.
const closedWithin = (c: ReturnType<typeof client>, ms = 4000) =>
  Promise.race([
    c.closed,
    new Promise<number>((resolve) => setTimeout(() => resolve(-1), ms).unref()),
  ]);
test('a proven reconnect replaces a half-open socket; unproven duplicates are asked to retry', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const hostCertificate = await admission(f, host, 'host');
    const h1 = await connect(f, sockets, host, {}, true);
    await h1.wait('hello');
    await h1.ready(host, hostCertificate);
    const guest = await createIdentity('Guest');
    const guestCertificate = await admission(f, guest, 'guest');
    const g1 = await connect(f, sockets, guest);
    await g1.wait('hello');
    await g1.ready(guest, guestCertificate);
    await h1.wait('peer');
    // g1 stays open on the server, as after a network drop the heartbeat has not noticed yet.
    const unproven = await connect(f, sockets, guest);
    assert.equal((await unproven.wait('error')).code, 'busy');
    assert.equal(await unproven.closed, 1013);
    const proven = await connect(f, sockets, guest, {
      certificate: guestCertificate,
      resume: await signRenewal(guest, f.invite.roomId),
    });
    await proven.wait('hello');
    await g1.closed;
    await proven.ready(guest, guestCertificate);
    await h1.wait('peer');
    assert.ok(!types(h1).includes('left'));
    // The host link in a second window waits; a proven host reconnect takes over.
    const otherWindow = await connect(f, sockets, await createIdentity('Host 2'), {}, true);
    assert.equal((await otherWindow.wait('error')).code, 'host-busy');
    assert.equal(await otherWindow.closed, 1013);
    const h2 = await connect(
      f,
      sockets,
      host,
      { certificate: hostCertificate, resume: await signRenewal(host, f.invite.roomId) },
      true,
    );
    await h2.wait('hello');
    await h1.closed;
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('a removal reaches only admitted participants; other sockets must authenticate again', async () => {
  // The password makes every guest authentication wait for scrypt, which widens the
  // window in which a removal can overtake an authentication still in progress.
  const password = { password: 'geheim' };
  const f = await fixture('geheim');
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    await h.ready(host, await admission(f, host, 'host'));
    const stays = await createIdentity('Stays');
    const s = await connect(f, sockets, stays, password);
    await s.wait('hello');
    await s.ready(stays, await admission(f, stays, 'guest'));
    await h.wait('peer');
    const removed = await createIdentity('Removed');
    const r = await connect(f, sockets, removed, password);
    await r.wait('hello');
    await r.ready(removed, await admission(f, removed, 'guest'));
    await h.wait('peer');
    // Admitted by the host a moment ago; its `ready` has not arrived yet.
    const admitted = await createIdentity('Just admitted');
    const a = await connect(f, sockets, admitted, password);
    await a.wait('hello');
    // Like the web client, it proves its session key before asking for admission.
    await a.prove(admitted);
    a.send({ type: 'admit', proof: await invitationProof(f.invite, admitted) });
    await h.wait('admit');
    h.send({
      type: 'certificate',
      to: admitted.id,
      certificate: await admission(f, admitted, 'guest'),
    });
    await a.wait('certificate');
    // Back after a network drop with proof of its session key; not `ready` yet.
    const returning = await createIdentity('Returning');
    const back = await connect(f, sockets, returning, {
      ...password,
      certificate: await admission(f, returning, 'guest'),
      resume: await signRenewal(returning, f.invite.roomId),
    });
    await back.wait('hello');
    // Authenticated with the access token, but never admitted by the host.
    const lurker = await connect(f, sockets, await createIdentity('Lurker'), password);
    await lurker.wait('hello');
    // Still authenticating with the old token while the removal arrives.
    const racing = await connect(f, sockets, await createIdentity('Racing'), password);
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, {
        ...initial,
        room: f.invite.roomId,
        version: 1,
        action: 'remove',
        target: removed.id,
        revoked: [removed.id],
        accessToken: randomSecret(),
        secretHash: await secretHash(randomSecret()),
      }),
    });
    await h.wait('admin');
    for (const c of [s, a, back]) await c.wait('admin');
    assert.equal((await r.wait('error')).code, 'removed');
    assert.equal(await r.closed, 1008);
    assert.equal(await lurker.closed, 1013);
    assert.ok(!types(r).includes('admin'));
    assert.ok(!types(lurker).includes('admin'));
    // Whichever finished first, no socket that used the old token stays connected.
    const racingClosed = await Promise.race([
      racing.closed,
      new Promise<number>((resolve) => setTimeout(() => resolve(-1), 4000)),
    ]);
    assert.ok([1008, 1013].includes(racingClosed), `racing socket close code ${racingClosed}`);
    assert.ok(!types(racing).includes('admin'));
    for (const c of [s, a, back]) assert.equal(c.socket.readyState, WebSocket.OPEN);
    const late = await connect(f, sockets, await createIdentity('Late'), password);
    assert.equal((await late.wait('error')).code, 'auth');
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('a copied certificate admits no connection that cannot sign its challenge with the session key', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    await h.ready(host, await admission(f, host, 'host'));
    const stays = await createIdentity('Stays');
    const s = await connect(f, sockets, stays);
    await s.wait('hello');
    await s.ready(stays, await admission(f, stays, 'guest'));
    await h.wait('peer');
    // An admitted guest; its certificate reaches everybody in the room.
    const victim = await createIdentity('Victim');
    const victimCertificate = await admission(f, victim, 'guest');
    const v = await connect(f, sockets, victim);
    await v.wait('hello');
    await v.ready(victim, victimCertificate);
    await h.wait('peer');
    // The host's own `peer` may arrive first if its `ready` was handled after `s` joined.
    let announced = await s.wait('peer');
    while (announced.id !== victim.id) announced = await s.wait('peer');
    const copied = announced.certificate;
    assert.equal(copied, victimCertificate);
    const victimProof = await signPossession(victim, f.invite.roomId, v.challenge());
    // Its connection drops. Someone else with the link takes over its IDs.
    v.socket.terminate();
    await h.wait('left');
    const rejected = async (c: ReturnType<typeof client>, code: string) => {
      assert.equal((await c.wait('error')).code, code);
      assert.equal(await c.closed, 1008);
      await h.wait('left');
    };
    // Without any proof, as from a page that predates the check: asked to reload.
    const old = await connect(f, sockets, victim);
    await old.wait('hello');
    old.send({ type: 'ready', certificate: copied });
    await rejected(old, 'outdated');
    // The victim's proof for its former connection does not fit a new connection.
    const replay = await connect(f, sockets, victim);
    await replay.wait('hello');
    assert.notEqual(replay.challenge(), v.challenge());
    replay.send({ type: 'possession', proof: victimProof });
    await rejected(replay, 'auth');
    // A valid proof with another key under the victim's IDs does not fit the certificate.
    const attacker = await createIdentity('Attacker');
    const impostor = { ...attacker, id: victim.id, session: victim.session };
    const i = await connect(f, sockets, impostor);
    await i.wait('hello');
    await i.ready(impostor, copied);
    await rejected(i, 'auth');
    // An admission request that copies the victim's key: the host recognises session and
    // key and certifies them again, as for a returning guest. The server still does not
    // count this connection as admitted, so it never sees the rotated access token.
    const j = await connect(f, sockets, impostor);
    await j.wait('hello');
    await j.prove(impostor);
    j.send({ type: 'admit', proof: await invitationProof(f.invite, victim) });
    assert.equal((await h.wait('admit')).from, victim.id);
    h.send({
      type: 'certificate',
      to: victim.id,
      certificate: await admission(f, victim, 'guest'),
    });
    await j.wait('certificate');
    const newAccess = randomSecret();
    const target = crypto.randomUUID();
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, {
        ...initial,
        room: f.invite.roomId,
        version: 1,
        action: 'remove',
        target,
        revoked: [target],
        accessToken: newAccess,
        secretHash: await secretHash(randomSecret()),
      }),
    });
    await h.wait('admin');
    await s.wait('admin');
    const closed = await Promise.race([
      j.closed,
      new Promise<number>((resolve) => setTimeout(() => resolve(-1), 4000)),
    ]);
    assert.equal(closed, 1013);
    await h.wait('left');
    assert.ok(!types(j).includes('admin'));
    assert.equal(types(h).filter((t) => t === 'peer').length, 2);
    // The real victim returns with the current link and its session key and is admitted.
    const back = await connect(f, sockets, victim, {
      accessToken: newAccess,
      certificate: victimCertificate,
      resume: await signRenewal(victim, f.invite.roomId),
    });
    await back.wait('hello');
    await back.ready(victim, victimCertificate);
    assert.equal((await h.wait('peer')).id, victim.id);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
const hostInfo = async (f: Fixture, accessToken = f.invite.accessToken, host = true) =>
  (
    await f.app.inject({
      url: `/api/rooms/${f.invite.roomId}`,
      headers: {
        'x-room-access': accessToken,
        ...(host ? { 'x-host-access': f.invite.hostToken! } : {}),
      },
    })
  ).json();
const errors = (c: ReturnType<typeof client>) =>
  c.raw
    .map((m) => JSON.parse(m))
    .filter((m) => m.type === 'error')
    .map((m) => m.code);
test('the server keeps only the host-signed room state and gives it only to the host link', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    await h.ready(host, await admission(f, host, 'host'));
    const room = f.invite.roomId;
    const waiting: AdminCommand = {
      ...initial,
      room,
      version: 1,
      action: 'waiting-room',
      waitingRoom: true,
    };
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, waiting),
      state: await signRoomState(f.invite, waiting),
    });
    await h.wait('admin');
    let info = await hostInfo(f);
    assert.equal(info.state.waitingRoom, true);
    assert.equal(
      (await verifyRoomState(info.stateToken, f.invite.hostPublic, room)).waitingRoom,
      true,
    );
    const guestView = await hostInfo(f, f.invite.accessToken, false);
    assert.equal(guestView.state, undefined);
    assert.equal(guestView.stateToken, undefined);

    // A signed state that differs from the command, or is signed by another key, is refused.
    const chat: AdminCommand = { ...waiting, version: 2, action: 'chat', chat: 'host' };
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, chat),
      state: await signRoomState(f.invite, { ...chat, chat: 'all' }),
    });
    assert.equal((await h.wait('error')).code, 'protocol');
    const other = await createHostKeys();
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, chat),
      state: await signRoomState({ ...f.invite, hostPrivate: other.privateKey }, chat),
    });
    assert.equal((await h.wait('error')).code, 'protocol');
    h.send({ type: 'admin', token: await signAdmin(f.invite, chat), state: 42 });
    assert.equal((await h.wait('error')).code, 'protocol');
    info = await hostInfo(f);
    assert.equal(info.state.version, 1);
    assert.equal(info.state.chat, undefined);
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, chat),
      state: await signRoomState(f.invite, chat),
    });
    await h.wait('admin');
    assert.equal((await hostInfo(f)).state.chat, 'host');

    // The signed state of a removal never contains the readable new access token.
    const target = crypto.randomUUID();
    const accessToken = randomSecret();
    const removal: AdminCommand = {
      ...chat,
      version: 3,
      action: 'remove',
      target,
      revoked: [target],
      accessToken,
      secretHash: await secretHash(randomSecret()),
    };
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, removal),
      state: await signRoomState(f.invite, removal),
    });
    await h.wait('admin');
    info = await hostInfo(f, accessToken);
    assert.equal(info.state.version, 3);
    assert.ok(!JSON.stringify(decodeJwt(info.stateToken)).includes(accessToken));
    assert.ok(!JSON.stringify(info.state).includes(accessToken));

    // An older host release sends no signed state: its command applies, and no signed
    // state of an earlier version is handed out any more.
    const lock: AdminCommand = {
      version: 4,
      locked: true,
      ended: false,
      revoked: [target],
      room,
      action: 'lock',
    };
    h.send({ type: 'admin', token: await signAdmin(f.invite, lock) });
    await h.wait('admin');
    info = await hostInfo(f, accessToken);
    assert.equal(info.state.version, 4);
    assert.equal(info.state.locked, true);
    assert.equal(info.stateToken, undefined);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
const signed = async (f: Fixture, command: AdminCommand) => ({
  token: await signAdmin(f.invite, command),
  state: await signRoomState(f.invite, command),
});
test('a host that was offline hands over the missed commands, rotations included, when it returns', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h1 = await connect(f, sockets, host, {}, true);
    assert.equal((await h1.wait('hello')).version, 0);
    await h1.ready(host, await admission(f, host, 'host'));
    const stays = await createIdentity('Stays');
    const s = await connect(f, sockets, stays);
    await s.wait('hello');
    await s.ready(stays, await admission(f, stays, 'guest'));
    await h1.wait('peer');
    const removed = await createIdentity('Removed');
    const r = await connect(f, sockets, removed);
    await r.wait('hello');
    await r.ready(removed, await admission(f, removed, 'guest'));
    await h1.wait('peer');
    const lurker = await connect(f, sockets, await createIdentity('Lurker'));
    await lurker.wait('hello');

    // The host's signaling connection drops. Meanwhile it removes a participant, which
    // rotates the access token in its link, and locks the room.
    h1.socket.terminate();
    await s.wait('left');
    const room = f.invite.roomId;
    const oldToken = f.invite.accessToken;
    const removal: AdminCommand = {
      ...initial,
      room,
      version: 1,
      action: 'remove',
      target: removed.id,
      revoked: [removed.id],
      accessToken: randomSecret(),
      secretHash: await secretHash(randomSecret()),
    };
    const lock: AdminCommand = { ...removal, version: 2, action: 'lock', locked: true };
    delete lock.target;
    delete lock.accessToken;
    delete lock.secretHash;
    f.invite.accessToken = removal.accessToken!;
    // The server, still at version 0, does not know the new token yet.
    const early = await connect(f, sockets, host, {}, true);
    assert.equal((await early.wait('error')).code, 'auth');
    const missed = [await signed(f, removal), await signed(f, lock)];
    // Nor does it take them from a link that cannot show the token the server holds.
    const unanchored = await connect(f, sockets, host, { admin: missed }, true);
    assert.equal((await unanchored.wait('error')).code, 'auth');
    assert.equal((await hostInfo(f, oldToken)).state.version, 0);
    // The host names the token from before its first missed command.
    const h2 = await connect(f, sockets, host, { admin: missed, accessBase: oldToken }, true);
    assert.equal((await h2.wait('hello')).version, 2);
    // Passed on with the usual rules: the new token only to admitted participants.
    assert.equal((await r.wait('error')).code, 'removed');
    assert.equal(await lurker.closed, 1013);
    assert.ok(!types(r).includes('admin'));
    assert.ok(!types(lurker).includes('admin'));
    await s.wait('admin');
    await s.wait('admin');
    const info = await hostInfo(f);
    assert.equal(info.state.version, 2);
    assert.equal(info.state.locked, true);
    assert.deepEqual(info.state.revoked, [removed.id]);
    assert.equal((await verifyRoomState(info.stateToken, f.invite.hostPublic, room)).locked, true);
    const stale = await connect(f, sockets, await createIdentity('Stale'), {
      accessToken: oldToken,
    });
    assert.equal((await stale.wait('error')).code, 'auth');

    // Handed over twice: the server keeps its state and passes nothing on again.
    h2.send({ type: 'admin', ...missed[1] });
    assert.equal((await h2.wait('error')).code, 'protocol');
    h2.socket.terminate();
    await s.wait('left');
    const h3 = await connect(f, sockets, host, { admin: missed }, true);
    assert.equal((await h3.wait('hello')).version, 2);
    await h3.ready(host, await admission(f, host, 'host'));
    await s.wait('peer');
    assert.equal(types(s).filter((t) => t === 'admin').length, 2);

    // A host link from before the removal holds the host key, but not the current token:
    // a removal it signs itself, with a token of its own choice, does not get it back in.
    const takeover: AdminCommand = {
      ...lock,
      version: 3,
      action: 'remove',
      target: stays.id,
      revoked: [removed.id, stays.id],
      accessToken: randomSecret(),
      secretHash: await secretHash(randomSecret()),
    };
    const outdated = await connect(
      f,
      sockets,
      await createIdentity('Outdated host link'),
      {
        accessToken: takeover.accessToken,
        accessBase: oldToken,
        admin: [await signed(f, takeover)],
      },
      true,
    );
    assert.equal((await outdated.wait('error')).code, 'auth');
    assert.equal((await hostInfo(f)).state.version, 2);
    assert.equal(s.socket.readyState, WebSocket.OPEN);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('a link renewal (`rotate`) made while the host was offline is handed over like a removal', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h1 = await connect(f, sockets, host, {}, true);
    await h1.wait('hello');
    await h1.ready(host, await admission(f, host, 'host'));
    const stays = await createIdentity('Stays');
    const s = await connect(f, sockets, stays);
    await s.wait('hello');
    await s.ready(stays, await admission(f, stays, 'guest'));
    await h1.wait('peer');
    const waiting = await connect(f, sockets, await createIdentity('Waiting'));
    await waiting.wait('hello');
    h1.socket.terminate();
    await s.wait('left');
    const oldToken = f.invite.accessToken;
    const renewal: AdminCommand = {
      ...initial,
      room: f.invite.roomId,
      version: 1,
      action: 'rotate',
      accessToken: randomSecret(),
      secretHash: await secretHash(randomSecret()),
    };
    f.invite.accessToken = renewal.accessToken!;
    const missed = [await signed(f, renewal)];
    // Without the token the server holds, nothing is taken over.
    const unanchored = await connect(f, sockets, host, { admin: missed }, true);
    assert.equal((await unanchored.wait('error')).code, 'auth');
    assert.equal((await hostInfo(f, oldToken)).state.version, 0);
    const h2 = await connect(f, sockets, host, { admin: missed, accessBase: oldToken }, true);
    assert.equal((await h2.wait('hello')).version, 1);
    // The usual rules: the new token only to admitted participants, the rest must sign in again.
    await s.wait('admin');
    assert.equal(await closedWithin(waiting), 1013);
    assert.ok(!types(waiting).includes('admin'));
    assert.deepEqual((await hostInfo(f)).state.revoked, []);
    const stale = await connect(f, sockets, await createIdentity('Stale'), {
      accessToken: oldToken,
    });
    assert.equal((await stale.wait('error')).code, 'auth');
    // Handed over again, it is skipped: the renewal is in the server's token check.
    h2.socket.terminate();
    await s.wait('left');
    const h3 = await connect(f, sockets, host, { admin: missed }, true);
    assert.equal((await h3.wait('hello')).version, 1);
    // A host link from before the renewal cannot renew the link to a token of its choice.
    const takeover: AdminCommand = { ...renewal, version: 2, accessToken: randomSecret() };
    const outdated = await connect(
      f,
      sockets,
      await createIdentity('Outdated host link'),
      {
        accessToken: takeover.accessToken,
        accessBase: oldToken,
        admin: [await signed(f, takeover)],
      },
      true,
    );
    assert.equal((await outdated.wait('error')).code, 'auth');
    assert.equal((await hostInfo(f)).state.version, 1);
    assert.equal(s.socket.readyState, WebSocket.OPEN);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('commands handed over late or twice cannot readmit anyone or turn back a newer state', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h1 = await connect(f, sockets, host, {}, true);
    await h1.wait('hello');
    const room = f.invite.roomId;
    const target = crypto.randomUUID();
    const removal: AdminCommand = {
      ...initial,
      room,
      version: 1,
      action: 'remove',
      target,
      revoked: [target],
      accessToken: randomSecret(),
      secretHash: await secretHash(randomSecret()),
    };
    h1.send({ type: 'admin', ...(await signed(f, removal)) });
    await h1.wait('admin');
    f.invite.accessToken = removal.accessToken!;
    // Sees when the server has noticed that a host connection dropped.
    const watcher = await createIdentity('Watcher');
    const w = await connect(f, sockets, watcher);
    await w.wait('hello');
    await w.ready(watcher, await admission(f, watcher, 'guest'));
    // Signed from a state before the removal, for example in another tab of the host link.
    const forgetful: AdminCommand = { ...initial, room, version: 2, action: 'lock', locked: true };
    h1.send({ type: 'admin', ...(await signed(f, forgetful)) });
    assert.equal((await h1.wait('error')).code, 'protocol');
    h1.socket.terminate();
    await w.wait('left');
    const h2 = await connect(f, sockets, host, { admin: [await signed(f, forgetful)] }, true);
    assert.equal((await h2.wait('hello')).version, 1);
    let info = await hostInfo(f);
    assert.deepEqual(info.state.revoked, [target]);
    assert.equal(info.state.locked, false);

    // Another command of a version the server already has ends the catch-up: the next
    // one is not applied either, although its version would fit.
    const lock: AdminCommand = { ...forgetful, revoked: [target] };
    h2.send({ type: 'admin', ...(await signed(f, lock)) });
    await h2.wait('admin');
    const fork: AdminCommand = { ...lock, action: 'chat', locked: false, chat: 'host' };
    const next: AdminCommand = { ...fork, version: 3, action: 'whiteboard', whiteboard: 'off' };
    h2.socket.terminate();
    await w.wait('left');
    const h3 = await connect(
      f,
      sockets,
      host,
      { admin: [await signed(f, fork), await signed(f, next)] },
      true,
    );
    assert.equal((await h3.wait('hello')).version, 2);
    info = await hostInfo(f);
    assert.equal(info.state.locked, true);
    assert.equal(info.state.chat, undefined);
    assert.equal(info.state.whiteboard, undefined);

    // Invalid or foreign handovers change nothing; without the host token none is read.
    const other = await createHostKeys();
    const foreign = { ...f.invite, hostPrivate: other.privateKey };
    const unlock: AdminCommand = { ...lock, version: 3, action: 'unlock', locked: false };
    h3.socket.terminate();
    await w.wait('left');
    const h4 = await connect(
      f,
      sockets,
      host,
      {
        admin: [
          { token: await signAdmin(foreign, unlock), state: await signRoomState(foreign, unlock) },
        ],
      },
      true,
    );
    assert.equal((await h4.wait('hello')).version, 2);
    const guest = await connect(f, sockets, await createIdentity('Guest'), {
      admin: [await signed(f, unlock)],
    });
    assert.equal((await guest.wait('error')).code, 'locked');
    assert.equal((await hostInfo(f)).state.locked, true);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('after a server restart a returning host hands over what it missed, an end included', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'vidconfer-catch-up-'));
  const database = join(dir, 'rooms.sqlite');
  let f = await fixture('', database);
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    h.socket.terminate();
    await f.app.close();
    const app = await buildServer({ database, origins: [origin] });
    f = { ...f, app, address: await app.listen({ port: 0, host: '127.0.0.1' }) };
    const guest = await createIdentity('Guest');
    const g = await connect(f, sockets, guest);
    await g.wait('hello');
    await g.ready(guest, await admission(f, guest, 'guest'));
    // Meanwhile the host locked the room and ended it. Its tab has left the room and
    // hands both over with a short connection of its own.
    const room = f.invite.roomId;
    const lock: AdminCommand = { ...initial, room, version: 1, action: 'lock', locked: true };
    const end: AdminCommand = { ...lock, version: 2, action: 'end', ended: true };
    const handover = await connect(
      f,
      sockets,
      await createIdentity('Host tab'),
      { admin: [await signed(f, lock), await signed(f, end)] },
      true,
    );
    assert.equal((await handover.wait('error')).code, 'expired');
    assert.equal(await g.closed, 1000);
    assert.equal(types(g).filter((t) => t === 'admin').length, 2);
    const gone = await f.app.inject({
      url: `/api/rooms/${room}`,
      headers: { 'x-room-access': f.invite.accessToken, 'x-host-access': f.invite.hostToken! },
    });
    assert.equal(gone.statusCode, 404);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
    await rm(dir, { recursive: true, force: true });
  }
});
test('waiting-room notices and denials pass only from the host socket to guests it has not admitted', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    await h.ready(host, await admission(f, host, 'host'));
    const admitted = await createIdentity('Admitted');
    const g = await connect(f, sockets, admitted);
    await g.wait('hello');
    await g.ready(admitted, await admission(f, admitted, 'guest'));
    await h.wait('peer');
    const knocking = await createIdentity('Waiting');
    const w = await connect(f, sockets, knocking);
    await w.wait('hello');

    // Guests can neither deny others nor send them a waiting notice.
    g.send({ type: 'deny', to: knocking.id });
    assert.equal((await g.wait('error')).code, 'protocol');
    g.send({ type: 'waiting', to: knocking.id });
    assert.equal((await g.wait('error')).code, 'protocol');
    w.send({ type: 'deny', to: admitted.id });
    assert.equal((await w.wait('error')).code, 'protocol');

    h.send({ type: 'waiting', to: knocking.id });
    await w.wait('waiting');
    // An admitted guest is removed only by a signed removal, never by a denial.
    h.send({ type: 'deny', to: admitted.id });
    h.send({ type: 'waiting', to: admitted.id });
    h.send({ type: 'deny', to: host.id });
    h.send({ type: 'deny', to: knocking.id });
    assert.equal((await w.wait('error')).code, 'denied');
    assert.equal(await w.closed, 1008);
    assert.equal(w.reason(), 'denied');
    assert.equal(g.socket.readyState, WebSocket.OPEN);
    assert.equal(h.socket.readyState, WebSocket.OPEN);
    assert.deepEqual(errors(g), ['protocol', 'protocol']);
    assert.ok(!types(g).includes('waiting'));
    assert.deepEqual(errors(h), []);
    assert.equal(types(w).filter((t) => t === 'waiting').length, 1);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
async function rotation(f: Fixture, version: number, extra: Partial<AdminCommand> = {}) {
  const accessToken = randomSecret();
  const command: AdminCommand = {
    ...initial,
    room: f.invite.roomId,
    version,
    action: 'rotate',
    accessToken,
    secretHash: await secretHash(randomSecret()),
    ...extra,
  };
  return {
    accessToken,
    message: {
      type: 'admin',
      token: await signAdmin(f.invite, command),
      state: await signRoomState(f.invite, command),
    },
  };
}
test('denying with a renewed link: everyone not admitted must use the new token, admitted guests stay', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    await h.ready(host, await admission(f, host, 'host'));
    const stays = await createIdentity('Stays');
    const s = await connect(f, sockets, stays);
    await s.wait('hello');
    await s.ready(stays, await admission(f, stays, 'guest'));
    await h.wait('peer');
    const deniedGuest = await createIdentity('Denied');
    const d = await connect(f, sockets, deniedGuest);
    await d.wait('hello');
    const other = await createIdentity('Also waiting');
    const w = await connect(f, sockets, other);
    await w.wait('hello');

    // Guests cannot renew the link, and a renewal names nobody and carries new credentials.
    const forged = await rotation(f, 1);
    s.send(forged.message);
    assert.equal((await s.wait('error')).code, 'protocol');
    h.send((await rotation(f, 1, { target: stays.id })).message);
    assert.equal((await h.wait('error')).code, 'protocol');
    h.send((await rotation(f, 1, { accessToken: undefined })).message);
    assert.equal((await h.wait('error')).code, 'protocol');
    h.send((await rotation(f, 1, { secretHash: 'kurz' })).message);
    assert.equal((await h.wait('error')).code, 'protocol');
    assert.equal((await hostInfo(f)).state.version, 0);

    // "Ablehnen und Link erneuern": the unsigned denial, then the signed renewal.
    const renewal = await rotation(f, 1);
    h.send({ type: 'deny', to: deniedGuest.id });
    h.send(renewal.message);
    await h.wait('admin');
    await s.wait('admin');
    assert.equal((await d.wait('error')).code, 'denied');
    assert.equal(await closedWithin(d), 1008);
    assert.equal(await closedWithin(w), 1013);
    assert.equal(w.reason(), 'reauthenticate');
    assert.ok(!types(d).includes('admin'));
    assert.ok(!types(w).includes('admin'));
    assert.equal(s.socket.readyState, WebSocket.OPEN);
    assert.equal(h.socket.readyState, WebSocket.OPEN);
    // Nobody is removed; the stored state is the renewal's.
    const info = await hostInfo(f, renewal.accessToken);
    assert.equal(info.state.version, 1);
    assert.deepEqual(info.state.revoked, []);
    assert.ok(!JSON.stringify(decodeJwt(info.stateToken)).includes(renewal.accessToken));

    // The old link fails over HTTP and WebSocket, also for a new session of the waiting guest.
    assert.equal(
      (
        await f.app.inject({
          url: `/api/rooms/${f.invite.roomId}`,
          headers: { 'x-room-access': f.invite.accessToken },
        })
      ).statusCode,
      404,
    );
    const again = await connect(f, sockets, other);
    assert.equal((await again.wait('error')).code, 'auth');
    const fresh = await connect(f, sockets, await createIdentity('Also waiting'));
    assert.equal((await fresh.wait('error')).code, 'auth');
    // The new link works, and a replayed renewal does not apply twice.
    const current = await connect(f, sockets, await createIdentity('New'), {
      accessToken: renewal.accessToken,
    });
    await current.wait('hello');
    h.send(renewal.message);
    assert.equal((await h.wait('error')).code, 'protocol');
    assert.equal((await hostInfo(f, renewal.accessToken)).state.version, 1);
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('connections waiting for the host have their own allowance and never take a seat', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    await h.ready(host, await admission(f, host, 'host'));
    // As many connections as the room has seats wait for the host's decision.
    const pending: { identity: PeerIdentity; socket: ReturnType<typeof client> }[] = [];
    for (let i = 0; i < 30; i++) {
      const identity = await createIdentity(`Waiting ${i}`);
      const socket = await connect(f, sockets, identity);
      await socket.wait('hello');
      pending.push({ identity, socket });
    }
    const overflow = await connect(f, sockets, await createIdentity('One too many'));
    const error = await overflow.wait('error');
    assert.equal(error.code, 'waiting-full');
    assert.match(error.message, /Ein neuer Versuch folgt automatisch/);
    assert.equal(await closedWithin(overflow), 1013);
    // An admitted guest returning with proof of its session gets its seat all the same.
    const returning = await createIdentity('Returning');
    const back = await connect(f, sockets, returning, {
      certificate: await admission(f, returning, 'guest'),
      resume: await signRenewal(returning, f.invite.roomId),
    });
    await back.wait('hello');
    // Waiting guests are admitted until the seats run out: host, returning guest, 28 more.
    for (const { identity, socket } of pending.slice(0, 28)) {
      await socket.ready(identity, await admission(f, identity, 'guest'));
      await h.wait('peer');
    }
    // No seat left: neither a certificate from the host nor a `ready` admits anybody.
    const [late, later] = pending.slice(28);
    await late.socket.prove(late.identity);
    // Messages are handled in order: the answer to this one shows the proof is through.
    late.socket.send({ type: 'unknown' });
    assert.equal((await late.socket.wait('error')).code, 'protocol');
    h.send({
      type: 'certificate',
      to: late.identity.id,
      certificate: await admission(f, late.identity, 'guest'),
    });
    assert.equal((await h.wait('error')).code, 'full');
    assert.equal((await late.socket.wait('error')).code, 'full');
    assert.equal(await closedWithin(late.socket), 1008);
    assert.ok(!types(late.socket).includes('certificate'));
    await later.socket.ready(later.identity, await admission(f, later.identity, 'guest'));
    assert.equal((await later.socket.wait('error')).code, 'full');
    assert.equal(h.socket.readyState, WebSocket.OPEN);
    // With every seat taken, a newcomer is turned away at the door, not left waiting.
    const door = await connect(f, sockets, await createIdentity('Door'));
    assert.equal((await door.wait('error')).code, 'full');
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('the server keeps the host-signed whiteboard mode and relays no whiteboard content', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    await h.ready(host, await admission(f, host, 'host'));
    const guest = await createIdentity('Guest');
    const g = await connect(f, sockets, guest);
    await g.wait('hello');
    await g.ready(guest, await admission(f, guest, 'guest'));
    await h.wait('peer');
    const room = f.invite.roomId;
    const command: AdminCommand = {
      ...initial,
      room,
      version: 1,
      action: 'whiteboard',
      whiteboard: 'host',
    };
    // A signed state with another mode than the command is refused.
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, command),
      state: await signRoomState(f.invite, { ...command, whiteboard: 'all' }),
    });
    assert.equal((await h.wait('error')).code, 'protocol');
    h.send({
      type: 'admin',
      token: await signAdmin(f.invite, command),
      state: await signRoomState(f.invite, command),
    });
    await h.wait('admin');
    await g.wait('admin');
    const info = await hostInfo(f);
    assert.equal(info.state.whiteboard, 'host');
    assert.equal(
      (await verifyRoomState(info.stateToken, f.invite.hostPublic, room)).whiteboard,
      'host',
    );
    // Strokes, snapshots and clears travel only over the data channels.
    for (const message of [
      { type: 'wb-stroke', id: crypto.randomUUID(), part: 0, color: 0, width: 0, points: [1, 2] },
      { type: 'wb-clear', token: 'a.b.c' },
      { type: 'wb-snapshot', to: host.id },
    ]) {
      g.send(message);
      assert.equal((await g.wait('error')).code, 'protocol');
    }
    assert.ok(!types(h).some((t) => String(t).startsWith('wb-')));
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('the server relays no mute requests, neither from the host nor from guests', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const host = await createIdentity('Host');
    const h = await connect(f, sockets, host, {}, true);
    await h.wait('hello');
    await h.ready(host, await admission(f, host, 'host'));
    const guest = await createIdentity('Guest');
    const g = await connect(f, sockets, guest);
    await g.wait('hello');
    await g.ready(guest, await admission(f, guest, 'guest'));
    await h.wait('peer');
    const token = await signMute(f.invite, { peer: guest.id, session: guest.session });
    h.send({ type: 'mute', to: guest.id, token });
    assert.equal((await h.wait('error')).code, 'protocol');
    g.send({ type: 'mute', to: host.id, token });
    assert.equal((await g.wait('error')).code, 'protocol');
    assert.ok(!types(g).includes('mute'));
    assert.ok(!types(h).includes('mute'));
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('a database of the previous release opens unchanged and remains usable by that release', async () => {
  const dir = await mkdtemp(join(tmpdir(), 'vidconfer-store-'));
  const path = join(dir, 'rooms.sqlite');
  try {
    const keys = await createHostKeys();
    const legacy: RoomState = { version: 2, locked: true, ended: false, revoked: [] };
    const insert = (db: DatabaseSync, id: string) =>
      db
        .prepare('INSERT INTO rooms VALUES (?, ?, ?, ?, ?, ?, ?, ?)')
        .run(
          id,
          'Alt',
          Date.now() + 3_600_000,
          JSON.stringify(keys.publicKey),
          hashToken(randomSecret()),
          hashToken(randomSecret()),
          null,
          JSON.stringify(legacy),
        );
    const old = new DatabaseSync(path);
    old.exec(
      'CREATE TABLE rooms (id TEXT PRIMARY KEY, title TEXT NOT NULL, expiresAt INTEGER NOT NULL, hostPublic TEXT NOT NULL, hostHash TEXT NOT NULL, accessHash TEXT NOT NULL, passwordHash TEXT, state TEXT NOT NULL)',
    );
    const id = crypto.randomUUID();
    insert(old, id);
    old.close();
    const store = new RoomStore(path);
    try {
      const room = store.get(id)!;
      assert.deepEqual(room.state, legacy);
      assert.equal(room.stateToken, null);
      const next: RoomState = { ...legacy, version: 3, waitingRoom: true };
      const invite: Invite = {
        roomId: id,
        secret: randomSecret(),
        accessToken: randomSecret(),
        hostPublic: keys.publicKey,
        hostPrivate: keys.privateKey,
      };
      room.state = next;
      room.stateToken = await signRoomState(invite, next);
      store.update(room);
      assert.equal(store.get(id)!.stateToken, room.stateToken);
      assert.deepEqual(store.get(id)!.state, next);
      // The previous release inserts with eight values and rewrites the state itself.
      const previous = new DatabaseSync(path);
      insert(previous, crypto.randomUUID());
      previous
        .prepare('UPDATE rooms SET state = ? WHERE id = ?')
        .run(JSON.stringify({ ...legacy, version: 4 }), id);
      assert.equal(store.count(), 2);
      // A signed state of another version is never handed out.
      assert.equal(store.get(id)!.stateToken, null);
      previous.prepare('UPDATE rooms SET expiresAt = ? WHERE id = ?').run(Date.now() - 1, id);
      previous.close();
      store.cleanup();
      const check = new DatabaseSync(path);
      assert.equal(Number(check.prepare('SELECT COUNT(*) AS n FROM room_states').get()?.n), 0);
      check.close();
    } finally {
      store.close();
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
test('a room may start with a host-signed initial state, which only the host link receives', async () => {
  const app = await buildServer({ database: ':memory:', origins: [origin] });
  try {
    // Room creation is limited per address; each request here comes from its own.
    let address = 0;
    const post = (payload: object) =>
      app.inject({
        method: 'POST',
        url: '/api/rooms',
        headers: { origin },
        payload,
        remoteAddress: `10.0.0.${++address}`,
      });
    const keys = await createHostKeys();
    const other = await createHostKeys();
    const roomId = crypto.randomUUID();
    const state: RoomState = { ...initial, waitingRoom: true, chat: 'all' };
    const sign = (s: RoomState, id = roomId, hostPrivate = keys.privateKey) =>
      signRoomState({ roomId: id, hostPrivate }, s);
    const base = { title: 'Signiert', hostPublic: keys.publicKey, durationMinutes: 60 };
    for (const [label, bad] of Object.entries({
      'other key': { roomId, state: await sign(state, roomId, other.privateKey) },
      'other room': { roomId, state: await sign(state, crypto.randomUUID()) },
      'not version 0': { roomId, state: await sign({ ...state, version: 1 }) },
      locked: { roomId, state: await sign({ ...state, locked: true }) },
      ended: { roomId, state: await sign({ ...state, ended: true }) },
      revoked: { roomId, state: await sign({ ...state, revoked: [crypto.randomUUID()] }) },
      'no token': { roomId, state: 'kein.token' },
      'array ID': { roomId: [roomId], state: await sign(state) },
      'no ID': { state: await sign(state) },
      'no state': { roomId },
    }))
      assert.equal((await post({ ...base, ...bad })).statusCode, 400, label);
    // Any valid whiteboard mode may start a room; an invalid one may not.
    const drawing = crypto.randomUUID();
    assert.equal(
      (
        await post({
          ...base,
          roomId: drawing,
          state: await sign({ ...state, whiteboard: 'host' }, drawing),
        })
      ).statusCode,
      201,
    );
    const invalid = crypto.randomUUID();
    assert.equal(
      (
        await post({
          ...base,
          roomId: invalid,
          state: await sign({ ...state, whiteboard: 'alle' as never }, invalid),
        })
      ).statusCode,
      400,
    );
    const created = await post({ ...base, roomId, state: await sign(state) });
    assert.equal(created.statusCode, 201);
    const body = created.json();
    assert.equal(body.room.id, roomId);
    const view = async (host: boolean) =>
      (
        await app.inject({
          url: `/api/rooms/${roomId}`,
          headers: {
            'x-room-access': body.accessToken,
            ...(host ? { 'x-host-access': body.hostToken } : {}),
          },
        })
      ).json();
    const hostView = await view(true);
    assert.deepEqual(await verifyRoomState(hostView.stateToken, keys.publicKey, roomId), state);
    assert.equal(hostView.state.waitingRoom, true);
    const guestView = await view(false);
    assert.equal(guestView.stateToken, undefined);
    assert.equal(guestView.state, undefined);
    // An ID is never handed out twice.
    assert.equal((await post({ ...base, roomId, state: await sign(state) })).statusCode, 409);
    // Older hosts send neither and still get a room with an ID chosen by the server.
    const legacy = await post(base);
    assert.equal(legacy.statusCode, 201);
    assert.notEqual(legacy.json().room.id, roomId);
  } finally {
    await app.close();
  }
});
test('too many new rooms get the rate-limit message instead of a generic failure', async () => {
  const app = await buildServer({ database: ':memory:', origins: [origin] });
  try {
    const keys = await createHostKeys();
    const codes: number[] = [];
    let last;
    for (let i = 0; i < 7; i++) {
      last = await app.inject({
        method: 'POST',
        url: '/api/rooms',
        headers: { origin },
        payload: { hostPublic: keys.publicKey },
      });
      codes.push(last.statusCode);
    }
    assert.deepEqual(codes, [201, 201, 201, 201, 201, 201, 429]);
    assert.equal(last!.json().error, 'Zu viele Versuche. Bitte kurz warten.');
    assert.ok(Number(last!.headers['retry-after']) > 0);
  } finally {
    await app.close();
  }
});
test('participant and session IDs must be strings when authenticating', async () => {
  const f = await fixture();
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const peer = await createIdentity('Gast');
    for (const field of ['peer', 'session'] as const) {
      const c = client(f.address, f.invite.roomId);
      sockets.push(c);
      await c.open;
      const message = auth(f.invite, peer);
      c.send({ ...message, [field]: [message[field]] });
      assert.equal((await c.wait('error')).code, 'auth');
    }
    const good = await connect(f, sockets, peer);
    await good.wait('hello');
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await f.app.close();
  }
});
test('TURN credentials are time-limited HMAC-SHA1 REST credentials for authenticated clients only', async () => {
  const { createHmac } = await import('node:crypto');
  const { turnCredentials } = await import('../apps/server/app.ts');
  const secret = 'turn-test-secret-0123456789abcdef';
  const fixed = turnCredentials(secret, 'peer-1', 1_700_000_000_999);
  assert.equal(fixed.username, '1700000000:peer-1');
  assert.equal(
    fixed.credential,
    createHmac('sha1', secret).update('1700000000:peer-1').digest('base64'),
  );
  const urls = [
    'turn:video.example.de:3478?transport=udp',
    'turn:video.example.de:3478?transport=tcp',
  ];
  for (const bad of [
    { secret: 'short', urls },
    { secret, urls: [] },
    { secret, urls: ['http://relay.example'] },
    { secret, urls: ['turn:relay.example:3478?transport=udp&x=1'] },
  ])
    await assert.rejects(buildServer({ database: ':memory:', turn: bad }));

  // Without TURN configuration nothing changes: STUN only.
  const plain = await fixture();
  try {
    const c = client(plain.address, plain.invite.roomId);
    await c.open;
    c.send(auth(plain.invite, await createIdentity('Guest')));
    const hello = await c.wait('hello');
    assert.deepEqual(hello.iceServers, []);
    assert.equal((await plain.app.inject('/api/config')).json().turnUrls, undefined);
    c.socket.terminate();
  } finally {
    await plain.app.close();
  }

  const app = await buildServer({
    database: ':memory:',
    origins: [origin],
    iceServers: [{ urls: 'stun:video.example.de:3478' }],
    turn: { secret, urls },
  });
  const keys = await createHostKeys();
  const created = await app.inject({
    method: 'POST',
    url: '/api/rooms',
    headers: { origin },
    payload: { title: 'Relay', hostPublic: keys.publicKey, durationMinutes: 60 },
  });
  const body = created.json();
  const invite: Invite = {
    roomId: body.room.id,
    secret: randomSecret(),
    accessToken: body.accessToken,
    hostToken: body.hostToken,
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  const address = await app.listen({ port: 0, host: '127.0.0.1' });
  const sockets: ReturnType<typeof client>[] = [];
  try {
    const config = await app.inject('/api/config');
    assert.deepEqual(config.json().iceServers, [{ urls: 'stun:video.example.de:3478' }]);
    // The relay's URLs for the connection test, but never credentials.
    assert.deepEqual(config.json().turnUrls, urls);
    assert.ok(!/username|credential/.test(config.body));
    assert.ok(!config.body.includes(secret));

    const rejected = client(address, invite.roomId);
    sockets.push(rejected);
    await rejected.open;
    rejected.send({ ...auth(invite, await createIdentity('Intruder')), accessToken: 'falsch' });
    assert.equal((await rejected.wait('error')).code, 'auth');
    assert.ok(!rejected.raw.some((m) => /turn:|credential/.test(m)));

    const peer = await createIdentity('Guest');
    const c = client(address, invite.roomId);
    sockets.push(c);
    await c.open;
    c.send(auth(invite, peer));
    const hello = await c.wait('hello');
    assert.equal(hello.iceServers.length, 2);
    assert.deepEqual(hello.iceServers[0], { urls: 'stun:video.example.de:3478' });
    const relay = hello.iceServers[1];
    assert.deepEqual(relay.urls, urls);
    const [expiry, id] = relay.username.split(':');
    assert.equal(id, peer.id);
    // Valid for longer than the room, but only for a few hours.
    assert.ok(Number(expiry) * 1000 > body.room.expiresAt);
    assert.ok(Number(expiry) * 1000 < Date.now() + 4 * 3600_000);
    assert.equal(
      relay.credential,
      createHmac('sha1', secret).update(relay.username).digest('base64'),
    );
    assert.ok(!c.raw.some((m) => m.includes(secret)));
  } finally {
    sockets.forEach((s) => s.socket.terminate());
    await app.close();
  }
});
