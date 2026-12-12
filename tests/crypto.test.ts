import { test } from 'node:test';
import assert from 'node:assert/strict';
import { SignJWT, importJWK } from 'jose';
import {
  createHostKeys,
  createIdentity,
  inviteUrl,
  parseInvite,
  randomSecret,
  invitationProof,
  verifyInvitationProof,
  issueAdmission,
  verifyAdmission,
  verifyRenewableAdmission,
  signSignal,
  verifySignal,
  signAdmin,
  verifyAdmin,
  signRenewal,
  verifyRenewal,
  signPossession,
  verifyPossession,
} from '../packages/protocol/crypto.ts';
import type { Invite, RoomState, Signal } from '../packages/protocol/index.ts';

const state: RoomState = { version: 0, locked: false, ended: false, revoked: [] };
async function fixture() {
  const host = await createHostKeys();
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: host.publicKey,
    hostPrivate: host.privateKey,
    hostToken: randomSecret(),
  };
  const alice = await createIdentity('Alice');
  const bob = await createIdentity('Bob');
  const proof = await invitationProof(invite, alice);
  const request = await verifyInvitationProof(proof, invite);
  const certificate = await issueAdmission(invite, request, 'guest', state, Date.now() + 60_000);
  const admission = await verifyAdmission(certificate, invite.hostPublic, invite.roomId);
  const signal: Signal = {
    room: invite.roomId,
    from: alice.id,
    to: bob.id,
    fromSession: alice.session,
    toSession: bob.session,
    sequence: 1,
    description: { type: 'offer', sdp: 'v=0\r\na=fingerprint:sha-256 AA:BB:CC:DD\r\n' },
    streams: [],
  };
  return { invite, alice, bob, proof, certificate, admission, signal };
}
test('guest invitations cannot expose host authority; fragments round-trip', async () => {
  const { invite } = await fixture();
  const guestUrl = inviteUrl(invite, 'https://vc.example');
  assert.equal(new URL(guestUrl).search, '');
  assert.equal(parseInvite(guestUrl).hostPrivate, undefined);
  assert.ok(!guestUrl.includes(invite.hostToken!));
  assert.deepEqual(parseInvite(inviteUrl(invite, 'https://vc.example', true)), invite);
});
test('unknown and rotated invitation secrets fail authentication', async () => {
  const { invite, proof } = await fixture();
  await assert.rejects(verifyInvitationProof(proof, { ...invite, secret: randomSecret() }));
  await assert.rejects(verifyInvitationProof(proof, { ...invite, roomId: crypto.randomUUID() }));
});
test('admission is pinned to host key and room and cannot use HS256', async () => {
  const { invite, certificate, admission } = await fixture();
  await assert.rejects(
    verifyAdmission(certificate, (await createHostKeys()).publicKey, invite.roomId),
  );
  await assert.rejects(verifyAdmission(certificate, invite.hostPublic, crypto.randomUUID()));
  const forged = await new SignJWT({ ...admission, role: 'host' })
    .setProtectedHeader({ alg: 'HS256', typ: 'VC-ADMISSION' })
    .sign(new TextEncoder().encode(invite.secret));
  await assert.rejects(verifyAdmission(forged, invite.hostPublic, invite.roomId));
});
test('signed SDP authenticates its fingerprint and all routing/session claims', async () => {
  const f = await fixture();
  const token = await signSignal(f.alice, f.signal);
  assert.equal(
    (await verifySignal(token, f.admission, f.bob, f.invite.roomId)).description?.sdp,
    f.signal.description!.sdp,
  );
  for (const field of ['room', 'from', 'to', 'fromSession', 'toSession'] as const) {
    await assert.rejects(
      verifySignal(
        await signSignal(f.alice, { ...f.signal, [field]: crypto.randomUUID() }),
        f.admission,
        f.bob,
        f.invite.roomId,
      ),
    );
  }
  const pieces = token.split('.');
  const payload = JSON.parse(Buffer.from(pieces[1], 'base64url').toString());
  payload.description.sdp = payload.description.sdp.replace('AA:BB', '11:22');
  pieces[1] = Buffer.from(JSON.stringify(payload)).toString('base64url');
  await assert.rejects(verifySignal(pieces.join('.'), f.admission, f.bob, f.invite.roomId));
});
test('unsigned sender, missing fingerprint, conflicting payloads and ICE modification are rejected', async () => {
  const f = await fixture();
  await assert.rejects(
    verifySignal(await signSignal(f.bob, f.signal), f.admission, f.bob, f.invite.roomId),
  );
  await assert.rejects(
    verifySignal(
      await signSignal(f.alice, { ...f.signal, description: { type: 'offer', sdp: 'v=0\r\n' } }),
      f.admission,
      f.bob,
      f.invite.roomId,
    ),
  );
  await assert.rejects(
    verifySignal(
      await signSignal(f.alice, { ...f.signal, hello: true }),
      f.admission,
      f.bob,
      f.invite.roomId,
    ),
  );
  const ice = await signSignal(f.alice, {
    ...f.signal,
    description: undefined,
    candidate: { candidate: 'candidate:1 1 udp 1 127.0.0.1 1234 typ host' },
  });
  const pieces = ice.split('.');
  const payload = JSON.parse(Buffer.from(pieces[1], 'base64url').toString());
  payload.candidate.candidate += ' tampered';
  pieces[1] = Buffer.from(JSON.stringify(payload)).toString('base64url');
  await assert.rejects(verifySignal(pieces.join('.'), f.admission, f.bob, f.invite.roomId));
});
test('token purpose separation and host-only administrative commands', async () => {
  const f = await fixture();
  const token = await signAdmin(f.invite, {
    ...state,
    version: 1,
    room: f.invite.roomId,
    action: 'lock',
    locked: true,
  });
  assert.equal((await verifyAdmin(token, f.invite.hostPublic, f.invite.roomId)).locked, true);
  await assert.rejects(verifyAdmin(f.certificate, f.invite.hostPublic, f.invite.roomId));
  await assert.rejects(verifySignal(token, f.admission, f.bob, f.invite.roomId));
  await assert.rejects(
    signAdmin(
      { ...f.invite, hostPrivate: undefined },
      { ...state, room: f.invite.roomId, action: 'end', ended: true },
    ),
  );
  await verifyRenewal(await signRenewal(f.alice, f.invite.roomId), f.admission);
  await assert.rejects(verifyRenewal(await signRenewal(f.bob, f.invite.roomId), f.admission));
});
test('session-key possession is bound to the connection challenge, IDs, room and purpose', async () => {
  const f = await fixture();
  const challenge = randomSecret();
  const expected = { room: f.invite.roomId, peer: f.alice.id, session: f.alice.session, challenge };
  const proof = await signPossession(f.alice, f.invite.roomId, challenge);
  const key = await verifyPossession(proof, expected);
  assert.deepEqual(key, {
    kty: 'EC',
    crv: 'P-256',
    x: f.alice.publicKey.x,
    y: f.alice.publicKey.y,
  });
  await assert.rejects(verifyPossession(proof, { ...expected, challenge: randomSecret() }));
  await assert.rejects(verifyPossession(proof, { ...expected, room: crypto.randomUUID() }));
  await assert.rejects(verifyPossession(proof, { ...expected, session: crypto.randomUUID() }));
  // Naming somebody else's public key needs that key's signature.
  const claimed = { ...f.bob, publicKey: f.alice.publicKey };
  await assert.rejects(
    verifyPossession(await signPossession(claimed, f.invite.roomId, challenge), {
      ...expected,
      peer: f.bob.id,
      session: f.bob.session,
    }),
  );
  await assert.rejects(verifyPossession(await signRenewal(f.alice, f.invite.roomId), expected));
});
test('expired admission is rejected and display names are inert bounded text', async () => {
  const f = await fixture();
  const time = Math.floor(Date.now() / 1000);
  const expired = await new SignJWT({ ...f.admission })
    .setProtectedHeader({ alg: 'ES256', typ: 'VC-ADMISSION' })
    .setIssuedAt(time - 200)
    .setNotBefore(time - 200)
    .setExpirationTime(time - 100)
    .sign(await importJWK(f.invite.hostPrivate!, 'ES256'));
  await assert.rejects(verifyAdmission(expired, f.invite.hostPublic, f.invite.roomId));
  const historical = await verifyRenewableAdmission(expired, f.invite.hostPublic, f.invite.roomId);
  await verifyRenewal(await signRenewal(f.alice, f.invite.roomId), historical);
  await assert.rejects(
    verifyRenewableAdmission(expired, (await createHostKeys()).publicKey, f.invite.roomId),
  );
  const future = await new SignJWT({ ...f.admission })
    .setProtectedHeader({ alg: 'ES256', typ: 'VC-ADMISSION' })
    .setIssuedAt(time + 120)
    .setNotBefore(time + 120)
    .setExpirationTime(time + 240)
    .sign(await importJWK(f.invite.hostPrivate!, 'ES256'));
  await assert.rejects(verifyAdmission(future, f.invite.hostPublic, f.invite.roomId));
  const text = await issueAdmission(
    f.invite,
    {
      peer: f.alice.id,
      session: f.alice.session,
      name: '<script>alert(1)</script>',
      key: f.alice.publicKey,
    },
    'guest',
    state,
    Date.now() + 60_000,
  );
  assert.ok(
    (await verifyAdmission(text, f.invite.hostPublic, f.invite.roomId)).name.startsWith('<script>'),
  );
  await assert.rejects(
    verifyAdmission(f.certificate.slice(0, -2) + 'XX', f.invite.hostPublic, f.invite.roomId),
  );
});
