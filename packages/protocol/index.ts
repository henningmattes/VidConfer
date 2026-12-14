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
// How media travel: directly between devices (P2P mesh) or through the operator's SFU,
// end-to-end encrypted with SFrame. Which modes a server offers is its operator's choice
// (MEDIA_MODES); which one a room uses is part of the host-signed room state.
export const MEDIA_MODES = ['p2p', 'sfu'] as const;
export type MediaMode = (typeof MEDIA_MODES)[number];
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
  // Added with the server mode. Absent means P2P, as before.
  media?: MediaMode;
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
  // Switches the room between P2P and the server mode (SFU).
  'media',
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
  // The room's media mode as the server holds it, only for hints before joining. Clients
  // follow the host-signed state in their admission, never this field.
  media?: MediaMode;
}
// Server-mode limits a server announces in `hello` when it offers the SFU.
export interface SfuOffer {
  // Participants per room in the server mode.
  roomLimit: number;
  // Camera upload budget per participant in kbit/s.
  maxKbps: number;
}
export const SFU_CLOSE_REASONS = [
  'left',
  'kicked',
  'room-closed',
  'replaced',
  'room-full',
  'server-full',
  'rejected',
  'failed',
  'ingress-limit',
  'control-closed',
  'unavailable',
  'not-allowed',
] as const;
export type ServerMessage =
  | {
      type: 'hello';
      hostPeer: string | null;
      // `e2ee`: the participant's signed key for receiving server-mode keys (VC-E2EE-KEY).
      peers: { id: string; certificate: string; e2ee?: string }[];
      expiresAt: number;
      iceServers: RTCIceServer[];
      // Random value for this one connection; the client signs it with its session key.
      challenge: string;
      // Version of the room state the server holds; absent from older servers.
      version?: number;
      // Only from servers that offer the server mode (MEDIA_MODES contains `sfu`).
      sfu?: SfuOffer;
    }
  | { type: 'admit'; from: string; proof: string }
  | { type: 'renew'; from: string; token: string; certificate: string }
  | { type: 'certificate'; certificate: string }
  | { type: 'peer'; id: string; certificate: string; e2ee?: string }
  | { type: 'left'; id: string }
  | { type: 'signal'; from: string; certificate: string; token: string }
  | { type: 'admin'; token: string }
  | { type: 'host-available'; id: string }
  | { type: 'waiting' }
  | { type: 'error'; code: string; message: string }
  | { type: 'ended' }
  // Server mode. SDP between this device and the SFU; it names only the SFU's address.
  | { type: 'sfu-answer'; sdp: string }
  | { type: 'sfu-offer'; sdp: string }
  | { type: 'sfu-layer'; publisher: string; rid: string }
  | { type: 'sfu-connected' }
  | { type: 'sfu-closed'; reason: (typeof SFU_CLOSE_REASONS)[number] }
  // End-to-end encrypted message of another participant (chat, whiteboard, ...).
  | { type: 'relay'; from: string; data: string }
  // The host's media key for this device, wrapped for its key (VC-E2EE-EPOCH).
  | { type: 'e2ee-epoch'; token: string }
  // Answer to `diag`: how many signals the server forwarded or dropped from the requester
  // to `peer` and back. Counts only, sent only to the requester.
  | {
      type: 'diag';
      peer: string;
      toPeer: { forwarded: number; dropped: number };
      fromPeer: { forwarded: number; dropped: number };
    };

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
    (s.whiteboard === undefined || WHITEBOARD_MODES.includes(s.whiteboard)) &&
    (s.media === undefined || MEDIA_MODES.includes(s.media))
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
    ...(s.media !== undefined ? { media: s.media } : {}),
  };
}
export const waitingRoomOn = (s: RoomState): boolean => s.waitingRoom === true;
export const chatMode = (s: RoomState): ChatMode => s.chat ?? 'all';
export const whiteboardMode = (s: RoomState): WhiteboardMode => s.whiteboard ?? 'all';
export const mediaMode = (s: RoomState): MediaMode => s.media ?? 'p2p';
// Operator setting MEDIA_MODES: `p2p` (default), `sfu` or `p2p,sfu`.
export function parseMediaModes(value: string | undefined): MediaMode[] {
  const modes = (value ?? '')
    .split(',')
    .map((s) => s.trim())
    .filter(Boolean);
  if (!modes.length) return ['p2p'];
  if (modes.some((m) => !(MEDIA_MODES as readonly string[]).includes(m)))
    throw new Error("MEDIA_MODES muss 'p2p', 'sfu' oder 'p2p,sfu' sein.");
  return MEDIA_MODES.filter((m) => modes.includes(m));
}
export function sameState(a: RoomState, b: RoomState): boolean {
  return (
    a.version === b.version &&
    a.locked === b.locked &&
    a.ended === b.ended &&
    waitingRoomOn(a) === waitingRoomOn(b) &&
    chatMode(a) === chatMode(b) &&
    whiteboardMode(a) === whiteboardMode(b) &&
    mediaMode(a) === mediaMode(b) &&
    a.revoked.length === b.revoked.length &&
    a.revoked.every((id) => b.revoked.includes(id))
  );
}
