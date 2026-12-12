// End-to-end encryption in the server mode (SFU). The SFU and the signaling server only
// forward ciphertext; keys exist only on the participants' devices.
//
// - Every participant creates an ECDH P-256 key for this one session and signs its public
//   part with its session key (VC-E2EE-KEY). The host checks that signature against the
//   participant's admission, so the server cannot slip in a key of its own.
// - The host creates a random epoch secret, wraps it for each member with JWE
//   (ECDH-ES+A256KW, A256GCM) and signs the result together with the epoch number and the
//   member list (VC-E2EE-EPOCH). A new epoch follows every join, departure, removal and
//   link renewal.
// - From the epoch secret, HKDF derives the SFrame base key for media and the key for
//   messages to everybody (chat, whiteboard, media state). Such messages are signed by the
//   sender's session key (VC-RELAY) and encrypted with JWE `dir`/A256GCM (nested JWT).
//   Messages to one participant are encrypted for that participant's ECDH key instead, so
//   a removed participant who still holds the old epoch secret cannot read them.
//
// Only JOSE (jose) and Web Crypto primitives are used; nothing here is a new primitive.
import {
  CompactEncrypt,
  base64url,
  compactDecrypt,
  decodeProtectedHeader,
  importJWK,
  type JWK,
} from 'jose';
import { jwt, verify } from './crypto.ts';
import {
  CERTIFICATE_SECONDS,
  MAX_PARTICIPANTS,
  MESSAGE_SECONDS,
  TOKEN,
  isUuid,
  type Admission,
  type Invite,
  type PeerIdentity,
} from './index.ts';

// Largest relay message the server forwards (characters of the encrypted form).
export const MAX_RELAY = 120_000;
// Members of one epoch; the SFrame KID reserves 8 bits for the member index.
export const MAX_EPOCH_MEMBERS = Math.min(255, MAX_PARTICIPANTS + 2);
const enc = new TextEncoder();
const dec = new TextDecoder();

export interface E2eeKeys {
  publicKey: JWK;
  privateKey: CryptoKey;
}
export interface Epoch {
  // Random, nonzero 32-bit number; part of every SFrame KID of this epoch.
  id: number;
  secret: Uint8Array;
  // Participant IDs; a member's SFrame KID index is its position plus one.
  members: string[];
  // The host's clock when it created the epoch: a later epoch replaces an earlier one.
  at: number;
}

export function isEcdhPublicKey(value: unknown): value is JWK {
  const k = value as JWK | null;
  return (
    !!k &&
    k.kty === 'EC' &&
    k.crv === 'P-256' &&
    typeof k.x === 'string' &&
    TOKEN.test(k.x) &&
    typeof k.y === 'string' &&
    TOKEN.test(k.y) &&
    !k.d &&
    !('jku' in k) &&
    !k.x5u
  );
}

// The private key cannot be exported; it only derives the wrapping keys of JWE.
export async function createE2eeKeys(): Promise<E2eeKeys> {
  const keys = await crypto.subtle.generateKey({ name: 'ECDH', namedCurve: 'P-256' }, false, [
    'deriveBits',
  ]);
  const jwk = await crypto.subtle.exportKey('jwk', keys.publicKey);
  return {
    publicKey: { kty: 'EC', crv: 'P-256', x: jwk.x, y: jwk.y },
    privateKey: keys.privateKey,
  };
}

// The participant vouches for its ECDH key with its session key, like for its signals.
export async function signE2eeKey(identity: PeerIdentity, room: string, key: JWK): Promise<string> {
  return jwt(
    { room, peer: identity.id, session: identity.session, key },
    'VC-E2EE-KEY',
    CERTIFICATE_SECONDS,
  ).sign(identity.privateKey);
}
export async function verifyE2eeKey(token: string, admission: Admission): Promise<JWK> {
  const error = 'Schlüssel für die Ende-zu-Ende-Verschlüsselung nicht authentifiziert.';
  if (typeof token !== 'string' || token.length > 4000) throw new Error(error);
  const p = await verify(
    token,
    (await importJWK(admission.key, 'ES256')) as CryptoKey,
    'VC-E2EE-KEY',
    CERTIFICATE_SECONDS,
  );
  if (
    p.room !== admission.room ||
    p.peer !== admission.peer ||
    p.session !== admission.session ||
    !isEcdhPublicKey(p.key)
  )
    throw new Error(error);
  return { kty: 'EC', crv: 'P-256', x: p.key.x, y: p.key.y };
}

