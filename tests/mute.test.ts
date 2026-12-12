import { test } from 'node:test';
import assert from 'node:assert/strict';
import { SignJWT, decodeJwt, importJWK, type JWK } from 'jose';
import { Conference, MUTED_TEXT } from '../apps/web/src/conference.ts';
import {
  createHostKeys,
  createIdentity,
  randomSecret,
  signMute,
  signWhiteboardClear,
  verifyMute,
} from '../packages/protocol/crypto.ts';
import { MUTE_SECONDS, initialState, type Invite } from '../packages/protocol/index.ts';

async function room() {
  const keys = await createHostKeys();
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  return { invite, guestInvite: { ...invite, hostPrivate: undefined } };
}
// A VC-MUTE token made by hand, to test lifetimes and shapes signMute never produces.
async function handMade(
  payload: Record<string, unknown>,
  key: JWK | CryptoKey,
  { iat = Math.floor(Date.now() / 1000), seconds = MUTE_SECONDS, typ = 'VC-MUTE' } = {},
) {
  return new SignJWT(payload)
    .setProtectedHeader({ alg: 'ES256', typ })
    .setIssuer('vidconfer-v1')
    .setAudience(`vidconfer-v1:${typ}`)
    .setIssuedAt(iat)
    .setNotBefore(iat - 2)
    .setExpirationTime(iat + seconds)
    .setJti(crypto.randomUUID())
    .sign('kty' in key ? await importJWK(key as JWK, 'ES256') : key);
}
const rejects = (promise: Promise<unknown>) => assert.rejects(promise);

test('a mute request is valid only with the host key, for its room, target and purpose', async () => {
  const { invite } = await room();
  const anna = await createIdentity('Anna');
  const ben = await createIdentity('Ben');
  const target = { peer: anna.id, session: anna.session };
  const token = await signMute(invite, target);
  const request = await verifyMute(token, invite.hostPublic, invite.roomId, anna);
  assert.equal(request.scope, 'one');
  assert.equal(request.id, decodeJwt(token).jti);
  assert.ok(request.expiresAt - request.issuedAt <= MUTE_SECONDS * 1000);
  // Misaddressed: another participant, or the same participant in another session.
  await rejects(verifyMute(token, invite.hostPublic, invite.roomId, ben));
  await rejects(
    verifyMute(token, invite.hostPublic, invite.roomId, {
      id: anna.id,
      session: crypto.randomUUID(),
    }),
  );
  await rejects(verifyMute(token, invite.hostPublic, crypto.randomUUID(), anna));
  // "Alle stummschalten" is one token for every guest.
  const all = await signMute(invite, 'all');
  for (const someone of [anna, ben])
    assert.equal((await verifyMute(all, invite.hostPublic, invite.roomId, someone)).scope, 'all');

  // Guests have no host key; their own session key, the invitation secret or any other
  // key does not count either.
  await rejects(signMute({ roomId: invite.roomId }, target));
  const guestSigned = await handMade(
    { room: invite.roomId, scope: 'one', ...target },
    ben.privateKey,
  );
  await rejects(verifyMute(guestSigned, invite.hostPublic, invite.roomId, anna));
  const other = await createHostKeys();
  const forged = await signMute({ roomId: invite.roomId, hostPrivate: other.privateKey }, target);
  await rejects(verifyMute(forged, invite.hostPublic, invite.roomId, anna));
  // Another host-signed purpose is no mute request, and a mute is nothing else.
  await rejects(
    verifyMute(await signWhiteboardClear(invite), invite.hostPublic, invite.roomId, anna),
  );
  const asClear = await handMade({ room: invite.roomId, scope: 'all' }, invite.hostPrivate!, {
    typ: 'VC-WB-CLEAR',
  });
  await rejects(verifyMute(asClear, invite.hostPublic, invite.roomId, anna));
  // An altered payload breaks the signature.
  const [header, , signature] = token.split('.');
  const altered = Buffer.from(
    JSON.stringify({ ...decodeJwt(token), peer: ben.id, session: ben.session }),
  ).toString('base64url');
  await rejects(
    verifyMute(`${header}.${altered}.${signature}`, invite.hostPublic, invite.roomId, ben),
  );
});

