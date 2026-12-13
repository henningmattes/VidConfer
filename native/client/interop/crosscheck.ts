// Cross-checks the Rust port (crates/vidconfer-protocol) against packages/protocol.
//
// Run from the repository root (needs the root node_modules for jose and tsx):
//   node --import tsx native/client/interop/crosscheck.ts
//
// 1. TypeScript creates a room invitation, identities and valid as well as manipulated
//    tokens (admissions, signals, renewals, admin commands with the newer room settings,
//    chat deletions, mute requests, whiteboard clears) plus chat payloads, whiteboard
//    messages and ICE server lists; the Rust example `crosscheck` must accept exactly the
//    valid ones, and it must split whiteboard snapshots into exactly the same parts.
// 2. Rust creates an identity, an invitation proof, a host-issued admission, signals, a
//    renewal proof, admin commands, a chat deletion, mute requests and a whiteboard clear;
//    TypeScript must accept all of them.
//
// VIDCONFER_CROSSCHECK_RELEASE=1 builds the Rust helper with the release profile.
import { spawnSync } from 'node:child_process';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';
import assert from 'node:assert/strict';
import { SignJWT, importJWK, base64url } from 'jose';
import {
  cleanName,
  type Invite,
  type RoomState,
  type Signal,
  type AdminCommand,
} from '../../../packages/protocol/index.ts';
import {
  createHostKeys,
  createIdentity,
  invitationProof,
  inviteUrl,
  issueAdmission,
  parseInvite,
  randomSecret,
  secretHash,
  signAdmin,
  signChatDeletion,
  signMute,
  signPossession,
  signRenewal,
  signRoomState,
  signSignal,
  signWhiteboardClear,
  verifyAdmin,
  verifyAdmission,
  verifyChatDeletion,
  verifyInvitationProof,
  verifyMute,
  verifyPossession,
  verifyRenewal,
  verifyRoomState,
  verifySignal,
  verifyWhiteboardClear,
} from '../../../packages/protocol/crypto.ts';
import { parseChatPayload } from '../../../packages/protocol/chat.ts';
import {
  MAX_BOARD_STROKES,
  MAX_CLEARED,
  MAX_PART_POINTS,
  MAX_SNAPSHOT_PARTS,
  MAX_STROKE_POINTS,
  WHITEBOARD_SCALE,
  ownParts,
  parseOwnPart,
  parseSnapshotPart,
  parseStrokePart,
  parseStrokeRemoval,
  parseSyncRequest,
  parseWhiteboardClear,
  snapshotParts,
} from '../../../packages/protocol/whiteboard.ts';

const here = dirname(fileURLToPath(import.meta.url));
const workspace = resolve(here, '..');
const origin = 'http://localhost:4411';
// P-256 group order; ECDSA signatures with s > n/2 are "high-S" (WebCrypto does not normalize).
const ORDER = BigInt('0xFFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551');

function highS(token: string): boolean {
  const signature = base64url.decode(token.split('.')[2]);
  const s = BigInt('0x' + Buffer.from(signature.slice(32)).toString('hex'));
  return s > ORDER / 2n;
}

function rust(request: object): any {
  const result = spawnSync(
    'cargo',
    [
      'run',
      '-q',
      ...(process.env.VIDCONFER_CROSSCHECK_RELEASE === '1' ? ['--release'] : []),
      '-p',
      'vidconfer-protocol',
      '--example',
      'crosscheck',
    ],
    { cwd: workspace, input: JSON.stringify(request), encoding: 'utf8', shell: false, maxBuffer: 64 << 20 },
  );
  if (result.status !== 0) throw new Error(`Rust crosscheck failed: ${result.error ?? ''} ${result.stderr}`);
  return JSON.parse(result.stdout);
}

const state: RoomState = { version: 0, locked: false, ended: false, revoked: [] };
const host = await createHostKeys();
const invite: Invite = {
  roomId: crypto.randomUUID(),
  secret: randomSecret(),
  accessToken: randomSecret(),
  hostPublic: host.publicKey,
  hostPrivate: host.privateKey,
  hostToken: randomSecret(),
};
const hostLink = inviteUrl(invite, origin, true);
const guestLink = inviteUrl(invite, origin);
const alice = await createIdentity('Alice');
const bob = await createIdentity('Bob');
const aliceRequest = await verifyInvitationProof(await invitationProof(invite, alice), invite);
const certificate = await issueAdmission(invite, aliceRequest, 'guest', state, Date.now() + 60_000);
const admission = await verifyAdmission(certificate, invite.hostPublic, invite.roomId);
const time = Math.floor(Date.now() / 1000);
const hostKey = await importJWK(invite.hostPrivate!, 'ES256');
const expired = await new SignJWT({ ...admission })
  .setProtectedHeader({ alg: 'ES256', typ: 'VC-ADMISSION' })
  .setIssuedAt(time - 200)
  .setNotBefore(time - 200)
  .setExpirationTime(time - 100)
  .sign(hostKey);
