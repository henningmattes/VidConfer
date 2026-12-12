import { test } from 'node:test';
import assert from 'node:assert/strict';
import { SignJWT, base64url, decodeJwt, importJWK } from 'jose';
import {
  CHAT_RECEIVE_RATE,
  CHAT_SEND_RATE,
  MAX_CHAT_TEXT,
  RateLimit,
  cleanChatText,
  mayChat,
  parseChatPayload,
} from '../packages/protocol/chat.ts';
import {
  createHostKeys,
  createIdentity,
  invitationProof,
  issueAdmission,
  randomSecret,
  signAdmin,
  signChatDeletion,
  signRoomState,
  verifyAdmin,
  verifyAdmission,
  verifyChatDeletion,
  verifyInvitationProof,
  verifyRoomState,
} from '../packages/protocol/crypto.ts';
import {
  chatMode,
  initialState,
  isRoomState,
  isUuid,
  roomState,
  sameState,
  waitingRoomOn,
  type AdminCommand,
  type Invite,
  type RoomState,
} from '../packages/protocol/index.ts';

async function fixture() {
  const keys = await createHostKeys();
  const invite: Invite = {
    roomId: crypto.randomUUID(),
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
  return { invite, other: await createHostKeys() };
}
const legacy: RoomState = {
  version: 3,
  locked: true,
  ended: false,
  revoked: [crypto.randomUUID()],
};
// Signs like the application, but with freely chosen times, key and purpose.
async function token(
  payload: Record<string, unknown>,
  key: CryptoKey | Uint8Array,
  typ: string,
  iat = Math.floor(Date.now() / 1000),
  alg = 'ES256',
) {
  return new SignJWT(payload)
    .setProtectedHeader({ alg, typ })
    .setIssuer('vidconfer-v1')
    .setAudience(`vidconfer-v1:${typ}`)
    .setIssuedAt(iat)
    .setNotBefore(iat - 2)
    .setExpirationTime(iat + 45)
    .setJti(crypto.randomUUID())
    .sign(key);
}

test('room states without waiting room or chat mode stay valid; new fields are validated', () => {
  assert.equal(isRoomState(initialState()), true);
  assert.equal(isRoomState(legacy), true);
  assert.equal(isRoomState({ ...legacy, waitingRoom: true, chat: 'host' }), true);
  for (const chat of ['all', 'host', 'off']) assert.equal(isRoomState({ ...legacy, chat }), true);
  assert.equal(isRoomState({ ...legacy, waitingRoom: 'yes' }), false);
  assert.equal(isRoomState({ ...legacy, waitingRoom: null }), false);
  assert.equal(isRoomState({ ...legacy, chat: 'everyone' }), false);
  assert.equal(isRoomState({ ...legacy, chat: null }), false);
  // Defaults for older states: no waiting room, everybody may write.
  assert.equal(waitingRoomOn(legacy), false);
  assert.equal(chatMode(legacy), 'all');
  // Only state fields are kept, and absent optional fields stay absent.
  const command = { ...legacy, room: 'x', action: 'lock', accessToken: randomSecret() };
  assert.deepEqual(roomState(command), legacy);
  assert.ok(!('waitingRoom' in roomState(legacy)) && !('chat' in roomState(legacy)));
  assert.deepEqual(roomState({ ...legacy, waitingRoom: false, chat: 'off' }), {
    ...legacy,
    waitingRoom: false,
    chat: 'off',
  });
  assert.equal(sameState(legacy, { ...legacy, waitingRoom: false, chat: 'all' }), true);
  assert.equal(sameState(legacy, { ...legacy, waitingRoom: true }), false);
  assert.equal(sameState(legacy, { ...legacy, chat: 'host' }), false);
  assert.equal(sameState(legacy, { ...legacy, revoked: [crypto.randomUUID()] }), false);
  assert.equal(sameState(legacy, { ...legacy, version: 4 }), false);
});

test('admin commands carry waiting room and chat mode; old commands remain valid', async () => {
  const { invite } = await fixture();
  const base = { ...legacy, room: invite.roomId, version: 4 };
  const waiting = await verifyAdmin(
    await signAdmin(invite, { ...base, action: 'waiting-room', waitingRoom: true }),
    invite.hostPublic,
    invite.roomId,
  );
  assert.equal(waiting.waitingRoom, true);
  const chat = await verifyAdmin(
    await signAdmin(invite, { ...base, action: 'chat', chat: 'host' }),
    invite.hostPublic,
    invite.roomId,
  );
  assert.equal(chat.chat, 'host');
  const old = await verifyAdmin(
    await signAdmin(invite, { ...base, action: 'lock' }),
    invite.hostPublic,
    invite.roomId,
  );
  assert.ok(!('waitingRoom' in old) && !('chat' in old));
  for (const bad of [
    { ...base, action: 'waiting-room' },
    { ...base, action: 'waiting-room', waitingRoom: 'on' },
    { ...base, action: 'chat' },
    { ...base, action: 'chat', chat: 'everyone' },
    { ...base, action: 'promote' },
  ])
    await assert.rejects(
      verifyAdmin(
        await signAdmin(invite, bad as unknown as AdminCommand),
        invite.hostPublic,
        invite.roomId,
      ),
    );
  // Certificates carry both kinds of state.
  const guest = await createIdentity('Gast');
  const request = await verifyInvitationProof(await invitationProof(invite, guest), invite);
  for (const state of [legacy, { ...legacy, waitingRoom: true, chat: 'off' as const }]) {
    const admission = await verifyAdmission(
      await issueAdmission(invite, request, 'guest', state, Date.now() + 60_000),
      invite.hostPublic,
      invite.roomId,
    );
    assert.equal(sameState(admission.state, state), true);
  }
});

test('a signed room state verifies only with the host key, room and purpose, for at most a day', async () => {
  const { invite, other } = await fixture();
  const state: RoomState = { ...legacy, waitingRoom: true, chat: 'host' };
  const removal: AdminCommand = {
    ...state,
    room: invite.roomId,
    action: 'remove',
    target: crypto.randomUUID(),
    accessToken: randomSecret(),
    secretHash: randomSecret(),
  };
  const signed = await signRoomState(invite, removal);
  assert.deepEqual(await verifyRoomState(signed, invite.hostPublic, invite.roomId), state);
  // The stored state never contains the readable access token of a removal.
  const claims = decodeJwt(signed);
  assert.ok(!JSON.stringify(claims).includes(removal.accessToken!));
  assert.deepEqual(Object.keys(claims.state as object).sort(), Object.keys(state).sort());
  await assert.rejects(verifyRoomState(signed, other.publicKey, invite.roomId));
  await assert.rejects(verifyRoomState(signed, invite.hostPublic, crypto.randomUUID()));
  // Other purposes signed by the same host key are not a state.
  await assert.rejects(
    verifyRoomState(await signAdmin(invite, removal), invite.hostPublic, invite.roomId),
  );
  const guest = await createIdentity('Gast');
  await assert.rejects(
    verifyRoomState(
      await issueAdmission(
        invite,
        { peer: guest.id, session: guest.session, name: guest.name, key: guest.publicKey },
        'host',
        state,
        Date.now() + 60_000,
      ),
      invite.hostPublic,
      invite.roomId,
    ),
  );
  const pieces = signed.split('.');
  const payload = JSON.parse(Buffer.from(pieces[1], 'base64url').toString());
  payload.state.waitingRoom = false;
  pieces[1] = Buffer.from(JSON.stringify(payload)).toString('base64url');
  await assert.rejects(verifyRoomState(pieces.join('.'), invite.hostPublic, invite.roomId));
  // A host reload hours later still verifies the expired signature; a day later it does not.
  const key = (await importJWK(invite.hostPrivate!, 'ES256')) as CryptoKey;
  const now = Math.floor(Date.now() / 1000);
  const claimsOf = { room: invite.roomId, state };
  const hoursAgo = await token(claimsOf, key, 'VC-STATE', now - 5 * 3600);
  assert.deepEqual(await verifyRoomState(hoursAgo, invite.hostPublic, invite.roomId), state);
  await assert.rejects(
    verifyRoomState(
      await token(claimsOf, key, 'VC-STATE', now - 86_500),
      invite.hostPublic,
      invite.roomId,
    ),
  );
  await assert.rejects(
    verifyRoomState(
      await token({ room: invite.roomId, state: { ...state, chat: 'x' } }, key, 'VC-STATE'),
      invite.hostPublic,
      invite.roomId,
    ),
  );
  await assert.rejects(verifyRoomState('kein.jwt', invite.hostPublic, invite.roomId));
});

test('chat deletions verify only with the host key, for this room and this purpose', async () => {
  const { invite, other } = await fixture();
  const target = { peer: crypto.randomUUID(), message: crypto.randomUUID() };
  assert.deepEqual(
    await verifyChatDeletion(
      await signChatDeletion(invite, target),
      invite.hostPublic,
      invite.roomId,
    ),
    target,
  );
  const guest = await createIdentity('Gast');
  const claims = { room: invite.roomId, ...target };
  for (const forged of [
    // A guest signs with its own session key.
    await token(claims, guest.privateKey, 'VC-CHAT-DELETE'),
    // Someone with the invitation secret uses the symmetric invitation key.
    await token(
      claims,
      new TextEncoder().encode(invite.secret),
      'VC-CHAT-DELETE',
      undefined,
      'HS256',
    ),
    // Another key pair, another room, a malformed target, another purpose.
    await signChatDeletion({ ...invite, hostPrivate: other.privateKey }, target),
    await signChatDeletion({ ...invite, roomId: crypto.randomUUID() }, target),
    await token(
      { ...claims, message: 'alle' },
      (await importJWK(invite.hostPrivate!, 'ES256')) as CryptoKey,
      'VC-CHAT-DELETE',
    ),
    await signAdmin(invite, { ...legacy, room: invite.roomId, action: 'state' }),
  ])
    await assert.rejects(verifyChatDeletion(forged, invite.hostPublic, invite.roomId));
  await assert.rejects(signChatDeletion({ ...invite, hostPrivate: undefined }, target));
});

test('chat messages have a strict shape and bounded, inert text', () => {
  const id = crypto.randomUUID();
  const valid = { type: 'chat', id, sentAt: Date.now(), text: 'Hallo' };
  assert.deepEqual(parseChatPayload(valid), valid);
  // Markup is kept as text; the interface renders it literally.
  assert.equal(
    parseChatPayload({ ...valid, text: '<img src=x onerror=1>' })?.text,
    '<img src=x onerror=1>',
  );
  assert.equal(parseChatPayload({ ...valid, text: ' a\r\nb\u0000\u0007‮ c ' })?.text, 'a\nb c');
  assert.equal(parseChatPayload({ ...valid, text: 'x'.repeat(MAX_CHAT_TEXT) })?.text.length, 2000);
  for (const bad of [
    { ...valid, text: 'x'.repeat(MAX_CHAT_TEXT + 1) },
    { ...valid, text: ' \n\t ' },
    { ...valid, text: 42 },
    // Claims about sender, name or role are forgeries; the channel identifies the sender.
    { ...valid, from: crypto.randomUUID() },
    { ...valid, name: 'Gastgeber' },
    { ...valid, role: 'host' },
    { type: 'chat', id, text: 'ohne Zeit' },
    { ...valid, type: 'chat-delete' },
    { ...valid, id: 'nachricht-1' },
    { ...valid, sentAt: '2026-12-12' },
    { ...valid, sentAt: 1.5 },
    { ...valid, sentAt: -1 },
    [valid],
    null,
    'Hallo',
  ])
    assert.equal(parseChatPayload(bad), undefined, JSON.stringify(bad));
  assert.equal(cleanChatText('x'.repeat(MAX_CHAT_TEXT + 1)), undefined);
  assert.equal(cleanChatText('⁦Text⁩'), 'Text');
});

test('chat modes and per-sender rate limits', () => {
  assert.deepEqual(
    (['all', 'host', 'off'] as const).map((mode) => [
      mayChat(mode, 'host'),
      mayChat(mode, 'guest'),
    ]),
    [
      [true, true],
      [true, false],
      [false, false],
    ],
  );
  const limit = new RateLimit(CHAT_SEND_RATE.messages, CHAT_SEND_RATE.windowMs);
  const start = 1_000_000;
  for (let i = 0; i < CHAT_SEND_RATE.messages; i++) assert.equal(limit.allow('a', start + i), true);
  assert.equal(limit.allow('a', start + 100), false);
  assert.equal(limit.allow('b', start + 100), true);
  assert.equal(limit.allow('a', start + CHAT_SEND_RATE.windowMs - 1), false);
  assert.equal(limit.allow('a', start + CHAT_SEND_RATE.windowMs + 10), true);
});

test('receivers allow more chat messages than a sender allows itself', () => {
  assert.equal(CHAT_RECEIVE_RATE.windowMs, CHAT_SEND_RATE.windowMs);
  assert.ok(CHAT_RECEIVE_RATE.messages >= 2 * CHAT_SEND_RATE.messages);
});

test('identifiers must be strings, not values that merely turn into one', async () => {
  const { invite } = await fixture();
  const guest = await createIdentity('Gast');
  const id = crypto.randomUUID();
  const hostKey = (await importJWK(invite.hostPrivate!, 'ES256')) as CryptoKey;
  const proofKey = base64url.decode(invite.secret);
  const wrap = <T extends Record<string, unknown>>(claims: T, field: keyof T) => ({
    ...claims,
    [field]: [claims[field]],
  });
  const request = {
    room: invite.roomId,
    peer: guest.id,
    session: guest.session,
    name: guest.name,
    key: guest.publicKey,
  };
  const proof = (claims: Record<string, unknown>) =>
    token(claims, proofKey, 'VC-INVITE', undefined, 'HS256');
  await verifyInvitationProof(await proof(request), invite);
  for (const field of ['peer', 'session'] as const)
    await assert.rejects(verifyInvitationProof(await proof(wrap(request, field)), invite));
  const admission = {
    ...request,
    role: 'guest',
    state: initialState(),
    roomExpiresAt: Date.now() + 60_000,
  };
  const certificate = (claims: Record<string, unknown>) => token(claims, hostKey, 'VC-ADMISSION');
  await verifyAdmission(await certificate(admission), invite.hostPublic, invite.roomId);
  for (const field of ['peer', 'session'] as const)
    await assert.rejects(
      verifyAdmission(await certificate(wrap(admission, field)), invite.hostPublic, invite.roomId),
    );
  const removal = {
    ...initialState(),
    version: 1,
    revoked: [id],
    room: invite.roomId,
    action: 'remove',
    target: id,
    accessToken: randomSecret(),
    secretHash: randomSecret(),
  };
  await verifyAdmin(await token(removal, hostKey, 'VC-ADMIN'), invite.hostPublic, invite.roomId);
  await assert.rejects(
    verifyAdmin(
      await token(wrap(removal, 'target'), hostKey, 'VC-ADMIN'),
      invite.hostPublic,
      invite.roomId,
    ),
  );
  const deletion = { room: invite.roomId, peer: id, message: crypto.randomUUID() };
  const deleting = (claims: Record<string, unknown>) => token(claims, hostKey, 'VC-CHAT-DELETE');
  await verifyChatDeletion(await deleting(deletion), invite.hostPublic, invite.roomId);
  for (const field of ['peer', 'message'] as const)
    await assert.rejects(
      verifyChatDeletion(await deleting(wrap(deletion, field)), invite.hostPublic, invite.roomId),
    );
  assert.equal(isUuid(id), true);
  for (const value of [[id], { id }, Object(id), undefined]) assert.equal(isUuid(value), false);
  assert.equal(isRoomState({ ...initialState(), revoked: [[id]] }), false);
});