test('a mute request expires quickly and has a strict shape', async () => {
  const { invite } = await room();
  const anna = await createIdentity('Anna');
  const host = invite.hostPrivate!;
  const base = { room: invite.roomId, scope: 'one', peer: anna.id, session: anna.session };
  const now = Math.floor(Date.now() / 1000);
  assert.ok(await verifyMute(await handMade(base, host), invite.hostPublic, invite.roomId, anna));
  // Expired, from the future, or valid for longer than a mute request may be.
  for (const options of [
    { iat: now - MUTE_SECONDS - 10 },
    { iat: now - 40, seconds: 45 },
    { iat: now + 120 },
    { seconds: 45 },
  ])
    await rejects(
      verifyMute(await handMade(base, host, options), invite.hostPublic, invite.roomId, anna),
    );
  for (const payload of [
    { ...base, scope: 'some' },
    { room: invite.roomId, scope: 'one', peer: anna.id },
    { room: invite.roomId, scope: 'all', peer: anna.id },
    { ...base, peer: [anna.id] },
    { room: invite.roomId },
  ])
    await rejects(
      verifyMute(await handMade(payload, host), invite.hostPublic, invite.roomId, anna),
    );
});

async function guest(invite: Invite) {
  const c = new Conference() as any;
  c.invite = invite;
  c.identity = await createIdentity('Anna');
  c.state.host = false;
  c.state.authenticated = true;
  c.stopped = false;
  c.joinedAt = Date.now() - 60_000;
  c.applyState({ ...initialState(), version: 1 });
  const switched: boolean[] = [];
  c.media = {
    microphoneOn: true,
    async setMicrophone(on: boolean) {
      switched.push(on);
      this.microphoneOn = on;
      c.state.microphoneOn = on;
      if (on) c.state.muteNotice = '';
    },
    dispose() {},
  };
  c.state.microphoneOn = true;
  return { c, switched };
}
const hostSender = () => ({ peer: crypto.randomUUID(), name: 'Gastgeberin', role: 'host' });

test('the target switches its own microphone off once, with a notice, and may switch it on again', async () => {
  const { invite, guestInvite } = await room();
  const { c, switched } = await guest(guestInvite);
  try {
    const sender = hostSender();
    const token = await signMute(invite, { peer: c.identity.id, session: c.identity.session });
    await c.receiveMute(sender, token);
    assert.deepEqual(switched, [false]);
    assert.equal(c.state.microphoneOn, false);
    assert.equal(c.state.muteNotice.trim(), MUTED_TEXT);
    const first = c.state.muteNotice;
    // The participant switches it on again; a replay of the same request does nothing.
    await c.microphone(true);
    assert.equal(c.state.muteNotice, '');
    await c.receiveMute(sender, token);
    assert.deepEqual(switched, [false, true]);
    assert.equal(c.state.microphoneOn, true);
    // A new request works again, and its notice differs so it is announced again.
    await c.receiveMute(sender, await signMute(invite, 'all'));
    assert.equal(c.state.microphoneOn, false);
    assert.equal(c.state.muteNotice.trim(), MUTED_TEXT);
    assert.notEqual(c.state.muteNotice, first);
    // With the microphone already off nothing happens, and no notice appears.
    c.dismissMuteNotice();
    await c.receiveMute(sender, await signMute(invite, 'all'));
    assert.deepEqual(switched, [false, true, false]);
    assert.equal(c.state.muteNotice, '');
  } finally {
    c.dispose();
  }
});

test('forged, misaddressed, expired, relayed and stale mute requests are ignored', async () => {
  const { invite, guestInvite } = await room();
  const { c, switched } = await guest(guestInvite);
  try {
    const sender = hostSender();
    const me = { peer: c.identity.id, session: c.identity.session };
    const other = await createIdentity('Ben');
    const forger = await createHostKeys();
    const expired = await handMade(
      { room: invite.roomId, scope: 'one', ...me },
      invite.hostPrivate!,
      { iat: Math.floor(Date.now() / 1000) - MUTE_SECONDS - 10 },
    );
    for (const token of [
      await signMute({ roomId: invite.roomId, hostPrivate: forger.privateKey }, me),
      await handMade({ room: invite.roomId, scope: 'all' }, other.privateKey),
      await signMute(invite, { peer: other.id, session: other.session }),
      await signMute(invite, { peer: me.peer, session: crypto.randomUUID() }),
      await signMute({ roomId: crypto.randomUUID(), hostPrivate: invite.hostPrivate }, me),
      expired,
      'kein.token.hier',
    ])
      await c.receiveMute(sender, token);
    // A valid host request passed on by a guest: guests cannot mute others.
    await c.receiveMute(
      { peer: other.id, name: 'Ben', role: 'guest' },
      await signMute(invite, 'all'),
    );
    await c.receiveMute({ peer: other.id, name: 'Ben', role: 'guest' }, await signMute(invite, me));
    assert.deepEqual(switched, []);
    assert.equal(c.state.microphoneOn, true);
    assert.equal(c.state.muteNotice, '');
    // A request for everyone signed before this device joined is not meant for it.
    c.joinedAt = Date.now() + 10_000;
    await c.receiveMute(sender, await signMute(invite, 'all'));
    assert.deepEqual(switched, []);
    // A host device never mutes itself.
    c.joinedAt = 0;
    c.state.host = true;
    await c.receiveMute(sender, await signMute(invite, 'all'));
    assert.deepEqual(switched, []);
    c.state.host = false;
    // After leaving, nothing is acted on.
    c.stopped = true;
    await c.receiveMute(sender, await signMute(invite, me));
    assert.deepEqual(switched, []);
  } finally {
    c.dispose();
  }
});