const future = await new SignJWT({ ...admission })
  .setProtectedHeader({ alg: 'ES256', typ: 'VC-ADMISSION' })
  .setIssuedAt(time + 120)
  .setNotBefore(time + 120)
  .setExpirationTime(time + 240)
  .sign(hostKey);
const forged = await new SignJWT({ ...admission, role: 'host' })
  .setProtectedHeader({ alg: 'HS256', typ: 'VC-ADMISSION' })
  .sign(base64url.decode(invite.secret));
const otherHost = await createHostKeys();
const fromOtherHost = await issueAdmission(
  { ...invite, hostPublic: otherHost.publicKey, hostPrivate: otherHost.privateKey },
  aliceRequest,
  'guest',
  state,
  Date.now() + 60_000,
);
const unicodeName = await issueAdmission(
  invite,
  { ...aliceRequest, name: cleanName('  Zoë 😀 Müller-Lüdenscheidt\u0007 ') },
  'guest',
  state,
  Date.now() + 60_000,
);
const scriptName = await issueAdmission(
  invite,
  { ...aliceRequest, name: '<script>alert(1)</script>' },
  'guest',
  state,
  Date.now() + 60_000,
);
const tamper = (token: string, edit: (payload: any) => void) => {
  const parts = token.split('.');
  const payload = JSON.parse(Buffer.from(parts[1], 'base64url').toString());
  edit(payload);
  parts[1] = Buffer.from(JSON.stringify(payload)).toString('base64url');
  return parts.join('.');
};

