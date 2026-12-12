import { test } from 'node:test';
import assert from 'node:assert/strict';
import { SignJWT, decodeJwt, importJWK } from 'jose';
import {
  MAX_BOARD_POINTS,
  MAX_BOARD_STROKES,
  MAX_CLEARED,
  MAX_PART_POINTS,
  MAX_SNAPSHOT_PARTS,
  MAX_STROKE_POINTS,
  SNAPSHOT_PART_CHARS,
  WHITEBOARD_COLORS,
  WHITEBOARD_RECEIVE_RATE,
  WHITEBOARD_SCALE,
  WHITEBOARD_SEND_RATE,
  WHITEBOARD_WIDTHS,
  mayDraw,
  mayShareBoard,
  ownParts,
  parseOwnPart,
  parseSnapshotPart,
  parseStrokePart,
  parseStrokeRemoval,
  parseSyncRequest,
  parseWhiteboardClear,
  snapshotParts,
  type SnapshotStroke,
} from '../packages/protocol/whiteboard.ts';
import {
  createHostKeys,
  createIdentity,
  invitationProof,
  issueAdmission,
  randomSecret,
  signAdmin,
  signChatDeletion,
  signRoomState,
  signWhiteboardClear,
  verifyAdmin,
  verifyAdmission,
  verifyInvitationProof,
  verifyRoomState,
  verifyWhiteboardClear,
} from '../packages/protocol/crypto.ts';
import {
  initialState,
  isRoomState,
  roomState,
  sameState,
  whiteboardMode,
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
const legacy: RoomState = { version: 3, locked: false, ended: false, revoked: [] };
async function token(
  payload: Record<string, unknown>,
  key: CryptoKey | Uint8Array,
  typ: string,
  alg = 'ES256',
) {
  const iat = Math.floor(Date.now() / 1000);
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
const stroke = (points = [10, 20, 30, 40]) => ({
  type: 'wb-stroke',
  id: crypto.randomUUID(),
  part: 0,
  color: 1,
  width: 0,
  points,
});
const snapshotStroke = (points = [1, 2, 3, 4]): SnapshotStroke => ({
  author: crypto.randomUUID(),
  id: crypto.randomUUID(),
  color: 2,
  width: 1,
  points,
});

test('the whiteboard mode is part of the signed room state; older states mean "everybody draws"', async () => {
  assert.equal(whiteboardMode(legacy), 'all');
  for (const whiteboard of ['all', 'host', 'off'])
    assert.equal(isRoomState({ ...legacy, whiteboard }), true);
  for (const whiteboard of ['alle', null, 1, true])
    assert.equal(isRoomState({ ...legacy, whiteboard }), false, String(whiteboard));
  assert.ok(!('whiteboard' in roomState(legacy)));
  assert.deepEqual(roomState({ ...legacy, whiteboard: 'off' }), { ...legacy, whiteboard: 'off' });
  assert.equal(sameState(legacy, { ...legacy, whiteboard: 'all' }), true);
  assert.equal(sameState(legacy, { ...legacy, whiteboard: 'host' }), false);

  const { invite } = await fixture();
  const base = { ...legacy, room: invite.roomId, version: 4 };
  const command = await verifyAdmin(
    await signAdmin(invite, { ...base, action: 'whiteboard', whiteboard: 'host' }),
    invite.hostPublic,
    invite.roomId,
  );
  assert.equal(command.whiteboard, 'host');
  for (const bad of [
    { ...base, action: 'whiteboard' },
    { ...base, action: 'whiteboard', whiteboard: 'everyone' },
    { ...base, action: 'chat', chat: 'all', whiteboard: 'nobody' },
  ])
    await assert.rejects(
      verifyAdmin(
        await signAdmin(invite, bad as unknown as AdminCommand),
        invite.hostPublic,
        invite.roomId,
      ),
      JSON.stringify(bad),
    );
  // Certificates and the stored signed state carry the mode.
  const state: RoomState = { ...legacy, whiteboard: 'off' };
  const guest = await createIdentity('Gast');
  const request = await verifyInvitationProof(await invitationProof(invite, guest), invite);
  const admission = await verifyAdmission(
    await issueAdmission(invite, request, 'guest', state, Date.now() + 60_000),
    invite.hostPublic,
    invite.roomId,
  );
  assert.equal(whiteboardMode(admission.state), 'off');
  assert.deepEqual(
    await verifyRoomState(await signRoomState(invite, state), invite.hostPublic, invite.roomId),
    state,
  );
});

test('a whiteboard clear verifies only with the host key, for this room and this purpose', async () => {
  const { invite, other } = await fixture();
  const signed = await signWhiteboardClear(invite);
  const { id } = await verifyWhiteboardClear(signed, invite.hostPublic, invite.roomId);
  // Each clear has its own ID, so receivers can apply it once.
  assert.equal(id, decodeJwt(signed).jti);
  assert.notEqual(
    (
      await verifyWhiteboardClear(
        await signWhiteboardClear(invite),
        invite.hostPublic,
        invite.roomId,
      )
    ).id,
    id,
  );
  const guest = await createIdentity('Gast');
  const claims = { room: invite.roomId };
  const pieces = signed.split('.');
  pieces[1] = Buffer.from(JSON.stringify({ ...decodeJwt(signed), room: 'x' })).toString(
    'base64url',
  );
  for (const [label, forged] of Object.entries({
    'guest key': await token(claims, guest.privateKey, 'VC-WB-CLEAR'),
    'invitation secret': await token(
      claims,
      new TextEncoder().encode(invite.secret),
      'VC-WB-CLEAR',
      'HS256',
    ),
    'other host key': await signWhiteboardClear({ ...invite, hostPrivate: other.privateKey }),
    'other room': await signWhiteboardClear({ ...invite, roomId: crypto.randomUUID() }),
    'chat deletion': await signChatDeletion(invite, {
      peer: crypto.randomUUID(),
      message: crypto.randomUUID(),
    }),
    'admin command': await signAdmin(invite, { ...legacy, room: invite.roomId, action: 'state' }),
    'room state': await signRoomState(invite, legacy),
    tampered: pieces.join('.'),
    'not a token': 'kein.jwt',
  }))
    await assert.rejects(
      verifyWhiteboardClear(forged, invite.hostPublic, invite.roomId),
      undefined,
      label,
    );
  // A host key from the same room is required, not just any well-formed signature.
  const key = (await importJWK(invite.hostPrivate!, 'ES256')) as CryptoKey;
  await verifyWhiteboardClear(
    await token(claims, key, 'VC-WB-CLEAR'),
    invite.hostPublic,
    invite.roomId,
  );
  await assert.rejects(signWhiteboardClear({ roomId: invite.roomId }));
});

test('strokes have a strict shape, palette colours, fixed widths and bounded board coordinates', () => {
  const valid = stroke([0, 0, WHITEBOARD_SCALE, WHITEBOARD_SCALE]);
  assert.deepEqual(parseStrokePart(valid), valid);
  const longest = stroke(Array.from({ length: 2 * MAX_PART_POINTS }, (_, i) => i));
  assert.equal(parseStrokePart(longest)?.points.length, 2 * MAX_PART_POINTS);
  assert.equal(parseStrokePart({ ...valid, part: MAX_STROKE_POINTS - 1 })?.part, 999);
  for (const index of WHITEBOARD_COLORS.keys())
    assert.ok(parseStrokePart({ ...valid, color: index }));
  for (const index of WHITEBOARD_WIDTHS.keys())
    assert.ok(parseStrokePart({ ...valid, width: index }));
  for (const [label, bad] of Object.entries({
    // The channel identifies the author; a claimed one makes the message a forgery.
    author: { ...valid, author: crypto.randomUUID() },
    from: { ...valid, from: crypto.randomUUID() },
    role: { ...valid, role: 'host' },
    'missing part': { type: 'wb-stroke', id: valid.id, color: 1, width: 0, points: [1, 2] },
    'other type': { ...valid, type: 'wb-remove' },
    'id not a UUID': { ...valid, id: 'strich-1' },
    'id in array': { ...valid, id: [valid.id] },
    'negative part': { ...valid, part: -1 },
    'fractional part': { ...valid, part: 0.5 },
    'too many parts': { ...valid, part: MAX_STROKE_POINTS },
    'part as text': { ...valid, part: '0' },
    'free colour': { ...valid, color: '#ff00ff' },
    'colour out of range': { ...valid, color: WHITEBOARD_COLORS.length },
    'negative colour': { ...valid, color: -1 },
    'free width': { ...valid, width: 200 },
    'width out of range': { ...valid, width: WHITEBOARD_WIDTHS.length },
    'no points': { ...valid, points: [] },
    'odd coordinates': { ...valid, points: [1, 2, 3] },
    'too many points': stroke(Array.from({ length: 2 * MAX_PART_POINTS + 2 }, () => 5)),
    'negative coordinate': { ...valid, points: [-1, 5] },
    'coordinate too large': { ...valid, points: [5, WHITEBOARD_SCALE + 1] },
    'fractional coordinate': { ...valid, points: [0.5, 5] },
    'coordinate as text': { ...valid, points: ['5', 5] },
    'nested points': { ...valid, points: [[5, 5]] },
    'points not a list': { ...valid, points: { 0: 5, 1: 5 } },
    'null coordinate': { ...valid, points: [null, 5] },
  }))
    assert.equal(parseStrokePart(bad), undefined, label);
  for (const bad of [null, 'wb-stroke', [valid], 42]) assert.equal(parseStrokePart(bad), undefined);
});

test('removals, snapshot requests and clears have strict shapes as well', () => {
  const id = crypto.randomUUID();
  assert.deepEqual(parseStrokeRemoval({ type: 'wb-remove', id }), { type: 'wb-remove', id });
  assert.equal(parseStrokeRemoval({ type: 'wb-remove', id, author: id }), undefined);
  assert.equal(parseStrokeRemoval({ type: 'wb-remove', id: 'alle' }), undefined);
  assert.equal(parseStrokeRemoval({ type: 'wb-sync', id }), undefined);
  assert.deepEqual(parseSyncRequest({ type: 'wb-sync', id }), { type: 'wb-sync', id });
  assert.equal(parseSyncRequest({ type: 'wb-sync', id, since: 0 }), undefined);
  assert.equal(parseSyncRequest({ type: 'wb-sync' }), undefined);
  assert.deepEqual(parseWhiteboardClear({ type: 'wb-clear', token: 'a.b.c' }), {
    type: 'wb-clear',
    token: 'a.b.c',
  });
  assert.equal(parseWhiteboardClear({ type: 'wb-clear', token: 'x'.repeat(8000) }), undefined);
  assert.equal(parseWhiteboardClear({ type: 'wb-clear', token: 1 }), undefined);
  assert.equal(parseWhiteboardClear({ type: 'wb-clear', token: 'a', role: 'host' }), undefined);
});

test('snapshot parts are validated like live strokes; one bad stroke invalidates the part', () => {
  const request = crypto.randomUUID();
  const valid = {
    type: 'wb-snapshot',
    request,
    part: 0,
    done: true,
    strokes: [snapshotStroke(), snapshotStroke([5, 5])],
    cleared: [crypto.randomUUID()],
  };
  assert.deepEqual(parseSnapshotPart(valid), valid);
  const long = snapshotStroke(Array.from({ length: 2 * MAX_STROKE_POINTS }, () => 7));
  assert.ok(parseSnapshotPart({ ...valid, strokes: [long] }));
  for (const [label, bad] of Object.entries({
    'extra field': { ...valid, from: crypto.randomUUID() },
    'request not a UUID': { ...valid, request: 'eins' },
    'part too high': { ...valid, part: MAX_SNAPSHOT_PARTS },
    'negative part': { ...valid, part: -1 },
    'done as text': { ...valid, done: 'ja' },
    'strokes not a list': { ...valid, strokes: {} },
    'too many strokes': {
      ...valid,
      strokes: Array.from({ length: MAX_BOARD_STROKES + 1 }, () => snapshotStroke()),
    },
    'stroke too long': {
      ...valid,
      strokes: [snapshotStroke(Array.from({ length: 2 * MAX_STROKE_POINTS + 2 }, () => 7))],
    },
    'stroke without author': { ...valid, strokes: [{ ...snapshotStroke(), author: undefined }] },
    'stroke with author name': { ...valid, strokes: [{ ...snapshotStroke(), name: 'Gastgeber' }] },
    'stroke with free colour': { ...valid, strokes: [{ ...snapshotStroke(), color: '#000' }] },
    'stroke with free width': { ...valid, strokes: [{ ...snapshotStroke(), width: 3 }] },
    'stroke off the board': { ...valid, strokes: [snapshotStroke([1, WHITEBOARD_SCALE + 1])] },
    'cleared not UUIDs': { ...valid, cleared: ['alles'] },
    'too many cleared': {
      ...valid,
      cleared: Array.from({ length: MAX_CLEARED + 1 }, () => crypto.randomUUID()),
    },
  }))
    assert.equal(parseSnapshotPart(bad), undefined, label);
});

test('a full board fits into a bounded number of snapshot parts that each fit into one message', () => {
  // The worst case: every coordinate has five digits, the board is at its point cap.
  const strokes: SnapshotStroke[] = [];
  for (let points = 0; points < MAX_BOARD_POINTS; points += MAX_STROKE_POINTS)
    strokes.push(
      snapshotStroke(Array.from({ length: 2 * MAX_STROKE_POINTS }, () => WHITEBOARD_SCALE)),
    );
  const cleared = Array.from({ length: 40 }, () => crypto.randomUUID());
  const request = crypto.randomUUID();
  const parts = snapshotParts(strokes, cleared, request);
  assert.ok(parts.length > 1 && parts.length <= MAX_SNAPSHOT_PARTS, String(parts.length));
  for (const [index, part] of parts.entries()) {
    const text = JSON.stringify(part);
    assert.ok(text.length <= SNAPSHOT_PART_CHARS, `${text.length}`);
    assert.deepEqual(parseSnapshotPart(JSON.parse(text)), part);
    assert.equal(part.part, index);
    assert.equal(part.done, index === parts.length - 1);
    assert.equal(part.cleared.length, index === 0 ? MAX_CLEARED : 0);
  }
  assert.deepEqual(
    parts.flatMap((p) => p.strokes),
    strokes,
  );
  // Many small strokes up to the stroke cap fit as well.
  const many = Array.from({ length: MAX_BOARD_STROKES }, () => snapshotStroke());
  const small = snapshotParts(many, [], request);
  assert.ok(small.length <= MAX_SNAPSHOT_PARTS);
  assert.equal(small.flatMap((p) => p.strokes).length, MAX_BOARD_STROKES);
  // An empty board is one empty, final part.
  assert.deepEqual(snapshotParts([], [], request), [
    { type: 'wb-snapshot', request, part: 0, done: true, strokes: [], cleared: [] },
  ]);
});

test('drawing rights per mode, snapshot trust and rate headroom', () => {
  assert.deepEqual(
    (['all', 'host', 'off'] as const).map((mode) => [
      mayDraw(mode, 'host'),
      mayDraw(mode, 'guest'),
    ]),
    [
      [true, true],
      [true, false],
      [false, false],
    ],
  );
  // Snapshots attribute strokes on the sender's word: from guests only while all may draw.
  assert.deepEqual(
    (['all', 'host', 'off'] as const).map((mode) => [
      mayShareBoard(mode, 'host'),
      mayShareBoard(mode, 'guest'),
    ]),
    [
      [true, true],
      [true, false],
      [true, false],
    ],
  );
  assert.equal(WHITEBOARD_RECEIVE_RATE.windowMs, WHITEBOARD_SEND_RATE.windowMs);
  assert.ok(WHITEBOARD_RECEIVE_RATE.messages >= 2 * WHITEBOARD_SEND_RATE.messages);
  // A sender flushing every 80 ms stays within its own limit.
  assert.ok(WHITEBOARD_SEND_RATE.windowMs / 80 <= WHITEBOARD_SEND_RATE.messages);
  assert.equal(initialState().whiteboard, undefined);
});

test('own-stroke lists name no author and are validated like snapshots', () => {
  const own = { id: crypto.randomUUID(), color: 0, width: 1, points: [1, 2, 3, 4], next: 0 };
  const valid = {
    type: 'wb-own',
    part: 0,
    done: true,
    strokes: [own, { ...own, id: crypto.randomUUID(), next: 3 }],
    cleared: [crypto.randomUUID()],
  };
  assert.deepEqual(parseOwnPart(valid), valid);
  const { next: _next, ...withoutNext } = own;
  for (const [label, bad] of Object.entries({
    // The channel names the author; a list that names one is a forgery.
    'author in list': { ...valid, author: crypto.randomUUID() },
    'author in stroke': { ...valid, strokes: [{ ...own, author: crypto.randomUUID() }] },
    'request field': { ...valid, request: crypto.randomUUID() },
    'other type': { ...valid, type: 'wb-snapshot' },
    'negative next': { ...valid, strokes: [{ ...own, next: -1 }] },
    'next too high': { ...valid, strokes: [{ ...own, next: MAX_STROKE_POINTS }] },
    'fractional next': { ...valid, strokes: [{ ...own, next: 1.5 }] },
    'missing next': { ...valid, strokes: [withoutNext] },
    'stroke too long': {
      ...valid,
      strokes: [{ ...own, points: Array.from({ length: 2 * MAX_STROKE_POINTS + 2 }, () => 1) }],
    },
    'free colour': { ...valid, strokes: [{ ...own, color: '#000' }] },
    'too many cleared': {
      ...valid,
      cleared: Array.from({ length: MAX_CLEARED + 1 }, () => crypto.randomUUID()),
    },
    'part too high': { ...valid, part: MAX_SNAPSHOT_PARTS },
  }))
    assert.equal(parseOwnPart(bad), undefined, label);
  // Own strokes up to the board cap fit into bounded parts below the message limit.
  const strokes = Array.from({ length: MAX_BOARD_POINTS / MAX_STROKE_POINTS }, () => ({
    ...own,
    id: crypto.randomUUID(),
    points: Array.from({ length: 2 * MAX_STROKE_POINTS }, () => WHITEBOARD_SCALE),
  }));
  const parts = ownParts(strokes, []);
  assert.ok(parts.length > 1 && parts.length <= MAX_SNAPSHOT_PARTS);
  for (const part of parts) {
    assert.ok(JSON.stringify(part).length <= SNAPSHOT_PART_CHARS);
    assert.deepEqual(parseOwnPart(JSON.parse(JSON.stringify(part))), part);
  }
  assert.deepEqual(
    parts.flatMap((p) => p.strokes),
    strokes,
  );
});
