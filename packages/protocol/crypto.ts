import {
  SignJWT,
  jwtVerify,
  decodeJwt,
  generateKeyPair,
  exportJWK,
  importJWK,
  base64url,
  type JWK,
  type JWTPayload,
} from 'jose';
import {
  ADMIN_ACTIONS,
  CERTIFICATE_SECONDS,
  CHAT_MODES,
  MEDIA_MODES,
  MESSAGE_SECONDS,
  MUTE_SECONDS,
  TOKEN,
  UUID,
  WHITEBOARD_MODES,
  cleanName,
  isPublicKey,
  isRoomState,
  isUuid,
  roomState,
  type Admission,
  type AdminCommand,
  type Invite,
  type PeerIdentity,
  type RoomState,
  type Signal,
} from './index.ts';

const now = () => Math.floor(Date.now() / 1000);
const AUD = 'vidconfer-v1';
export function randomSecret(): string {
  return base64url.encode(crypto.getRandomValues(new Uint8Array(32)));
}
export async function secretHash(value: string): Promise<string> {
  return base64url.encode(
    new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(value))),
  );
}
export async function createHostKeys(): Promise<{ publicKey: JWK; privateKey: JWK }> {
  const keys = await generateKeyPair('ES256', { extractable: true });
  return {
    publicKey: await exportJWK(keys.publicKey),
    privateKey: await exportJWK(keys.privateKey),
  };
}
export async function createIdentity(name: string): Promise<PeerIdentity> {
  const keys = await generateKeyPair('ES256', { extractable: true });
  return {
    id: crypto.randomUUID(),
    session: crypto.randomUUID(),
    name: cleanName(name),
    publicKey: await exportJWK(keys.publicKey),
    privateKey: keys.privateKey,
  };
}
// Shared with e2ee.ts: every token of the protocol has this form.
export function jwt(payload: JWTPayload, typ: string, seconds: number) {
  return new SignJWT(payload)
    .setProtectedHeader({ alg: typ === 'VC-INVITE' ? 'HS256' : 'ES256', typ })
    .setIssuer(AUD)
    .setAudience(`${AUD}:${typ}`)
    .setIssuedAt()
    .setNotBefore(now() - 2)
    .setExpirationTime(now() + seconds)
    .setJti(crypto.randomUUID());
}
export async function verify(
  token: string,
  key: CryptoKey | Uint8Array,
  typ: string,
  age: number,
  historicalAt?: Date,
): Promise<JWTPayload> {
  if (typeof token !== 'string' || token.length > 100_000) throw new Error('Ungültige Signatur.');
  const { payload, protectedHeader } = await jwtVerify(token, key, {
    algorithms: [typ === 'VC-INVITE' ? 'HS256' : 'ES256'],
    typ,
    issuer: AUD,
    audience: `${AUD}:${typ}`,
    requiredClaims: ['iat', 'exp', 'nbf', 'jti'],
    maxTokenAge: age,
    clockTolerance: 3,
    ...(historicalAt ? { currentDate: historicalAt } : {}),
  });
  if (
    protectedHeader.jku ||
    protectedHeader.x5u ||
    protectedHeader.jwk ||
    protectedHeader.crit ||
    typeof payload.jti !== 'string' ||
    !UUID.test(payload.jti) ||
    typeof payload.exp !== 'number' ||
    typeof payload.iat !== 'number' ||
    payload.iat > now() + 3 ||
    payload.exp - payload.iat > age + 3
  )
    throw new Error('Ungültiger Nachrichtentyp.');
  return payload;
}
export async function invitationProof(invite: Invite, identity: PeerIdentity): Promise<string> {
  return jwt(
    {
      room: invite.roomId,
      peer: identity.id,
      session: identity.session,
      name: identity.name,
      key: identity.publicKey,
    },
    'VC-INVITE',
    MESSAGE_SECONDS,
  ).sign(base64url.decode(invite.secret));
}
export async function verifyInvitationProof(
  proof: string,
  invite: Invite,
): Promise<Pick<Admission, 'peer' | 'session' | 'name' | 'key'>> {
  const p = await verify(proof, base64url.decode(invite.secret), 'VC-INVITE', MESSAGE_SECONDS);
  if (
    p.room !== invite.roomId ||
    !isUuid(p.peer) ||
    !isUuid(p.session) ||
    !isPublicKey(p.key) ||
    typeof p.name !== 'string' ||
    p.name !== cleanName(p.name)
  )
    throw new Error('Einladung ungültig.');
  return p as unknown as Pick<Admission, 'peer' | 'session' | 'name' | 'key'>;
}
export async function issueAdmission(
  invite: Invite,
  peer: Pick<Admission, 'peer' | 'session' | 'name' | 'key'>,
  role: Admission['role'],
  state: RoomState,
  roomExpiry: number,
): Promise<string> {
  if (!invite.hostPrivate) throw new Error('Gastgeberberechtigung fehlt.');
  return jwt(
    { room: invite.roomId, ...peer, role, state, roomExpiresAt: roomExpiry },
    'VC-ADMISSION',
    Math.min(CERTIFICATE_SECONDS, Math.max(1, Math.floor(roomExpiry / 1000) - now())),
  ).sign(await importJWK(invite.hostPrivate, 'ES256'));
}
async function admissionClaims(
  certificate: string,
  hostPublic: JWK,
  room: string,
  historicalAt?: Date,
): Promise<Admission> {
  if (!isPublicKey(hostPublic)) throw new Error('Ungültiger Gastgeber-Schlüssel.');
  const p = await verify(
    certificate,
    (await importJWK(hostPublic, 'ES256')) as CryptoKey,
    'VC-ADMISSION',
    CERTIFICATE_SECONDS,
    historicalAt,
  );
  if (
    p.room !== room ||
    !isUuid(p.peer) ||
    !isUuid(p.session) ||
    !isPublicKey(p.key) ||
    typeof p.name !== 'string' ||
    p.name !== cleanName(p.name) ||
    !['host', 'guest'].includes(String(p.role)) ||
    !isRoomState(p.state) ||
    !Number.isSafeInteger(p.roomExpiresAt) ||
    Number(p.roomExpiresAt) <= Date.now() - 3000 ||
    Number(p.exp) * 1000 > Number(p.roomExpiresAt) + 3000
  )
    throw new Error('Teilnehmer nicht authentifiziert.');
  return p as unknown as Admission;
}
export async function verifyAdmission(
  certificate: string,
  hostPublic: JWK,
  room: string,
): Promise<Admission> {
  return admissionClaims(certificate, hostPublic, room);
}
// Historical certificates authorize ONLY a fresh host-side renewal together with
// a fresh VC-RENEW possession proof and current revocation state. They never
// authorize a new media connection. All signature/purpose/room checks remain on.
export async function verifyRenewableAdmission(
  certificate: string,
  hostPublic: JWK,
  room: string,
): Promise<Admission> {
  return admissionClaims(
    certificate,
    hostPublic,
    room,
    historicalDate(certificate, 'Teilnahmeberechtigung nicht erneuerbar.'),
  );
}
// Rooms live at most 24 hours. Older signatures are never accepted historically.
function historicalDate(token: string, error: string): Date {
  let untrusted: JWTPayload;
  try {
    untrusted = decodeJwt(token);
  } catch {
    throw new Error(error);
  }
  if (
    !Number.isSafeInteger(untrusted.iat) ||
    Number(untrusted.iat) > now() + 3 ||
    Number(untrusted.iat) < now() - 86_400
  )
    throw new Error(error);
  return new Date(Number(untrusted.iat) * 1000 + 1000);
}
export async function signSignal(identity: PeerIdentity, signal: Signal): Promise<string> {
  return jwt(signal as unknown as JWTPayload, 'VC-SIGNAL', MESSAGE_SECONDS).sign(
    identity.privateKey,
  );
}
export async function verifySignal(
  token: string,
  admission: Admission,
  recipient: PeerIdentity,
  room: string,
): Promise<Signal & { jti: string }> {
  const p = await verify(
    token,
    (await importJWK(admission.key, 'ES256')) as CryptoKey,
    'VC-SIGNAL',
    MESSAGE_SECONDS,
  );
  if (
    p.room !== room ||
    p.from !== admission.peer ||
    p.to !== recipient.id ||
    p.fromSession !== admission.session ||
    p.toSession !== recipient.session ||
    !Number.isSafeInteger(p.sequence) ||
    Number(p.sequence) < 1 ||
    [p.description, p.candidate, p.hello === true].filter(Boolean).length !== 1
  )
    throw new Error('Signalisierung nicht authentifiziert.');
  if (p.description) {
    const d = p.description as RTCSessionDescriptionInit;
    if (
      !['offer', 'answer'].includes(d.type) ||
      typeof d.sdp !== 'string' ||
      d.sdp.length > 80_000 ||
      !/^a=fingerprint:sha-256 [0-9A-F:]+\r?$/m.test(d.sdp)
    )
      throw new Error('DTLS-Fingerprint fehlt.');
    if (
      !Array.isArray(p.streams) ||
      p.streams.length > 6 ||
      !p.streams.every(
        (s) =>
          s &&
          typeof s.id === 'string' &&
          s.id.length < 200 &&
          ['audio', 'camera', 'screen'].includes(s.kind) &&
          typeof s.label === 'string' &&
          typeof s.muted === 'boolean',
      )
    )
      throw new Error('Ungültige Medienbeschreibung.');
  }
  if (
    p.candidate &&
    (typeof (p.candidate as RTCIceCandidateInit).candidate !== 'string' ||
      String((p.candidate as RTCIceCandidateInit).candidate).length > 4096)
  )
    throw new Error('Ungültiger ICE-Kandidat.');
  return p as unknown as Signal & { jti: string };
}
export async function signAdmin(invite: Invite, command: AdminCommand): Promise<string> {
  if (!invite.hostPrivate) throw new Error('Gastgeberberechtigung fehlt.');
  return jwt(command as unknown as JWTPayload, 'VC-ADMIN', MESSAGE_SECONDS).sign(
    await importJWK(invite.hostPrivate, 'ES256'),
  );
}
export async function verifyAdmin(
  token: string,
  hostPublic: JWK,
  room: string,
): Promise<AdminCommand> {
  const p = await verify(
    token,
    (await importJWK(hostPublic, 'ES256')) as CryptoKey,
    'VC-ADMIN',
    MESSAGE_SECONDS,
  );
  if (
    p.room !== room ||
    !isRoomState(p) ||
    !(ADMIN_ACTIONS as readonly string[]).includes(String(p.action)) ||
    (p.action === 'remove' &&
      (!isUuid(p.target) ||
        !TOKEN.test(String(p.accessToken)) ||
        !TOKEN.test(String(p.secretHash)))) ||
    // A renewal without removal names nobody, but renews like a removal.
    (p.action === 'rotate' &&
      (p.target !== undefined ||
        !TOKEN.test(String(p.accessToken)) ||
        !TOKEN.test(String(p.secretHash)))) ||
    (p.action === 'waiting-room' && typeof p.waitingRoom !== 'boolean') ||
    (p.action === 'chat' && !CHAT_MODES.includes(p.chat as never)) ||
    (p.action === 'whiteboard' && !WHITEBOARD_MODES.includes(p.whiteboard as never)) ||
    (p.action === 'media' && !MEDIA_MODES.includes(p.media as never))
  )
    throw new Error('Gastgebernachricht nicht authentifiziert.');
  return p as unknown as AdminCommand;
}
// A host-signed copy of the bare room state. Unlike an admin command it never contains
// the readable access token of a removal, so the server may keep it. A host restores
// its settings from it after a reload or on another device and verifies the signature
// itself; the server can withhold or replay an older signed state, but cannot alter one.
export async function signRoomState(
  invite: Pick<Invite, 'roomId' | 'hostPrivate'>,
  state: RoomState,
): Promise<string> {
  if (!invite.hostPrivate) throw new Error('Gastgeberberechtigung fehlt.');
  return jwt(
    { room: invite.roomId, state: roomState(state) } as unknown as JWTPayload,
    'VC-STATE',
    MESSAGE_SECONDS,
  ).sign(await importJWK(invite.hostPrivate, 'ES256'));
}
export async function verifyRoomState(
  token: string,
  hostPublic: JWK,
  room: string,
): Promise<RoomState> {
  const error = 'Der gespeicherte Konferenzzustand ist nicht vom Gastgeber signiert.';
  if (!isPublicKey(hostPublic)) throw new Error(error);
  const p = await verify(
    token,
    (await importJWK(hostPublic, 'ES256')) as CryptoKey,
    'VC-STATE',
    MESSAGE_SECONDS,
    historicalDate(token, error),
  );
  if (p.room !== room || !isRoomState(p.state)) throw new Error(error);
  return roomState(p.state);
}
// Deleting a chat message for everyone. Receivers accept only the host's signature.
export async function signChatDeletion(
  invite: Invite,
  target: { peer: string; message: string },
): Promise<string> {
  if (!invite.hostPrivate) throw new Error('Gastgeberberechtigung fehlt.');
  return jwt(
    { room: invite.roomId, peer: target.peer, message: target.message },
    'VC-CHAT-DELETE',
    MESSAGE_SECONDS,
  ).sign(await importJWK(invite.hostPrivate, 'ES256'));
}
export async function verifyChatDeletion(
  token: string,
  hostPublic: JWK,
  room: string,
): Promise<{ peer: string; message: string }> {
  const p = await verify(
    token,
    (await importJWK(hostPublic, 'ES256')) as CryptoKey,
    'VC-CHAT-DELETE',
    MESSAGE_SECONDS,
  );
  if (p.room !== room || !isUuid(p.peer) || !isUuid(p.message))
    throw new Error('Löschung nicht vom Gastgeber signiert.');
  return { peer: String(p.peer), message: String(p.message) };
}
// Clearing the whiteboard for everyone. Receivers accept only the host's signature and
// apply each clear once, identified by the token's own random ID (`jti`), so a relayed
// or replayed copy never wipes strokes drawn after it.
export async function signWhiteboardClear(
  invite: Pick<Invite, 'roomId' | 'hostPrivate'>,
): Promise<string> {
  if (!invite.hostPrivate) throw new Error('Gastgeberberechtigung fehlt.');
  return jwt({ room: invite.roomId }, 'VC-WB-CLEAR', MESSAGE_SECONDS).sign(
    await importJWK(invite.hostPrivate, 'ES256'),
  );
}
export async function verifyWhiteboardClear(
  token: string,
  hostPublic: JWK,
  room: string,
): Promise<{ id: string; issuedAt: number }> {
  const p = await verify(
    token,
    (await importJWK(hostPublic, 'ES256')) as CryptoKey,
    'VC-WB-CLEAR',
    MESSAGE_SECONDS,
  );
  if (p.room !== room || !isUuid(p.jti))
    throw new Error('Löschen des Whiteboards nicht vom Gastgeber signiert.');
  // Signing time in milliseconds; verify() has checked it against this device's clock.
  return { id: p.jti, issuedAt: Number(p.iat) * 1000 };
}
// The host asks one participant, or all guests at once, to switch their own microphone
// off. Only the host's signature counts, the request is bound to room and purpose, a
// single target also to the participant's ID and session, and it expires quickly.
// Receivers act on each request once (`jti`); a participant can switch the microphone
// on again at any time, and there is no request to switch it on.
export type MuteTarget = { peer: string; session: string } | 'all';
export interface MuteRequest {
  id: string;
  scope: 'one' | 'all';
  issuedAt: number;
  expiresAt: number;
}
export async function signMute(
  invite: Pick<Invite, 'roomId' | 'hostPrivate'>,
  target: MuteTarget,
): Promise<string> {
  if (!invite.hostPrivate) throw new Error('Gastgeberberechtigung fehlt.');
  return jwt(
    target === 'all'
      ? { room: invite.roomId, scope: 'all' }
      : { room: invite.roomId, scope: 'one', peer: target.peer, session: target.session },
    'VC-MUTE',
    MUTE_SECONDS,
  ).sign(await importJWK(invite.hostPrivate, 'ES256'));
}
// Throws unless the host signed the request for this room and for this recipient.
export async function verifyMute(
  token: string,
  hostPublic: JWK,
  room: string,
  recipient: { id: string; session: string },
): Promise<MuteRequest> {
  const error = 'Stummschaltung nicht vom Gastgeber signiert.';
  if (!isPublicKey(hostPublic)) throw new Error(error);
  const p = await verify(
    token,
    (await importJWK(hostPublic, 'ES256')) as CryptoKey,
    'VC-MUTE',
    MUTE_SECONDS,
  );
  if (
    p.room !== room ||
    !isUuid(p.jti) ||
    !(
      (p.scope === 'all' && p.peer === undefined && p.session === undefined) ||
      (p.scope === 'one' && isUuid(p.peer) && isUuid(p.session))
    )
  )
    throw new Error(error);
  if (p.scope === 'one' && (p.peer !== recipient.id || p.session !== recipient.session))
    throw new Error('Die Stummschaltung gilt einem anderen Teilnehmer.');
  return {
    id: p.jti,
    scope: p.scope,
    // Milliseconds; verify() has checked both against this device's clock.
    issuedAt: Number(p.iat) * 1000,
    expiresAt: Number(p.exp) * 1000,
  };
}
export async function signRenewal(identity: PeerIdentity, room: string): Promise<string> {
  return jwt(
    { room, peer: identity.id, session: identity.session },
    'VC-RENEW',
    MESSAGE_SECONDS,
  ).sign(identity.privateKey);
}
export async function verifyRenewal(token: string, admission: Admission): Promise<void> {
  const p = await verify(
    token,
    (await importJWK(admission.key, 'ES256')) as CryptoKey,
    'VC-RENEW',
    MESSAGE_SECONDS,
  );
  if (p.room !== admission.room || p.peer !== admission.peer || p.session !== admission.session)
    throw new Error('Erneuerung nicht authentifiziert.');
}
// Proof that a signaling connection holds the private session key it names. It is bound
// to the server's random challenge for this one connection (and to room, participant,
// session and purpose), so a copied certificate or a proof seen elsewhere cannot be
// replayed on another connection. The key travels in the payload and signs the proof.
export async function signPossession(
  identity: PeerIdentity,
  room: string,
  challenge: string,
): Promise<string> {
  return jwt(
    { room, peer: identity.id, session: identity.session, key: identity.publicKey, challenge },
    'VC-POSSESSION',
    MESSAGE_SECONDS,
  ).sign(identity.privateKey);
}
// Returns the proven public session key.
export async function verifyPossession(
  token: string,
  expected: { room: string; peer: string; session: string; challenge: string },
): Promise<JWK> {
  const error = 'Besitz des Sitzungsschlüssels nicht nachgewiesen.';
  let untrusted: JWTPayload;
  try {
    untrusted = decodeJwt(token);
  } catch {
    throw new Error(error);
  }
  if (!isPublicKey(untrusted.key)) throw new Error(error);
  const p = await verify(
    token,
    (await importJWK(untrusted.key, 'ES256')) as CryptoKey,
    'VC-POSSESSION',
    MESSAGE_SECONDS,
  );
  if (
    p.room !== expected.room ||
    p.peer !== expected.peer ||
    p.session !== expected.session ||
    typeof p.challenge !== 'string' ||
    !TOKEN.test(p.challenge) ||
    p.challenge !== expected.challenge ||
    !isPublicKey(p.key)
  )
    throw new Error(error);
  return { kty: 'EC', crv: 'P-256', x: p.key.x, y: p.key.y };
}
export function inviteUrl(invite: Invite, origin: string, host = false): string {
  const url = new URL(`/room/${invite.roomId}`, origin);
  const params = new URLSearchParams({
    k: invite.secret,
    a: invite.accessToken,
    p: base64url.encode(JSON.stringify(invite.hostPublic)),
  });
  if (host && invite.hostPrivate && invite.hostToken) {
    params.set('h', invite.hostToken);
    params.set('s', base64url.encode(JSON.stringify(invite.hostPrivate)));
  }
  url.hash = params.toString();
  return url.href;
}
export function parseInvite(value: string): Invite {
  const url = new URL(value);
  const roomId = url.pathname.match(/^\/room\/([0-9a-f-]+)\/?$/i)?.[1];
  const p = new URLSearchParams(url.hash.slice(1));
  if (
    !roomId ||
    !UUID.test(roomId) ||
    !TOKEN.test(p.get('k') || '') ||
    !TOKEN.test(p.get('a') || '')
  )
    throw new Error('Dieser Einladungslink ist unvollständig oder ungültig.');
  let hostPublic: JWK;
  let hostPrivate: JWK | undefined;
  try {
    hostPublic = JSON.parse(
      base64url.decode(p.get('p') || '').reduce((s, b) => s + String.fromCharCode(b), ''),
    );
    if (p.has('s'))
      hostPrivate = JSON.parse(new TextDecoder().decode(base64url.decode(p.get('s')!)));
  } catch {
    throw new Error('Der Schlüssel im Einladungslink ist ungültig.');
  }
  if (
    !isPublicKey(hostPublic) ||
    (hostPrivate &&
      (hostPrivate.kty !== 'EC' ||
        hostPrivate.crv !== 'P-256' ||
        !TOKEN.test(hostPrivate.d || '') ||
        hostPrivate.x !== hostPublic.x ||
        hostPrivate.y !== hostPublic.y)) ||
    (p.has('h') && !TOKEN.test(p.get('h')!)) ||
    !!hostPrivate !== p.has('h')
  )
    throw new Error('Gastgeber-Schlüssel ungültig.');
  return {
    roomId,
    secret: p.get('k')!,
    accessToken: p.get('a')!,
    hostPublic,
    hostToken: p.get('h') || undefined,
    hostPrivate,
  };
}