const base = {
  room: invite.roomId,
  from: alice.id,
  to: bob.id,
  fromSession: alice.session,
  toSession: bob.session,
};
const goodSignals: Signal[] = [];
for (let sequence = 1; sequence <= 32; sequence++) {
  if (sequence % 3 === 1) goodSignals.push({ ...base, sequence, hello: true });
  else if (sequence % 3 === 2)
    goodSignals.push({
      ...base,
      sequence,
      description: {
        type: sequence % 2 ? 'offer' : 'answer',
        sdp: 'v=0\r\no=- 46 2 IN IP4 127.0.0.1\r\na=fingerprint:sha-256 AB:CD:EF:01\r\n',
      },
      streams: [{ id: 'cam-1', kind: 'camera', label: 'Kamera', muted: sequence % 4 === 0 }],
    });
  else
    goodSignals.push({
      ...base,
      sequence,
      candidate: {
        candidate: 'candidate:842163049 1 udp 1677729535 192.0.2.7 46154 typ srflx ufrag Xy1z',
        sdpMid: '0',
        sdpMLineIndex: 0,
        usernameFragment: 'Xy1z',
      },
    });
}
const goodTokens = await Promise.all(goodSignals.map((s) => signSignal(alice, s)));
const recipient = { id: bob.id, session: bob.session };
const signalCase = (name: string, token: string, expect: boolean) => ({
  name,
  kind: 'signal',
  token,
  certificate,
  recipient,
  expect,
});
const lock: AdminCommand = { ...state, version: 1, room: invite.roomId, action: 'lock', locked: true };
const remove: AdminCommand = {
  ...state,
  version: 2,
  revoked: [bob.id],
  room: invite.roomId,
  action: 'remove',
  target: bob.id,
  accessToken: randomSecret(),
  secretHash: await secretHash(randomSecret()),
};
const waiting: AdminCommand = { ...lock, action: 'waiting-room', waitingRoom: true };
const chatHost: AdminCommand = { ...lock, action: 'chat', chat: 'host' };
const chatId = crypto.randomUUID();
const challenge = randomSecret();
const rotate: AdminCommand = {
  ...lock,
  action: 'rotate',
  accessToken: randomSecret(),
  secretHash: await secretHash(randomSecret()),
};
const deletion = await signChatDeletion(invite, { peer: alice.id, message: chatId });
const muteBob = await signMute(invite, { peer: bob.id, session: bob.session });
const goodChat = { type: 'chat', id: chatId, sentAt: Date.now(), text: ' Hallo\r\nWelt‮ ' };
// [name, payload, accepted by parseChatPayload]
const chatPayloads: [string, unknown, boolean][] = [
  ['ok', goodChat, true],
  ['with name', { ...goodChat, name: 'Gastgeber' }, false],
  ['with role', { ...goodChat, role: 'host' }, false],
  ['bad id', { ...goodChat, id: 'x' }, false],
  ['zero time', { ...goodChat, sentAt: 0 }, false],
  ['blank text', { ...goodChat, text: ' ⁦ ' }, false],
  ['too long', { ...goodChat, text: 'x'.repeat(2001) }, false],
  ['max length', { ...goodChat, text: '😀'.repeat(1000) }, true],
];
// [name, iceServers, accepted by checkIceServers]
const iceLists: [string, RTCIceServer[], boolean][] = [
  ['stun', [{ urls: 'stun:stun.example.org:3478' }], true],
  [
    'stun and turn',
    [
      { urls: ['stun:stun.example.org'] },
      { urls: ['turn:t.example.org:3478?transport=udp', 'turns:t.example.org:5349'], username: '1:x', credential: 'c' },
    ],
    true,
  ],
  ['turn without credential', [{ urls: 'turn:t.example.org' }], false],
  ['stun with credential', [{ urls: 'stun:s.example.org', username: 'u', credential: 'c' }], false],
  ['mixed schemes', [{ urls: ['stun:s.example.org', 'turn:t.example.org'], username: 'u', credential: 'c' }], false],
  ['other scheme', [{ urls: 'https://relay.example.org' }], false],
];
// Whiteboard messages: [name, payload]; the expectation is TypeScript's own verdict.
const uuid = () => crypto.randomUUID();
const wbStroke = { type: 'wb-stroke', id: uuid(), part: 0, color: 2, width: 1, points: [0, 0, 5000, 2500, WHITEBOARD_SCALE, WHITEBOARD_SCALE] };
const snapStroke = (points: number[] = [1, 2, 3, 4]) => ({ author: uuid(), id: uuid(), color: 4, width: 0, points });
const ownStroke = (points: number[] = [9, 8, 7, 6], next = 0) => ({ id: uuid(), color: 3, width: 1, points, next });
const wbSnapshot = { type: 'wb-snapshot', request: uuid(), part: 1, done: false, strokes: [snapStroke(), snapStroke([5, 5])], cleared: [uuid()] };
const wbOwn = { type: 'wb-own', part: 0, done: true, strokes: [ownStroke(), ownStroke([1, 1, 2, 2], 4)], cleared: [] };
const wbPayloads: [string, unknown][] = [
  ['stroke ok', wbStroke],
  ['stroke 64 points', { ...wbStroke, points: Array.from({ length: 2 * MAX_PART_POINTS }, (_, i) => i * 7) }],
  ['stroke 65 points', { ...wbStroke, points: Array.from({ length: 2 * MAX_PART_POINTS + 2 }, () => 3) }],
  ['stroke last part', { ...wbStroke, part: MAX_STROKE_POINTS - 1 }],
  ['stroke part too high', { ...wbStroke, part: MAX_STROKE_POINTS }],
  ['stroke float integer', JSON.parse(JSON.stringify(wbStroke).replace('"part":0', '"part":2.0'))],
  ['stroke exponent coordinate', JSON.parse(JSON.stringify(wbStroke).replace('[0,0,', '[1e3,0,'))],
  ['stroke fractional coordinate', { ...wbStroke, points: [0.5, 1] }],
  ['stroke coordinate too large', { ...wbStroke, points: [1, WHITEBOARD_SCALE + 1] }],
  ['stroke negative coordinate', { ...wbStroke, points: [-1, 1] }],
  ['stroke odd points', { ...wbStroke, points: [1, 2, 3] }],
  ['stroke no points', { ...wbStroke, points: [] }],
  ['stroke text coordinate', { ...wbStroke, points: ['1', 2] }],
  ['stroke with author', { ...wbStroke, author: uuid() }],
  ['stroke with role', { ...wbStroke, role: 'host' }],
  ['stroke colour 5', { ...wbStroke, color: 5 }],
  ['stroke free colour', { ...wbStroke, color: '#ff0000' }],
  ['stroke width 2', { ...wbStroke, width: 2 }],
  ['stroke bad id', { ...wbStroke, id: 'strich' }],
  ['stroke upper-case id', { ...wbStroke, id: wbStroke.id.toUpperCase() }],
  ['remove ok', { type: 'wb-remove', id: uuid() }],
  ['remove with author', { type: 'wb-remove', id: uuid(), author: uuid() }],
  ['sync ok', { type: 'wb-sync', id: uuid() }],
  ['sync with since', { type: 'wb-sync', id: uuid(), since: 0 }],
  ['clear ok', { type: 'wb-clear', token: 'a.b.c' }],
  ['clear token too long', { type: 'wb-clear', token: 'x'.repeat(8000) }],
  ['clear token longest', { type: 'wb-clear', token: 'x'.repeat(7999) }],
  ['clear token umlauts', { type: 'wb-clear', token: 'ä'.repeat(7999) }],
  ['clear token emoji', { type: 'wb-clear', token: '😀'.repeat(4000) }],
  ['snapshot ok', wbSnapshot],
  ['snapshot long stroke', { ...wbSnapshot, strokes: [snapStroke(Array.from({ length: 2 * MAX_STROKE_POINTS }, () => 7))] }],
  ['snapshot stroke too long', { ...wbSnapshot, strokes: [snapStroke(Array.from({ length: 2 * MAX_STROKE_POINTS + 2 }, () => 7))] }],
  ['snapshot too many strokes', { ...wbSnapshot, strokes: Array.from({ length: MAX_BOARD_STROKES + 1 }, () => snapStroke([1, 1])) }],
  ['snapshot part 31', { ...wbSnapshot, part: MAX_SNAPSHOT_PARTS - 1 }],
  ['snapshot part 32', { ...wbSnapshot, part: MAX_SNAPSHOT_PARTS }],
  ['snapshot done text', { ...wbSnapshot, done: 'true' }],
  ['snapshot stroke with name', { ...wbSnapshot, strokes: [{ ...snapStroke(), name: 'Gastgeber' }] }],
  ['snapshot 16 cleared', { ...wbSnapshot, cleared: Array.from({ length: MAX_CLEARED }, uuid) }],
  ['snapshot 17 cleared', { ...wbSnapshot, cleared: Array.from({ length: MAX_CLEARED + 1 }, uuid) }],
  ['snapshot without request', { ...wbSnapshot, request: undefined }],
  ['own ok', wbOwn],
  ['own with author', { ...wbOwn, author: uuid() }],
  ['own stroke with author', { ...wbOwn, strokes: [{ ...ownStroke(), author: uuid() }] }],
  ['own next too high', { ...wbOwn, strokes: [ownStroke([1, 1], MAX_STROKE_POINTS)] }],
  ['own with request', { ...wbOwn, request: uuid() }],
  ['unknown wb type', { type: 'wb-undo', id: uuid() }],
];
const wbParse = (payload: any) =>
  ({
    'wb-stroke': parseStrokePart,
    'wb-remove': parseStrokeRemoval,
    'wb-sync': parseSyncRequest,
    'wb-clear': parseWhiteboardClear,
    'wb-snapshot': parseSnapshotPart,
    'wb-own': parseOwnPart,
  })[payload?.type as string]?.(payload);