async function hostConference(invite: Invite) {
  const c = new Conference() as any;
  c.invite = invite;
  c.identity = await createIdentity('Gastgeberin');
  c.state.host = true;
  c.state.authenticated = true;
  c.stopped = false;
  c.applyState({ ...initialState(), version: 1 });
  const anna = await createIdentity('Anna');
  const ben = await createIdentity('Ben');
  const peers = new Map([
    [anna.id, { identity: anna, open: true }],
    [ben.id, { identity: ben, open: true }],
  ]);
  c.state.peers = [anna, ben].map((p) => ({
    id: p.id,
    name: p.name,
    role: 'guest',
    status: 'connected',
    streams: [],
    microphoneOn: true,
    cameraOn: false,
  }));
  const sent: { to?: string; message: any }[] = [];
  c.mesh = {
    session: (id: string) => peers.get(id)?.identity.session,
    sendTo(id: string, message: object) {
      if (!peers.get(id)?.open) return false;
      sent.push({ to: id, message });
      return true;
    },
    broadcast(message: object) {
      const open = [...peers.values()].filter((p) => p.open).length;
      sent.push({ message });
      return open;
    },
    openPeers: () =>
      [...peers.values()]
        .filter((p) => p.open)
        .map((p) => ({ peer: p.identity.id, name: p.identity.name, role: 'guest' })),
    applyRevocations() {},
    announceDeparture: () => false,
    dispose() {},
  };
  return { c, anna, ben, peers, sent };
}

test('the host sends a request bound to the target, or says that it is not connected', async () => {
  const { invite } = await room();
  const { c, anna, ben, peers, sent } = await hostConference(invite);
  try {
    assert.equal(await c.muteParticipant(anna.id), true);
    assert.equal(sent.length, 1);
    assert.equal(sent[0].to, anna.id);
    assert.deepEqual(Object.keys(sent[0].message).sort(), ['token', 'type']);
    assert.equal(sent[0].message.type, 'mute');
    const token = sent[0].message.token;
    assert.equal((await verifyMute(token, invite.hostPublic, invite.roomId, anna)).scope, 'one');
    await rejects(verifyMute(token, invite.hostPublic, invite.roomId, ben));
    // No open channel: nothing goes anywhere else (no server, no relay), and the host is told.
    peers.get(ben.id)!.open = false;
    assert.equal(await c.muteParticipant(ben.id), false);
    assert.equal(sent.length, 1);
    assert.match(c.state.toast, /Ben ist gerade nicht direkt verbunden/);
    // "Alle stummschalten": one token for every guest over every open channel; Ben is
    // reported because his microphone is on and he cannot be reached.
    assert.equal(await c.muteAll(), 1);
    assert.equal(sent.length, 2);
    assert.equal(sent[1].to, undefined);
    const all = sent[1].message.token;
    for (const someone of [anna, ben])
      assert.equal((await verifyMute(all, invite.hostPublic, invite.roomId, someone)).scope, 'all');
    assert.match(c.state.toast, /nicht stummgeschaltet: Ben\./);
    // Local muting sends nothing at all.
    c.toggleLocalMute(anna.id);
    assert.deepEqual(c.state.localMuted, [anna.id]);
    c.toggleLocalMute(anna.id);
    assert.deepEqual(c.state.localMuted, []);
    assert.equal(sent.length, 2);
  } finally {
    c.dispose();
  }
});

test('guests cannot send mute requests, but can mute others for themselves', async () => {
  const { invite, guestInvite } = await room();
  const { c, anna, sent } = await hostConference(guestInvite);
  try {
    c.state.host = false;
    assert.equal(await c.muteParticipant(anna.id), false);
    assert.equal(await c.muteAll(), 0);
    assert.deepEqual(sent, []);
    c.toggleLocalMute(anna.id);
    assert.deepEqual(c.state.localMuted, [anna.id]);
    assert.deepEqual(sent, []);
    // A guest has no host key, even when it calls the signing function directly.
    await rejects(signMute(guestInvite, 'all'));
    assert.ok(invite.hostPrivate);
  } finally {
    c.dispose();
  }
});
