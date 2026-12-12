import type { JWK } from 'jose';

export const MAX_PARTICIPANTS = 30;
export const CERTIFICATE_SECONDS = 300;
export const MESSAGE_SECONDS = 45;
// A host's request to switch a microphone off is acted on right away or not at all.
export const MUTE_SECONDS = 15;
// Admin commands the server missed that a returning host may hand over with `auth`.
export const MAX_CATCH_UP = 50;
export const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;
export const TOKEN = /^[A-Za-z0-9_-]{43}$/;
// Only real strings: `UUID.test(String(x))` would also accept `["<uuid>"]`.
export const isUuid = (value: unknown): value is string =>
  typeof value === 'string' && UUID.test(value);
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
export const CHAT_MODES = ['all', 'host', 'off'] as const;
export type ChatMode = (typeof CHAT_MODES)[number];
// Who may draw on the shared whiteboard: everybody, only the host, or nobody.
export const WHITEBOARD_MODES = ['all', 'host', 'off'] as const;
export type WhiteboardMode = (typeof WHITEBOARD_MODES)[number];
export interface RoomState {
  version: number;
  locked: boolean;
  ended: boolean;
  revoked: string[];
  // Added later. States, certificates and commands without these fields stay valid
  // and mean: no waiting room, everybody may chat, everybody may draw.
  waitingRoom?: boolean;
  chat?: ChatMode;
  whiteboard?: WhiteboardMode;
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
export const ADMIN_ACTIONS = [
  'state',
  'lock',
  'unlock',
  'remove',
  'end',
  'waiting-room',
  'chat',
  'whiteboard',
  // Renews access token and invitation secret like `remove`, without removing anybody.
  'rotate',
] as const;
export interface AdminCommand extends RoomState {
  room: string;
  action: (typeof ADMIN_ACTIONS)[number];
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
  // Host-signed copy of `state` (VC-STATE); only sent together with the host token.
  stateToken?: string;
}
export type ServerMessage =
  | {
      type: 'hello';
      hostPeer: string | null;
      peers: { id: string; certificate: string }[];
      expiresAt: number;
      iceServers: RTCIceServer[];
      // Random value for this one connection; the client signs it with its session key.
      challenge: string;
      // Version of the room state the server holds; absent from older servers.
      version?: number;
    }
  | { type: 'admit'; from: string; proof: string }
  | { type: 'renew'; from: string; token: string; certificate: string }
  | { type: 'certificate'; certificate: string }
  | { type: 'peer'; id: string; certificate: string }
  | { type: 'left'; id: string }
  | { type: 'signal'; from: string; certificate: string; token: string }
  | { type: 'admin'; token: string }
  | { type: 'host-available'; id: string }
  | { type: 'waiting' }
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
    s.revoked.every(isUuid) &&
    (s.waitingRoom === undefined || typeof s.waitingRoom === 'boolean') &&
    (s.chat === undefined || CHAT_MODES.includes(s.chat)) &&
    (s.whiteboard === undefined || WHITEBOARD_MODES.includes(s.whiteboard))
  );
}
export const initialState = (): RoomState => ({
  version: 0,
  locked: false,
  ended: false,
  revoked: [],
});
// Only the room state fields, without command fields such as action or access token.
// Optional fields stay absent when they were absent, so older states keep their shape.
export function roomState(s: RoomState): RoomState {
  return {
    version: s.version,
    locked: s.locked,
    ended: s.ended,
    revoked: [...s.revoked],
    ...(s.waitingRoom !== undefined ? { waitingRoom: s.waitingRoom } : {}),
    ...(s.chat !== undefined ? { chat: s.chat } : {}),
    ...(s.whiteboard !== undefined ? { whiteboard: s.whiteboard } : {}),
  };
}
export const waitingRoomOn = (s: RoomState): boolean => s.waitingRoom === true;
export const chatMode = (s: RoomState): ChatMode => s.chat ?? 'all';
export const whiteboardMode = (s: RoomState): WhiteboardMode => s.whiteboard ?? 'all';
export function sameState(a: RoomState, b: RoomState): boolean {
  return (
    a.version === b.version &&
    a.locked === b.locked &&
    a.ended === b.ended &&
    waitingRoomOn(a) === waitingRoomOn(b) &&
    chatMode(a) === chatMode(b) &&
    whiteboardMode(a) === whiteboardMode(b) &&
    a.revoked.length === b.revoked.length &&
    a.revoked.every((id) => b.revoked.includes(id))
  );
}