const wbClear = await signWhiteboardClear(invite);
// Snapshot splitting: a board at its point cap with five-digit coordinates, and many small
// strokes; Rust must produce byte-identical parts.
const fullBoard = Array.from({ length: 40 }, () => snapStroke(Array.from({ length: 2 * MAX_STROKE_POINTS }, (_, i) => (i * 37) % (WHITEBOARD_SCALE + 1))));
const manySmall = Array.from({ length: MAX_BOARD_STROKES }, () => snapStroke([1, 2, 3, 4]));
const clearedIds = Array.from({ length: 20 }, uuid);
const ownFull = Array.from({ length: 40 }, (_, k) => ownStroke(Array.from({ length: 2 * MAX_STROKE_POINTS }, () => WHITEBOARD_SCALE), k % 3));
const partCases = [
  { name: 'wb parts full board', kind: 'wbParts', strokes: fullBoard, cleared: clearedIds, request: uuid(), own: false, expect: true },
  { name: 'wb parts many small', kind: 'wbParts', strokes: manySmall, cleared: [], request: uuid(), own: false, expect: true },
  { name: 'wb parts empty', kind: 'wbParts', strokes: [], cleared: [], request: uuid(), own: false, expect: true },
  { name: 'wb own parts full', kind: 'wbParts', strokes: ownFull, cleared: clearedIds.slice(0, 3), own: true, expect: true },
];
const cases = [
  { name: 'proof ok', kind: 'invitationProof', token: await invitationProof(invite, alice), expect: true },
  {
    name: 'proof rotated secret',
    kind: 'invitationProof',
    token: await invitationProof({ ...invite, secret: randomSecret() }, alice),
    expect: false,
  },
  {
    name: 'proof other room',
    kind: 'invitationProof',
    token: await invitationProof({ ...invite, roomId: crypto.randomUUID() }, alice),
    expect: false,
  },
  { name: 'admission ok', kind: 'admission', token: certificate, expect: true },
  { name: 'admission unicode name', kind: 'admission', token: unicodeName, expect: true },
  { name: 'admission script name', kind: 'admission', token: scriptName, expect: true },
  { name: 'admission other host', kind: 'admission', token: fromOtherHost, expect: false },
  { name: 'admission HS256 forgery', kind: 'admission', token: forged, expect: false },
  { name: 'admission expired', kind: 'admission', token: expired, expect: false },
  { name: 'admission expired is renewable', kind: 'renewableAdmission', token: expired, expect: true },
  { name: 'admission not yet valid', kind: 'admission', token: future, expect: false },
  {
    name: 'admission bad signature',
    kind: 'admission',
    token: certificate.slice(0, -2) + (certificate.endsWith('AA') ? 'BB' : 'AA'),
    expect: false,
  },
  {
    name: 'admission payload changed',
    kind: 'admission',
    token: tamper(certificate, (p) => (p.role = 'host')),
    expect: false,
  },
  ...goodTokens.map((t, i) => signalCase(`signal ${i + 1}`, t, true)),
  signalCase('signal signed by bob', await signSignal(bob, goodSignals[1]), false),
  signalCase('signal wrong recipient', await signSignal(alice, { ...goodSignals[1], to: crypto.randomUUID() }), false),
  signalCase('signal wrong session', await signSignal(alice, { ...goodSignals[1], fromSession: crypto.randomUUID() }), false),
  signalCase('signal wrong room', await signSignal(alice, { ...goodSignals[1], room: crypto.randomUUID() }), false),
  signalCase(
    'signal sdp changed',
    tamper(goodTokens[1], (p) => (p.description.sdp = p.description.sdp.replace('AB:CD', '12:34'))),
    false,
  ),
  signalCase(
    'signal without fingerprint',
    await signSignal(alice, { ...goodSignals[1], description: { type: 'offer', sdp: 'v=0\r\n' } }),
    false,
  ),
  signalCase('signal hello and description', await signSignal(alice, { ...goodSignals[1], hello: true }), false),
  signalCase('signal sequence 0', await signSignal(alice, { ...goodSignals[0], sequence: 0 }), false),
  signalCase(
    'signal seven streams',
    await signSignal(alice, {
      ...goodSignals[1],
      streams: Array.from({ length: 7 }, (_, i) => ({ id: `s${i}`, kind: 'camera' as const, label: 'x', muted: false })),
    }),
    false,
  ),
  signalCase(
    'signal candidate changed',
    tamper(goodTokens[2], (p) => (p.candidate.candidate += ' tampered')),
    false,
  ),
  { name: 'renewal ok (expired certificate)', kind: 'renewal', token: await signRenewal(alice, invite.roomId), certificate: expired, expect: true },
  { name: 'renewal by bob', kind: 'renewal', token: await signRenewal(bob, invite.roomId), certificate: expired, expect: false },
  { name: 'admin lock', kind: 'admin', token: await signAdmin(invite, lock), expect: true },
  { name: 'admin remove', kind: 'admin', token: await signAdmin(invite, remove), expect: true },
  { name: 'admin other room', kind: 'admin', token: await signAdmin(invite, { ...lock, room: crypto.randomUUID() }), expect: false },
  { name: 'certificate is no admin command', kind: 'admin', token: certificate, expect: false },
  { name: 'admin waiting room', kind: 'admin', token: await signAdmin(invite, waiting), expect: true },
  { name: 'admin chat mode', kind: 'admin', token: await signAdmin(invite, chatHost), expect: true },
  {
    name: 'admin chat without mode',
    kind: 'admin',
    token: await signAdmin(invite, { ...chatHost, chat: undefined }),
    expect: false,
  },
  {
    name: 'admin whiteboard mode',
    kind: 'admin',
    token: await signAdmin(invite, { ...lock, action: 'whiteboard', whiteboard: 'host' }),
    expect: true,
  },
  // Server mode: states carry `media`, and the `media` command needs a valid mode.
  {
    name: 'admin media mode',
    kind: 'admin',
    token: await signAdmin(invite, { ...lock, action: 'media', media: 'sfu' }),
    expect: true,
  },
  { name: 'admin media without mode', kind: 'admin', token: await signAdmin(invite, { ...lock, action: 'media' }), expect: false },
  {
    name: 'admin lock in a server-mode room',
    kind: 'admin',
    token: await signAdmin(invite, { ...lock, media: 'p2p' }),
    expect: true,
  },
  {
    name: 'admin media with unknown mode',
    kind: 'admin',
    token: await signAdmin(invite, { ...lock, action: 'media', media: 'mesh' as never }),
    expect: false,
  },
  // The host-signed copy of the room state the server keeps for host recovery (VC-STATE).
  {
    name: 'room state ok',
    kind: 'roomState',
    token: await signRoomState(invite, { version: 3, locked: false, ended: false, revoked: [], waitingRoom: true, chat: 'all', whiteboard: 'host' }),
    expect: true,
  },
  { name: 'room state other room', kind: 'roomState', token: await signRoomState({ ...invite, roomId: crypto.randomUUID() }, { version: 0, locked: false, ended: false, revoked: [] }), expect: false },
  { name: 'admin command is no room state', kind: 'roomState', token: await signAdmin(invite, lock), expect: false },
  { name: 'chat deletion ok', kind: 'chatDeletion', token: deletion, expect: true },
  {
    name: 'chat deletion other room',
    kind: 'chatDeletion',
    token: await signChatDeletion({ ...invite, roomId: crypto.randomUUID() }, { peer: alice.id, message: chatId }),
    expect: false,
  },
  {
    name: 'chat deletion signed by a guest',
    kind: 'chatDeletion',
    token: await new SignJWT({ room: invite.roomId, peer: alice.id, message: chatId })
      .setProtectedHeader({ alg: 'ES256', typ: 'VC-CHAT-DELETE' })
      .setIssuer('vidconfer-v1')
      .setAudience('vidconfer-v1:VC-CHAT-DELETE')
      .setIssuedAt()
      .setNotBefore(time - 2)
      .setExpirationTime(time + 45)
      .setJti(crypto.randomUUID())
      .sign(bob.privateKey),
    expect: false,
  },
  { name: 'mute one ok', kind: 'mute', token: muteBob, recipient, expect: true },
  { name: 'mute one for somebody else', kind: 'mute', token: muteBob, recipient: { id: alice.id, session: alice.session }, expect: false },
  { name: 'mute all ok', kind: 'mute', token: await signMute(invite, 'all'), recipient, expect: true },
  {
    name: 'mute other room',
    kind: 'mute',
    token: await signMute({ ...invite, roomId: crypto.randomUUID() }, 'all'),
    recipient,
    expect: false,
  },
  { name: 'possession ok', kind: 'possession', token: await signPossession(alice, invite.roomId, challenge), peer: alice.id, session: alice.session, challenge, expect: true },
  { name: 'possession other challenge', kind: 'possession', token: await signPossession(alice, invite.roomId, randomSecret()), peer: alice.id, session: alice.session, challenge, expect: false },
  { name: 'possession of another participant', kind: 'possession', token: await signPossession(bob, invite.roomId, challenge), peer: alice.id, session: alice.session, challenge, expect: false },
  { name: 'renewal is no possession', kind: 'possession', token: await signRenewal(alice, invite.roomId), peer: alice.id, session: alice.session, challenge, expect: false },
  { name: 'admin rotate', kind: 'admin', token: await signAdmin(invite, rotate), expect: true },
  { name: 'admin rotate with target', kind: 'admin', token: await signAdmin(invite, { ...rotate, target: bob.id }), expect: false },
  { name: 'admin token is no mute', kind: 'mute', token: await signAdmin(invite, lock), recipient, expect: false },
  ...chatPayloads.map(([name, payload, expect]) => ({ name: `chat payload ${name}`, kind: 'chatPayload', payload, expect })),
  ...iceLists.map(([name, servers, expect]) => ({ name: `ice servers ${name}`, kind: 'iceServers', servers, expect })),
  ...wbPayloads.map(([name, payload]) => ({ name: `wb ${name}`, kind: 'wbMessage', payload, expect: !!wbParse(payload) })),
  { name: 'wb clear token ok', kind: 'wbClear', token: wbClear, expect: true },
  {
    name: 'wb clear token other room',
    kind: 'wbClear',
    token: await signWhiteboardClear({ ...invite, roomId: uuid() }),
    expect: false,
  },
  {
    name: 'wb clear token other host',
    kind: 'wbClear',
    token: await signWhiteboardClear({ ...invite, hostPrivate: otherHost.privateKey }),
    expect: false,
  },
  {
    name: 'wb clear signed by a guest',
    kind: 'wbClear',
    token: await new SignJWT({ room: invite.roomId })
      .setProtectedHeader({ alg: 'ES256', typ: 'VC-WB-CLEAR' })
      .setIssuer('vidconfer-v1')
      .setAudience('vidconfer-v1:VC-WB-CLEAR')
      .setIssuedAt()
      .setNotBefore(time - 2)
      .setExpirationTime(time + 45)
      .setJti(uuid())
      .sign(bob.privateKey),
    expect: false,
  },
  { name: 'chat deletion is no wb clear', kind: 'wbClear', token: deletion, expect: false },
  { name: 'wb clear is no chat deletion', kind: 'chatDeletion', token: wbClear, expect: false },
  ...partCases,
];
const names = ['  Anna ', '\u0000', 'Zoë 😀', 'x'.repeat(80), '﻿BOM　', 'a\u0085'];

