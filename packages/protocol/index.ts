import type { JWK } from 'jose';

export const MAX_PARTICIPANTS = 30;
export const CERTIFICATE_SECONDS = 300;
export const MESSAGE_SECONDS = 45;
export const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
export const TOKEN = /^[A-Za-z0-9_-]{43}$/;
export interface Invite {
  roomId: string;
  secret: string;
  accessToken: string;
  hostPublic: JWK;
  hostToken?: string;
  hostPrivate?: JWK;
}
export interface PeerIdentity {
  id: string;
  session: string;
  name: string;
  publicKey: JWK;
  privateKey: CryptoKey;
}
export interface RoomState {
  version: number;
  locked: boolean;
  ended: boolean;
  revoked: string[];
}
export interface Admission {
  room: string;
  peer: string;
  session: string;
  name: string;
  key: JWK;
  role: 'host' | 'guest';
  state: RoomState;
  roomExpiresAt: number;
  exp: number;
  iat: number;
  jti: string;
}
export interface StreamInfo {
  id: string;
  kind: 'camera' | 'audio' | 'screen';
  label: string;
  muted: boolean;
}
export interface Signal {
  room: string;
  from: string;
  to: string;
  fromSession: string;
  toSession: string;
  sequence: number;
  hello?: boolean;
  reset?: boolean;
  description?: RTCSessionDescriptionInit;
  candidate?: RTCIceCandidateInit;
  streams?: StreamInfo[];
}
export interface AdminCommand extends RoomState {
  room: string;
  action: 'state' | 'lock' | 'unlock' | 'remove' | 'end';
  target?: string;
  accessToken?: string;
  secretHash?: string;
}
export interface RoomInfo {
  id: string;
  title: string;
  expiresAt: number;
  passwordRequired: boolean;
  locked: boolean;
  version: number;
  participants: number;
  state?: RoomState;
}
export type ServerMessage =
  | {
      type: 'hello';
      hostPeer: string | null;
      peers: { id: string; certificate: string }[];
      expiresAt: number;
      iceServers: RTCIceServer[];
    }
  | { type: 'admit'; from: string; proof: string }
  | { type: 'renew'; from: string; token: string; certificate: string }
  | { type: 'certificate'; certificate: string }
  | { type: 'peer'; id: string; certificate: string }
  | { type: 'left'; id: string }
  | { type: 'signal'; from: string; certificate: string; token: string }
  | { type: 'admin'; token: string }
  | { type: 'host-available'; id: string }
  | { type: 'error'; code: string; message: string }
  | { type: 'ended' };

export function isPublicKey(value: unknown): value is JWK {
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
export function cleanName(value: unknown, fallback = 'Teilnehmer'): string {
  return typeof value === 'string'
    ? value
        .replace(/[\u0000-\u001f\u007f]/g, '')
        .trim()
        .slice(0, 60) || fallback
    : fallback;
}
export function isRoomState(value: unknown): value is RoomState {
  const s = value as RoomState | null;
  return (
    !!s &&
    Number.isSafeInteger(s.version) &&
    s.version >= 0 &&
    typeof s.locked === 'boolean' &&
    typeof s.ended === 'boolean' &&
    Array.isArray(s.revoked) &&
    s.revoked.length <= 1000 &&
    s.revoked.every((x) => typeof x === 'string' && UUID.test(x))
  );
}