export function newEpoch(members: string[], previous?: Epoch): Epoch {
  let id = 0;
  while (!id || id === previous?.id) id = crypto.getRandomValues(new Uint32Array(1))[0];
  return {
    id,
    secret: crypto.getRandomValues(new Uint8Array(32)),
    members: [...members],
    // Strictly increasing on this device, even if the clock stands still.
    at: Math.max(Date.now(), (previous?.at ?? 0) + 1),
  };
}

// The host seals an epoch for one member: wrapped for the member's ECDH key, signed by
// the host and bound to room, member and session.
export async function sealEpoch(
  invite: Pick<Invite, 'roomId' | 'hostPrivate'>,
  recipient: { peer: string; session: string; key: JWK },
  epoch: Epoch,
): Promise<string> {
  if (!invite.hostPrivate) throw new Error('Gastgeberberechtigung fehlt.');
  const wrapped = await new CompactEncrypt(epoch.secret)
    .setProtectedHeader({ alg: 'ECDH-ES+A256KW', enc: 'A256GCM' })
    .encrypt(await importJWK(recipient.key, 'ECDH-ES+A256KW'));
  return jwt(
    {
      room: invite.roomId,
      peer: recipient.peer,
      session: recipient.session,
      epoch: epoch.id,
      at: epoch.at,
      members: epoch.members,
      wrapped,
    },
    'VC-E2EE-EPOCH',
    MESSAGE_SECONDS,
  ).sign(await importJWK(invite.hostPrivate, 'ES256'));
}
export async function openEpoch(
  token: string,
  hostPublic: JWK,
  room: string,
  me: { id: string; session: string; privateKey: CryptoKey },
): Promise<Epoch & { jti: string }> {
  const error = 'Medienschlüssel nicht vom Gastgeber.';
  if (typeof token !== 'string' || token.length > 8000) throw new Error(error);
  const p = await verify(
    token,
    (await importJWK(hostPublic, 'ES256')) as CryptoKey,
    'VC-E2EE-EPOCH',
    MESSAGE_SECONDS,
  );
  const members = p.members as unknown;
  if (
    p.room !== room ||
    p.peer !== me.id ||
    p.session !== me.session ||
    !Number.isSafeInteger(p.epoch) ||
    Number(p.epoch) < 1 ||
    Number(p.epoch) > 0xffffffff ||
    !Number.isSafeInteger(p.at) ||
    !Array.isArray(members) ||
    !members.length ||
    members.length > MAX_EPOCH_MEMBERS ||
    !members.every(isUuid) ||
    new Set(members).size !== members.length ||
    !members.includes(me.id) ||
    typeof p.wrapped !== 'string'
  )
    throw new Error(error);
  const { plaintext } = await compactDecrypt(p.wrapped, me.privateKey, {
    keyManagementAlgorithms: ['ECDH-ES+A256KW'],
    contentEncryptionAlgorithms: ['A256GCM'],
  });
  if (plaintext.length !== 32) throw new Error(error);
  return {
    id: Number(p.epoch),
    secret: plaintext,
    members: members as string[],
    at: Number(p.at),
    jti: String(p.jti),
  };
}

async function hkdf(secret: Uint8Array, label: string, bytes: number): Promise<Uint8Array> {
  const key = await crypto.subtle.importKey('raw', secret as BufferSource, 'HKDF', false, [
    'deriveBits',
  ]);
  return new Uint8Array(
    await crypto.subtle.deriveBits(
      { name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: enc.encode(label) },
      key,
      bytes * 8,
    ),
  );
}
// SFrame base key (16 bytes) and message key (32 bytes) of an epoch.
export async function epochKeys(secret: Uint8Array) {
  return {
    media: await hkdf(secret, 'VidConfer 1 SFrame base key', 16),
    relay: await hkdf(secret, 'VidConfer 1 relay key', 32),
  };
}
// SFrame KID of a member in an epoch: epoch number and member index (1..255).
export function memberKid(epoch: number, index: number): bigint {
  return (BigInt(epoch) << 8n) | BigInt(index);
}
export function splitKid(kid: bigint): { epoch: number; index: number } {
  return { epoch: Number(kid >> 8n), index: Number(kid & 0xffn) };
}