// Direction 1: TypeScript tokens, verified by Rust.
const verified = rust({ command: 'verify', hostLink, guestLink, cases, names });
let checked = 0;
for (const [i, c] of cases.entries()) {
  const r = verified.results[i];
  assert.equal(r.name, c.name);
  assert.equal(r.ok, c.expect, `${c.name}: Rust ${r.ok ? 'accepted' : `rejected (${r.error})`}`);
  checked++;
}
for (const [i, s] of goodSignals.entries()) {
  const r = verified.results[cases.findIndex((c) => c.name === `signal ${i + 1}`)];
  assert.deepEqual(r.value.signal, JSON.parse(JSON.stringify(s)), `signal ${i + 1} content`);
}
// The chat expectations are TypeScript's own verdicts, and the cleaned text agrees.
for (const [name, payload, expect] of chatPayloads) {
  const ts = parseChatPayload(payload);
  assert.equal(!!ts, expect, `TypeScript chat payload ${name}`);
  const r = verified.results[cases.findIndex((c) => c.name === `chat payload ${name}`)];
  if (ts) assert.deepEqual(r.value, ts, `chat payload ${name} content`);
}
// Whiteboard messages: same verdicts (checked above) and the same parsed content.
for (const [name, payload] of wbPayloads) {
  const ts = wbParse(payload);
  const r = verified.results[cases.findIndex((c) => c.name === `wb ${name}`)];
  if (ts) assert.deepEqual(r.value, JSON.parse(JSON.stringify(ts)), `wb ${name} content`);
}
const tsClear = await verifyWhiteboardClear(wbClear, invite.hostPublic, invite.roomId);
assert.deepEqual(verified.results[cases.findIndex((c) => c.name === 'wb clear token ok')].value, tsClear);
for (const c of partCases) {
  const ts = c.own ? ownParts(c.strokes as any, c.cleared) : snapshotParts(c.strokes as any, c.cleared, c.request!);
  const r = verified.results[cases.findIndex((x) => x.name === c.name)];
  assert.equal(JSON.stringify(r.value), JSON.stringify(ts), `${c.name}: identical parts`);
  checked++;
}
const settings = verified.results[cases.findIndex((c) => c.name === 'admin chat mode')];
assert.equal(settings.value.chat, 'host');
assert.equal(settings.value.action, 'chat');
const unicode = verified.results[cases.findIndex((c) => c.name === 'admission unicode name')];
assert.equal(unicode.value.name, cleanName('  Zoë 😀 Müller-Lüdenscheidt\u0007 '));
assert.deepEqual(verified.hostInvite, JSON.parse(JSON.stringify(parseInvite(hostLink))));
assert.deepEqual(
  verified.guestInvite,
  JSON.parse(JSON.stringify({ ...parseInvite(guestLink), hostToken: null, hostPrivate: null })),
);
assert.deepEqual(verified.cleanNames, names.map((n) => cleanName(n)));
const tsHighS = goodTokens.filter(highS).length;

// Direction 2: Rust tokens, verified by TypeScript.
const produced = rust({
  command: 'produce',
  hostLink,
  origin,
  name: '  Rust Probe\u0007 ',
  recipient: { id: alice.id, session: alice.session },
  roomExpiresAt: Date.now() + 120_000,
  signals: 32,
  challenge,
});
const request = await verifyInvitationProof(produced.proof, invite);
assert.equal(request.peer, produced.identity.id);
assert.equal(request.session, produced.identity.session);
assert.equal(request.name, cleanName('  Rust Probe\u0007 '));
assert.deepEqual(request.key, produced.identity.publicKey);
const rustAdmission = await verifyAdmission(produced.certificate, invite.hostPublic, invite.roomId);
assert.equal(rustAdmission.peer, produced.identity.id);
assert.ok(rustAdmission.exp - rustAdmission.iat <= 120);
// TypeScript also issues a certificate from the Rust proof; both must authenticate signals.
const tsIssued = await verifyAdmission(
  await issueAdmission(invite, request, 'guest', state, Date.now() + 60_000),
  invite.hostPublic,
  invite.roomId,
);
for (const { signal, token } of produced.signals) {
  for (const sender of [rustAdmission, tsIssued]) {
    const result = await verifySignal(token, sender, alice, invite.roomId);
    const { iss, aud, iat, nbf, exp, jti, ...content } = result as any;
    void [iss, aud, iat, nbf, exp, jti];
    assert.deepEqual(content, signal);
  }
  await assert.rejects(verifySignal(token, rustAdmission, bob, invite.roomId));
  checked++;
}
await verifyRenewal(produced.renewal, rustAdmission);
for (const { command, token } of produced.admin) {
  const result = await verifyAdmin(token, invite.hostPublic, invite.roomId);
  for (const key of Object.keys(command)) assert.deepEqual((result as any)[key], command[key], key);
  checked++;
}
assert.deepEqual(await verifyChatDeletion(produced.chatDeletion, invite.hostPublic, invite.roomId), {
  peer: alice.id,
  message: produced.chatMessage,
});
assert.equal((await verifyMute(produced.muteOne, invite.hostPublic, invite.roomId, alice)).scope, 'one');
await assert.rejects(verifyMute(produced.muteOne, invite.hostPublic, invite.roomId, bob));
assert.equal((await verifyMute(produced.muteAll, invite.hostPublic, invite.roomId, bob)).scope, 'all');
checked += 4;
const proven = await verifyPossession(produced.possession, {
  room: invite.roomId,
  peer: produced.identity.id,
  session: produced.identity.session,
  challenge,
});
assert.deepEqual(proven, { kty: 'EC', crv: 'P-256', x: produced.identity.publicKey.x, y: produced.identity.publicKey.y });
await assert.rejects(verifyPossession(produced.possession, { room: invite.roomId, peer: produced.identity.id, session: produced.identity.session, challenge: randomSecret() }));
const rustClear = await verifyWhiteboardClear(produced.whiteboardClear, invite.hostPublic, invite.roomId);
assert.match(rustClear.id, /^[0-9a-f-]{36}$/);
await assert.rejects(verifyWhiteboardClear(produced.whiteboardClear, invite.hostPublic, crypto.randomUUID()));
assert.deepEqual(await verifyRoomState(produced.roomState, invite.hostPublic, invite.roomId), { version: 7, locked: true, ended: false, revoked: [], waitingRoom: true, chat: 'host' });
await assert.rejects(verifyRoomState(produced.roomState, invite.hostPublic, crypto.randomUUID()));
checked += 2;
const rotated = await verifyAdmin(produced.rotate.token, invite.hostPublic, invite.roomId);
assert.equal(rotated.action, 'rotate');
assert.equal(rotated.accessToken, produced.rotate.command.accessToken);
checked += 3;
assert.equal(await secretHash(produced.secretHash.input), produced.secretHash.hash);
assert.equal(produced.hostLink, hostLink, 'Rust inviteUrl(host) is byte-identical');
assert.equal(produced.guestLink, guestLink, 'Rust inviteUrl(guest) is byte-identical');
const rustHighS = produced.signals.filter((s: { token: string }) => highS(s.token)).length;
assert.ok(tsHighS > 0 && rustHighS > 0, 'both directions include high-S ECDSA signatures');

console.log(
  JSON.stringify({
    ok: true,
    tsTokensCheckedByRust: cases.length,
    rustTokensCheckedByTs: produced.signals.length + produced.admin.length + 9,
    assertions: checked,
    highS: { typescript: tsHighS, rust: rustHighS, of: 32 },
  }),
);