export type RelayTarget =
  | { epoch: number; key: Uint8Array }
  | { peer: string; session: string; key: JWK };
// Signs a message with the session key and encrypts it for everybody of an epoch, or for
// exactly one participant.
export async function sealRelay(
  identity: PeerIdentity,
  room: string,
  body: object,
  target: RelayTarget,
): Promise<string> {
  const single = 'peer' in target;
  const inner = await jwt(
    {
      room,
      from: identity.id,
      session: identity.session,
      ...(single ? { to: target.peer, toSession: target.session } : {}),
      body: body as Record<string, unknown>,
    },
    'VC-RELAY',
    MESSAGE_SECONDS,
  ).sign(identity.privateKey);
  const sealed = new CompactEncrypt(enc.encode(inner));
  const data = single
    ? await sealed
        .setProtectedHeader({ alg: 'ECDH-ES+A256KW', enc: 'A256GCM', cty: 'JWT' })
        .encrypt(await importJWK(target.key, 'ECDH-ES+A256KW'))
    : await sealed
        .setProtectedHeader({ alg: 'dir', enc: 'A256GCM', cty: 'JWT', kid: String(target.epoch) })
        .encrypt(target.key);
  if (data.length > MAX_RELAY) throw new Error('Die Nachricht ist zu groß.');
  return data;
}
// The epoch a message for everybody was encrypted for, or undefined for a message to one.
export function relayEpoch(data: string): number | undefined {
  const header = decodeProtectedHeader(data);
  if (header.alg !== 'dir') return undefined;
  const epoch = Number(header.kid);
  if (!Number.isSafeInteger(epoch) || epoch < 1 || epoch > 0xffffffff)
    throw new Error('Unbekannter Schlüssel.');
  return epoch;
}
// Decrypts and verifies a relayed message of `sender`. The sender is the participant the
// server names; its host-signed admission must have signed the message.
export async function openRelay(
  data: string,
  options: {
    room: string;
    me: { id: string; session: string; privateKey: CryptoKey };
    sender: Admission;
    groupKey: (epoch: number) => Uint8Array | undefined;
  },
): Promise<{ body: Record<string, unknown>; id: string; single: boolean }> {
  const error = 'Nachricht nicht authentifiziert.';
  if (typeof data !== 'string' || data.length > MAX_RELAY) throw new Error(error);
  const epoch = relayEpoch(data);
  const key = epoch === undefined ? options.me.privateKey : options.groupKey(epoch);
  if (!key) throw new Error('Schlüssel fehlt.');
  const { plaintext, protectedHeader } = await compactDecrypt(data, key, {
    keyManagementAlgorithms: [epoch === undefined ? 'ECDH-ES+A256KW' : 'dir'],
    contentEncryptionAlgorithms: ['A256GCM'],
  });
  if (protectedHeader.cty !== 'JWT') throw new Error(error);
  const p = await verify(
    dec.decode(plaintext),
    (await importJWK(options.sender.key, 'ES256')) as CryptoKey,
    'VC-RELAY',
    MESSAGE_SECONDS,
  );
  const single = epoch === undefined;
  const body = p.body as Record<string, unknown> | null;
  if (
    p.room !== options.room ||
    p.from !== options.sender.peer ||
    p.session !== options.sender.session ||
    (single
      ? p.to !== options.me.id || p.toSession !== options.me.session
      : p.to !== undefined || p.toSession !== undefined) ||
    !body ||
    typeof body !== 'object' ||
    Array.isArray(body)
  )
    throw new Error(error);
  return { body, id: String(p.jti), single };
}

export const toBase64url = (bytes: Uint8Array) => base64url.encode(bytes);
