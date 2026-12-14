import Fastify from 'fastify';
import websocket from '@fastify/websocket';
import staticFiles from '@fastify/static';
import rateLimit from '@fastify/rate-limit';
import type WebSocket from 'ws';
import { resolve } from 'node:path';
import { existsSync } from 'node:fs';
import { createHmac, randomUUID } from 'node:crypto';
import { addressKey } from './address.ts';
import {
  MAX_CATCH_UP,
  MAX_PARTICIPANTS,
  UUID,
  cleanName,
  initialState,
  isPublicKey,
  isUuid,
  mediaMode,
  roomState,
  sameState,
  type Admission,
  type MediaMode,
  SFU_CLOSE_REASONS,
  type AdminCommand,
  type RoomInfo,
  type RoomState,
  type ServerMessage,
} from '../../packages/protocol/index.ts';
import {
  randomSecret,
  verifyAdmission,
  verifyRenewableAdmission,
  verifyAdmin,
  verifyRenewal,
  verifyRoomState,
  verifyPossession,
} from '../../packages/protocol/crypto.ts';
import {
  RoomStore,
  checkPassword,
  hashPassword,
  hashToken,
  matchesToken,
  type StoredRoom,
} from './store.ts';
import { PAGES, registerOrganizerAuth, type OrganizerAuthOptions } from './organizers.ts';
import { MAX_RELAY, verifyE2eeKey } from '../../packages/protocol/e2ee.ts';
import { SfuControl, type SfuEvent } from './sfu.ts';

export interface ServerOptions {
  database?: string;
  origins?: string[];
  iceServers?: RTCIceServer[];
  staticDir?: string;
  maxRooms?: number;
  trustProxy?: boolean;
  roomLifetimeMs?: number;
  // Optional coturn relay (`use-auth-secret`). Only authenticated room members receive
  // time-limited credentials derived from this secret, never the secret itself.
  turn?: { secret: string; urls: string[] };
  // ORGANIZER_AUTH=app: only signed-in organisers may create rooms. Without it the app
  // does not check organisers and relies on the reverse proxy, as before.
  organizerAuth?: OrganizerAuthOptions;
  // MEDIA_MODES: which media modes rooms may use. Default: P2P only, exactly as before.
  mediaModes?: MediaMode[];
  // The SFU of the server mode, required when `mediaModes` contains `sfu`.
  sfu?: { url: string; secret: string; roomLimit?: number; maxKbps?: number };
  // Receives the diagnostic log lines (`signal pair`). Default: one JSON line on stdout.
  log?: (message: string, fields: Record<string, string | number>) => void;
}
// Participants per room in the server mode and the camera budget clients use there.
const SFU_ROOM_LIMIT = MAX_PARTICIPANTS;
const SFU_MAX_KBPS = 1500;
const SFU_LAYERS = ['l', 'h'];
// SDP of one browser offer or answer towards the SFU; the SFU's own offers are larger.
const MAX_SFU_SDP = 60_000;
// TURN REST credentials (draft-uberti-behave-turn-rest, coturn `use-auth-secret`):
// username `<expiry-unix>:<peer>`, credential base64(HMAC-SHA1(secret, username)).
export function turnCredentials(secret: string, peer: string, expiresAt: number) {
  const username = `${Math.floor(expiresAt / 1000)}:${peer}`;
  return { username, credential: createHmac('sha1', secret).update(username).digest('base64') };
}
// Relay credentials stay valid for the rest of the room plus a margin, so a running
// allocation can be refreshed until the conference ends.
const TURN_MARGIN_MS = 2 * 60 * 60_000;
interface Client {
  socket: WebSocket;
  id: string;
  session: string;
  host: boolean;
  room: string;
  certificate?: string;
  admission?: Admission;
  // Random value sent in `hello`, and the session key this connection has signed it with.
  challenge: string;
  key?: { x?: string; y?: string };
  ready: boolean;
  // Server mode: the participant's signed key for receiving media keys (VC-E2EE-KEY),
  // and the ID of its current SFU session.
  e2ee?: string;
  sfu?: string;
  lastSeen: number;
  messages: number;
  windowStart: number;
  // Signals of this connection to peer IDs that are not in the room: one counter, so that
  // random IDs cannot grow the server's memory.
  strayDrops: number;
  // Time of the last `diag` answer; at most one per second.
  lastDiag: number;
}
// Signals of one ordered pair of participants. Counts only: the server never reads the
// signal tokens (SDP with addresses).
interface SignalCount {
  forwarded: number;
  dropped: number;
}
// Longest peer ID a `diag` request may name; real IDs are UUIDs.
const MAX_DIAG_PEER = 64;
const DIAG_INTERVAL_MS = 1000;
const defaultLog = (message: string, fields: Record<string, string | number>) =>
  console.info(JSON.stringify({ level: 'info', msg: message, ...fields }));
interface SignedCommand {
  command: AdminCommand;
  token: string;
  stateToken: string | null;
}
const ERROR_TEXT: Record<string, string> = {
  auth: 'Der Link oder das Konferenzpasswort ist ungültig.',
  locked: 'Die Konferenz ist für neue Teilnehmer gesperrt.',
  full: 'Die Konferenz hat bereits 30 Teilnehmer.',
  'waiting-full':
    'Gerade warten zu viele Personen auf Einlass. Ein neuer Versuch folgt automatisch.',
  expired: 'Diese Konferenz ist beendet oder abgelaufen.',
  protocol: 'Die Nachricht konnte nicht sicher verarbeitet werden.',
  unavailable: 'Bitte versuche es in einem Moment erneut.',
  busy: 'Diese Teilnahme ist noch über eine ältere Verbindung angemeldet. Ein neuer Versuch folgt automatisch.',
  'host-busy':
    'Der Gastgeberlink ist bereits in einem anderen Fenster verbunden. Ein neuer Versuch folgt automatisch.',
  removed: 'Der Gastgeber hat deine Teilnahme beendet.',
  denied: 'Der Gastgeber hat deine Teilnahme abgelehnt.',
  outdated: 'Diese Seite ist nicht mehr aktuell. Bitte lade sie neu, um wieder teilzunehmen.',
};
// Both keys are validated P-256 public keys.
const sameKey = (a: { x?: string; y?: string } | undefined, b: { x?: string; y?: string }) =>
  !!a && a.x === b.x && a.y === b.y;
// Close code for rejections the client should retry (RFC 6455: Try Again Later).
const RETRY_LATER = 1013;
// Seats: the host and every connection with a host-signed admission occupy one of the
// MAX_PARTICIPANTS seats; one stays free for the host while it is away. Connections the
// host has not admitted yet, waiting guests included, take no seat. They have their own
// allowance of MAX_PENDING per room, as large as the room, so that everybody can arrive
// at once, and cannot crowd out admitted participants.
const MAX_PENDING = MAX_PARTICIPANTS;
const admitted = (c: Client) => c.host || !!c.admission;
const seatFree = (others: Client[], host = false) =>
  others.filter(admitted).length <
  MAX_PARTICIPANTS - (!host && !others.some((p) => p.host) ? 1 : 0);

export async function buildServer(options: ServerOptions = {}) {
  const origins = options.origins || ['http://localhost:4310'];
  if (!origins.length || origins.some((x) => new URL(x).origin !== x))
    throw new Error('ALLOWED_ORIGIN muss exakte Ursprünge ohne Pfad enthalten.');
  if (
    options.organizerAuth &&
    origins.some(
      (x) =>
        !x.startsWith('https://') &&
        !['localhost', '127.0.0.1', '[::1]'].includes(new URL(x).hostname),
    )
  )
    throw new Error('ORGANIZER_AUTH=app verlangt HTTPS-Ursprünge (außer localhost).');
  const iceServers = options.iceServers || [];
  if (
    iceServers.some(
      (s) =>
        ![].concat(s.urls as never).every((u) => /^stuns?:[^\s]+$/.test(String(u))) ||
        s.username ||
        s.credential,
    )
  )
    throw new Error('Nur eigene STUN-URLs sind erlaubt; TURN nur über TURN_SECRET.');
  const turn = options.turn;
  if (
    turn &&
    (turn.secret.length < 16 ||
      !turn.urls.length ||
      turn.urls.some((u) => !/^turns?:[^\s?]+(\?transport=(udp|tcp))?$/.test(u)))
  )
    throw new Error('TURN_SECRET (mindestens 16 Zeichen) und gültige TURN_URLS sind nötig.');
  const relayFor = (peer: string, roomExpiresAt: number): RTCIceServer[] =>
    turn
      ? [
          ...iceServers,
          {
            urls: [...turn.urls],
            ...turnCredentials(
              turn.secret,
              peer,
              Math.max(roomExpiresAt, Date.now()) + TURN_MARGIN_MS,
            ),
          },
        ]
      : iceServers;
  const mediaModes: MediaMode[] = options.mediaModes?.length ? [...options.mediaModes] : ['p2p'];
  const offersSfu = mediaModes.includes('sfu');
  if (offersSfu && !options.sfu)
    throw new Error('MEDIA_MODES mit sfu braucht die SFU-Steuerverbindung und ihr Geheimnis.');
  const sfuLimits = {
    roomLimit: Math.min(
      MAX_PARTICIPANTS,
      Math.max(2, Math.floor(options.sfu?.roomLimit ?? SFU_ROOM_LIMIT)),
    ),
    maxKbps: Math.min(10_000, Math.max(150, Math.floor(options.sfu?.maxKbps ?? SFU_MAX_KBPS))),
  };
  if (offersSfu && Object.values(sfuLimits).some((v) => !Number.isFinite(v)))
    throw new Error('SFU_ROOM_LIMIT und SFU_MAX_KBPS müssen Zahlen sein.');
  const sfu = offersSfu ? new SfuControl(options.sfu!.url, options.sfu!.secret) : undefined;
  // SFU session ID -> the signaling connection it belongs to. A session lives only as long
  // as its authorized signaling connection.
  const sfuSessions = new Map<string, Client>();
  const app = Fastify({
    logger: false,
    trustProxy: options.trustProxy || false,
    bodyLimit: 16_384,
    requestTimeout: 15_000,
  });
  const store = new RoomStore(options.database || resolve('data/rooms.sqlite'));
  const rooms = new Map<string, Map<string, Client>>();
  // Room -> `${from} ${to}` -> signal counts. A pair exists only while the sender is a ready
  // member and the target is in the room; it is removed when either of them leaves, so a
  // room holds at most MAX_PARTICIPANTS * (MAX_PARTICIPANTS + MAX_PENDING) pairs, in memory.
  const signalPairs = new Map<string, Map<string, SignalCount>>();
  const log = options.log ?? defaultLog;
  const pairCount = (room: string, from: string, to: string): SignalCount =>
    signalPairs.get(room)?.get(`${from} ${to}`) ?? { forwarded: 0, dropped: 0 };
  const countSignal = (c: Client, to: string, peers: Map<string, Client>, forwarded: boolean) => {
    if (!peers.has(to)) {
      c.strayDrops++;
      return;
    }
    let pairs = signalPairs.get(c.room);
    if (!pairs) {
      pairs = new Map();
      signalPairs.set(c.room, pairs);
    }
    const key = `${c.id} ${to}`;
    const count = pairs.get(key) ?? { forwarded: 0, dropped: 0 };
    if (forwarded) count.forwarded++;
    else count.dropped++;
    pairs.set(key, count);
  };
  // A participant left: forget its pairs, and log those that look wrong (drops, or signals
  // one way but none forwarded back). Only counts and the first 8 characters of both peer
  // IDs; no room, names, addresses or tokens.
  const forgetSignals = (c: Client) => {
    const pairs = signalPairs.get(c.room);
    if (!pairs) return;
    const others = new Set<string>();
    for (const key of pairs.keys()) {
      const [from, to] = key.split(' ');
      if (from === c.id) others.add(to);
      else if (to === c.id) others.add(from);
    }
    for (const other of others) {
      const out = pairs.get(`${c.id} ${other}`) ?? { forwarded: 0, dropped: 0 };
      const back = pairs.get(`${other} ${c.id}`) ?? { forwarded: 0, dropped: 0 };
      pairs.delete(`${c.id} ${other}`);
      pairs.delete(`${other} ${c.id}`);
      if (out.dropped || back.dropped || !out.forwarded !== !back.forwarded)
        log('signal pair', {
          peer: c.id.slice(0, 8),
          other: other.slice(0, 8),
          sentForwarded: out.forwarded,
          sentDropped: out.dropped,
          receivedForwarded: back.forwarded,
          receivedDropped: back.dropped,
          ...(c.strayDrops ? { strayDropped: c.strayDrops } : {}),
        });
    }
    if (!pairs.size) signalPairs.delete(c.room);
  };
  const authAttempts = new Map<string, { count: number; until: number }>();
  const send = (socket: WebSocket, message: ServerMessage) => {
    if (socket.readyState !== 1 || socket.bufferedAmount >= 1_000_000) return false;
    socket.send(JSON.stringify(message));
    return true;
  };
  const fail = (socket: WebSocket, code: string, close: boolean | number = true) => {
    send(socket, { type: 'error', code, message: ERROR_TEXT[code] || ERROR_TEXT.protocol });
    if (close) socket.close(close === true ? 1008 : close, code);
  };
  const live = (id: string) => {
    let peers = rooms.get(id);
    if (!peers) {
      peers = new Map();
      rooms.set(id, peers);
    }
    return peers;
  };
  const broadcast = (id: string, message: ServerMessage, except?: string) =>
    rooms.get(id)?.forEach((c) => {
      if (c.id !== except) send(c.socket, message);
    });
  // Ends a participant's SFU session. `reason` reaches the browser, unless it is gone.
  const sfuLeave = (c: Client, reason?: (ServerMessage & { type: 'sfu-closed' })['reason']) => {
    if (!c.sfu) return;
    sfu?.send({ type: 'leave', session: c.sfu });
    sfuSessions.delete(c.sfu);
    c.sfu = undefined;
    if (reason) send(c.socket, { type: 'sfu-closed', reason });
  };
  // Removal and the end of a room take effect in the SFU at once, independent of the
  // signaling connections: every subscription of the removed participant ends.
  const sfuKick = (room: string, peer: string) => {
    sfu?.send({ type: 'kick', room, peer });
    for (const [id, c] of sfuSessions)
      if (c.room === room && c.id === peer) {
        sfuSessions.delete(id);
        c.sfu = undefined;
      }
  };
  const sfuCloseRoom = (room: string) => {
    sfu?.send({ type: 'close-room', room });
    for (const [id, c] of sfuSessions)
      if (c.room === room) {
        sfuSessions.delete(id);
        c.sfu = undefined;
        send(c.socket, { type: 'sfu-closed', reason: 'room-closed' });
      }
  };
  // Server-mode messages of an authenticated connection. Only admitted participants with
  // proven session key (`ready`) of a room in the server mode take part; whatever they
  // send to each other is end-to-end encrypted and opaque here.
  const handleSfu = (c: Client, room: StoredRoom, m: Record<string, unknown>) => {
    const member =
      offersSfu &&
      mediaMode(room.state) === 'sfu' &&
      c.ready &&
      !!c.admission &&
      !room.state.revoked.includes(c.id);
    if (!member) {
      if (m.type === 'sfu-join')
        send(c.socket, { type: 'sfu-closed', reason: offersSfu ? 'rejected' : 'not-allowed' });
      else fail(c.socket, 'protocol', false);
      return;
    }
    const peers = live(room.id);
    if (m.type === 'sfu-join' && typeof m.sdp === 'string' && m.sdp.length <= MAX_SFU_SDP) {
      sfuLeave(c);
      if (!sfu?.connected) {
        send(c.socket, { type: 'sfu-closed', reason: 'unavailable' });
        return;
      }
      const inRoom = [...sfuSessions.values()].filter((p) => p.room === room.id).length;
      if (inRoom >= sfuLimits.roomLimit) {
        send(c.socket, { type: 'sfu-closed', reason: 'room-full' });
        return;
      }
      const session = randomSecret();
      c.sfu = session;
      sfuSessions.set(session, c);
      sfu.send({
        type: 'join',
        session,
        room: room.id,
        peer: c.id,
        sdp: m.sdp,
        maxRoomSize: sfuLimits.roomLimit,
      });
    } else if (
      m.type === 'sfu-answer' &&
      typeof m.sdp === 'string' &&
      m.sdp.length <= MAX_SFU_SDP
    ) {
      if (c.sfu) sfu?.send({ type: 'answer', session: c.sfu, sdp: m.sdp });
    } else if (
      m.type === 'sfu-layer' &&
      isUuid(m.publisher) &&
      SFU_LAYERS.includes(String(m.rid))
    ) {
      if (c.sfu)
        sfu?.send({
          type: 'layer',
          session: c.sfu,
          publisher: m.publisher.toLowerCase(),
          rid: m.rid as 'l' | 'h',
        });
    } else if (m.type === 'sfu-leave') sfuLeave(c);
    else if (
      m.type === 'relay' &&
      typeof m.data === 'string' &&
      m.data.length <= MAX_RELAY &&
      (m.to === undefined || isUuid(m.to))
    ) {
      const message: ServerMessage = { type: 'relay', from: c.id, data: m.data };
      for (const p of m.to === undefined ? peers.values() : [peers.get(m.to)])
        if (p && p !== c && p.ready && p.admission && !room.state.revoked.includes(p.id))
          send(p.socket, message);
    } else if (
      m.type === 'e2ee-epoch' &&
      c.host &&
      isUuid(m.to) &&
      typeof m.token === 'string' &&
      m.token.length <= 8000
    ) {
      // Only the host hands out media keys, and only to admitted participants.
      const target = peers.get(m.to);
      if (target?.admission && !target.host && !room.state.revoked.includes(target.id))
        send(target.socket, { type: 'e2ee-epoch', token: m.token });
    } else fail(c.socket, 'protocol', false);
  };
  if (sfu) {
    sfu.onEvent = (event: SfuEvent) => {
      const c = sfuSessions.get(event.session);
      if (!c || c.sfu !== event.session) return;
      if (event.type === 'answer' && event.sdp)
        send(c.socket, { type: 'sfu-answer', sdp: event.sdp });
      else if (event.type === 'offer' && event.sdp)
        send(c.socket, { type: 'sfu-offer', sdp: event.sdp });
      else if (event.type === 'layer' && isUuid(event.publisher) && SFU_LAYERS.includes(event.rid!))
        send(c.socket, { type: 'sfu-layer', publisher: event.publisher, rid: event.rid! });
      else if (event.type === 'connected') send(c.socket, { type: 'sfu-connected' });
      else if (event.type === 'closed') {
        sfuSessions.delete(event.session);
        c.sfu = undefined;
        const reason = SFU_CLOSE_REASONS.find((r) => r === event.reason) ?? 'failed';
        send(c.socket, { type: 'sfu-closed', reason });
      }
    };
    // The SFU has dropped every session; the browsers join again once it is back.
    sfu.onDown = () => {
      for (const c of sfuSessions.values()) {
        c.sfu = undefined;
        send(c.socket, { type: 'sfu-closed', reason: 'unavailable' });
      }
      sfuSessions.clear();
    };
    sfu.start();
  }
  const roomInfo = (r: StoredRoom): RoomInfo => ({
    id: r.id,
    title: r.title,
    expiresAt: r.expiresAt,
    passwordRequired: !!r.passwordHash,
    locked: r.state.locked,
    version: r.state.version,
    participants: rooms.get(r.id)?.size ?? 0,
    ...(r.state.media ? { media: r.state.media } : {}),
  });
  // Current hosts also sign the bare state of each admin command, which the server may
  // keep: unlike the command it never contains a readable access token. Older hosts send
  // none; their states remain valid but are restored without signature.
  const verifyCommand = async (
    room: StoredRoom,
    token: unknown,
    state: unknown,
  ): Promise<SignedCommand> => {
    if (typeof token !== 'string') throw new Error('invalid');
    const command = await verifyAdmin(token, room.hostPublic, room.id);
    if (state === undefined) return { command, token, stateToken: null };
    if (
      typeof state !== 'string' ||
      state.length > 110_000 ||
      !sameState(await verifyRoomState(state, room.hostPublic, room.id), command)
    )
      throw new Error('invalid');
    return { command, token, stateToken: state };
  };
  // Applies a verified admin command of the host `self` only if it is the next version
  // of the stored state and keeps every earlier revocation: a command that arrives late
  // or twice can neither admit a removed participant again nor replace a newer state.
  // Reads the room afresh and never awaits, so two sockets cannot take the same version.
  const applyAdmin = ({ command, token, stateToken }: SignedCommand, id: string, self: string) => {
    const room = store.get(id);
    if (
      !room ||
      room.state.ended ||
      command.version !== room.state.version + 1 ||
      command.target === self ||
      room.state.revoked.some((peer) => !command.revoked.includes(peer)) ||
      // A room switches only to a media mode this server offers.
      (mediaMode(command) !== mediaMode(room.state) && !mediaModes.includes(mediaMode(command)))
    )
      return false;
    const leftSfu = mediaMode(room.state) === 'sfu' && mediaMode(command) !== 'sfu';
    room.state = roomState(command);
    room.stateToken = stateToken;
    // A removal and a renewal without removal (`rotate`) both renew the access token.
    const rotated =
      (command.action === 'remove' || command.action === 'rotate') && !!command.accessToken;
    if (rotated) room.accessHash = hashToken(command.accessToken!);
    store.update(room);
    const peers = rooms.get(id) ?? new Map<string, Client>();
    // Such a command carries the new access token in readable form. Only the host and
    // participants it has admitted and not revoked may receive it. A host-signed
    // admission counts even before `ready`: a guest just admitted, or returning
    // after a network drop with proof of its session key.
    for (const c of peers.values())
      if (!rotated || c.host || (c.admission && !room.state.revoked.includes(c.id)))
        send(c.socket, { type: 'admin', token });
    if (command.action === 'remove' && command.target) {
      sfuKick(id, command.target);
      const target = peers.get(command.target);
      if (target) fail(target.socket, 'removed');
    }
    if (command.ended || leftSfu) sfuCloseRoom(id);
    // Sockets without an admission authenticated with the old access token.
    // They must authenticate again with the current one.
    if (rotated)
      for (const c of peers.values())
        if (!c.host && !c.admission && c.id !== command.target)
          c.socket.close(RETRY_LATER, 'reauthenticate');
    if (command.ended) for (const c of peers.values()) c.socket.close(1000, 'ended');
    return true;
  };

  const tooMany = 'Zu viele Versuche. Bitte kurz warten.';
  await app.register(rateLimit, {
    global: false,
    max: 100,
    timeWindow: '1 minute',
    keyGenerator: (request) => addressKey(request.ip),
    errorResponseBuilder: () => ({ statusCode: 429, error: tooMany }),
  });
  await app.register(websocket, { options: { maxPayload: 128_000, perMessageDeflate: false } });
  app.addHook('onRequest', async (request, reply) => {
    const origin = request.headers.origin;
    if (origin && !origins.includes(origin))
      return reply.code(403).send({ error: 'Dieser Ursprung ist nicht freigegeben.' });
    if (
      request.method !== 'GET' &&
      request.method !== 'HEAD' &&
      (!origin || !origins.includes(origin))
    )
      return reply.code(403).send({ error: 'Ein gültiger Ursprung ist erforderlich.' });
  });
  app.addHook('onSend', async (request, reply, payload) => {
    reply.header('Referrer-Policy', 'no-referrer');
    reply.header('X-Content-Type-Options', 'nosniff');
    reply.header('Cross-Origin-Opener-Policy', 'same-origin');
    reply.header('Cross-Origin-Embedder-Policy', 'require-corp');
    reply.header('Cross-Origin-Resource-Policy', 'same-origin');
    reply.header('X-Frame-Options', 'DENY');
    reply.header(
      'Permissions-Policy',
      'camera=(self), microphone=(self), display-capture=(self), geolocation=(), payment=()',
    );
    reply.header(
      'Content-Security-Policy',
      "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' blob: data:; media-src 'self' blob:; worker-src 'self' blob:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'",
    );
    if (request.url.startsWith('/api/')) reply.header('Cache-Control', 'no-store');
    return payload;
  });
  app.setErrorHandler((error, _request, reply) => {
    const status = Number((error as { statusCode?: number }).statusCode) || 500;
    reply
      .code(status >= 400 && status <= 599 ? status : 500)
      // The rate limit's own text tells people to wait instead of reporting a failure.
      .send({ error: status === 429 ? tooMany : 'Die Anfrage konnte nicht verarbeitet werden.' });
  });
  const organizers = options.organizerAuth
    ? registerOrganizerAuth(app, { ...options.organizerAuth, origins })
    : undefined;
  app.get('/api/health', async () => ({ status: 'ok', version: '0.1.0' }));
  app.get('/api/config', async () => ({
    maxParticipants: MAX_PARTICIPANTS,
    iceServers,
    version: '0.1.0',
    ...(organizers ? { organizerAuth: true } : {}),
    // Only when the operator offers the server mode; absent means P2P only.
    ...(offersSfu ? { mediaModes } : {}),
    diagnostics: true,
    // The relay's addresses for the connection test on /test, never credentials: members
    // get those only after authentication (see relayFor).
    ...(turn ? { turnUrls: [...turn.urls] } : {}),
  }));
  app.post(
    '/api/rooms',
    { config: { rateLimit: { max: 6, timeWindow: '1 minute' } } },
    async (request, reply) => {
      if (organizers && !organizers.mayCreateRoom(request, reply)) return reply;
      const body = request.body as {
        title?: unknown;
        password?: unknown;
        durationMinutes?: unknown;
        hostPublic?: unknown;
        roomId?: unknown;
        state?: unknown;
      } | null;
      if (
        !body ||
        !isPublicKey(body.hostPublic) ||
        (body.password !== undefined &&
          (typeof body.password !== 'string' || body.password.length > 200))
      )
        return reply.code(400).send({ error: 'Ungültige Raumdaten.' });
      // Current hosts sign the initial state, including the waiting-room choice, for a
      // room ID they choose. Kept from the start, it reaches the host link on any device.
      // Older hosts send neither; their rooms get an ID and the unsigned initial state.
      let id: string = randomUUID();
      let state: RoomState = initialState();
      let stateToken: string | null = null;
      if (body.state !== undefined || body.roomId !== undefined) {
        try {
          if (!isUuid(body.roomId) || typeof body.state !== 'string' || body.state.length > 8000)
            throw new Error('invalid');
          state = await verifyRoomState(body.state, body.hostPublic, body.roomId);
        } catch {
          return reply.code(400).send({ error: 'Ungültige Raumdaten.' });
        }
        if (
          !sameState(state, {
            ...initialState(),
            waitingRoom: state.waitingRoom,
            chat: state.chat,
            whiteboard: state.whiteboard,
            media: state.media,
          })
        )
          return reply.code(400).send({ error: 'Ungültige Raumdaten.' });
        if (store.exists(body.roomId))
          return reply.code(409).send({ error: 'Diese Raumkennung ist bereits vergeben.' });
        id = body.roomId;
        stateToken = body.state;
      }
      if (!mediaModes.includes(mediaMode(state)))
        return reply.code(400).send({
          error:
            mediaMode(state) === 'sfu'
              ? 'Dieser Server bietet keinen Servermodus an.'
              : 'Dieser Server erlaubt nur Konferenzen über den Server. Bitte die Seite neu laden.',
        });
      if (store.count() >= (options.maxRooms || 100))
        return reply
          .code(503)
          .send({ error: 'Zurzeit können keine weiteren Räume erstellt werden.' });
      const duration = body.durationMinutes === undefined ? 120 : Number(body.durationMinutes);
      if (!Number.isInteger(duration) || duration < 15 || duration > 1440)
        return reply
          .code(400)
          .send({ error: 'Die Gültigkeit muss zwischen 15 Minuten und 24 Stunden liegen.' });
      const accessToken = randomSecret();
      const hostToken = randomSecret();
      const room: StoredRoom = {
        id,
        title: cleanName(body.title, 'Unsere Konferenz'),
        expiresAt: Date.now() + (options.roomLifetimeMs || duration * 60_000),
        hostPublic: body.hostPublic,
        hostHash: hashToken(hostToken),
        accessHash: hashToken(accessToken),
        passwordHash: body.password ? await hashPassword(body.password as string) : null,
        state,
        stateToken,
      };
      // The password hash above is awaited; the ID may have been taken meanwhile.
      if (store.exists(id))
        return reply.code(409).send({ error: 'Diese Raumkennung ist bereits vergeben.' });
      store.create(room);
      return reply.code(201).send({ room: roomInfo(room), accessToken, hostToken });
    },
  );
  app.get<{ Params: { id: string } }>('/api/rooms/:id', async (request, reply) => {
    const room = UUID.test(request.params.id) ? store.get(request.params.id) : undefined;
    const access = request.headers['x-room-access'];
    const host = request.headers['x-host-access'];
    if (
      !room ||
      room.state.ended ||
      typeof access !== 'string' ||
      !matchesToken(access, room.accessHash) ||
      (host !== undefined && (typeof host !== 'string' || !matchesToken(host, room.hostHash)))
    )
      return reply.code(404).send({
        error:
          'Diese Einladung ist ungültig, abgelaufen oder wurde erneuert. Bitte den aktuellen Link verwenden.',
      });
    return {
      ...roomInfo(room),
      ...(typeof host === 'string'
        ? { state: room.state, ...(room.stateToken ? { stateToken: room.stateToken } : {}) }
        : {}),
    };
  });

  app.get<{ Params: { id: string } }>(
    '/api/rooms/:id/socket',
    { websocket: true },
    (socket, request) => {
      if (!request.headers.origin || !origins.includes(request.headers.origin)) {
        socket.close(1008, 'origin');
        return;
      }
      let client: Client | undefined;
      let authenticating = false;
      let chain = Promise.resolve();
      const authTimeout = setTimeout(() => socket.close(1008, 'auth-timeout'), 8000);
      socket.on('pong', () => {
        if (client) client.lastSeen = Date.now();
      });
      socket.on('message', (raw) => {
        if (Buffer.byteLength(raw as Buffer) > 128_000) {
          socket.close(1009);
          return;
        }
        chain = chain
          .then(async () => {
            let m: Record<string, unknown>;
            try {
              m = JSON.parse(raw.toString());
            } catch {
              fail(socket, 'protocol');
              return;
            }
            if (!m || typeof m.type !== 'string') {
              fail(socket, 'protocol');
              return;
            }
            const room = store.get(request.params.id);
            if (!room || room.state.ended) {
              fail(socket, 'expired');
              return;
            }
            if (!client) {
              if (m.type !== 'auth' || authenticating) {
                fail(socket, 'auth');
                return;
              }
              authenticating = true;
              const attempt = authAttempts.get(addressKey(request.ip));
              if (attempt && attempt.until > Date.now() && attempt.count >= 100) {
                fail(socket, 'unavailable', RETRY_LATER);
                return;
              }
              authAttempts.set(addressKey(request.ip), {
                count: (attempt && attempt.until > Date.now() ? attempt.count : 0) + 1,
                until: Date.now() + 60_000,
              });
              const host =
                typeof m.hostToken === 'string' && matchesToken(m.hostToken, room.hostHash);
              // A host that changed the room while its connection was down hands over the
              // signed commands the server missed, oldest first, before its access token is
              // checked: a removal in between has rotated that token. Commands the server
              // already has are skipped; the first one that does not fit ends the catch-up.
              if (host && Array.isArray(m.admin) && m.admin.length <= MAX_CATCH_UP) {
                const missed: SignedCommand[] = [];
                try {
                  for (const entry of m.admin as ({ token?: unknown; state?: unknown } | null)[])
                    missed.push(await verifyCommand(room, entry?.token, entry?.state));
                } catch {
                  /* The commands before an invalid one still apply. */
                }
                // Only a link that knows the access token valid now may move it on: as
                // `accessToken`, as `accessBase` (the token before its first missed
                // command) or inside a missed removal or renewal (`rotate`) the server has
                // already applied. A host link from before a removal or renewal stays
                // locked out, signed commands or not.
                const accessHash = store.get(room.id)?.accessHash ?? '';
                const offered = [
                  m.accessToken,
                  m.accessBase,
                  ...missed.map((s) => s.command.accessToken),
                ];
                if (!offered.some((t) => typeof t === 'string' && matchesToken(t, accessHash)))
                  missed.length = 0;
                for (const signed of missed) {
                  const known = store.get(room.id)?.state;
                  const { version } = signed.command;
                  if (known && version < known.version) continue;
                  if (known && version === known.version && sameState(known, signed.command))
                    continue;
                  if (!applyAdmin(signed, room.id, String(m.peer))) break;
                }
                Object.assign(room, store.get(room.id));
              }
              if (
                !isUuid(m.peer) ||
                !isUuid(m.session) ||
                typeof m.accessToken !== 'string' ||
                !matchesToken(m.accessToken, room.accessHash) ||
                (!host &&
                  !(await checkPassword(
                    typeof m.password === 'string' && m.password.length <= 200 ? m.password : '',
                    room.passwordHash,
                  )))
              ) {
                fail(socket, 'auth');
                return;
              }
              // A fresh signature with the session key proves that the same device and
              // session returns. It lets a guest back into a locked room and lets any
              // participant replace its own half-open socket before the heartbeat notices it.
              let resumeAdmission: Admission | undefined;
              if (typeof m.certificate === 'string' && typeof m.resume === 'string') {
                try {
                  const previous = await verifyRenewableAdmission(
                    m.certificate,
                    room.hostPublic,
                    room.id,
                  );
                  if (
                    previous.peer === m.peer &&
                    previous.session === m.session &&
                    previous.role === (host ? 'host' : 'guest')
                  ) {
                    await verifyRenewal(m.resume, previous);
                    resumeAdmission = previous;
                  }
                } catch {
                  /* A bad resume proof cannot bypass room locking or replace a connection. */
                }
              }
              // No await from here until the client is registered. A removal may have
              // rotated the access token or revoked this peer during the checks above, and
              // an empty room entry may be removed in between.
              const current = store.get(room.id);
              if (!current || current.state.ended) {
                fail(socket, 'expired');
                return;
              }
              if (
                !matchesToken(m.accessToken, current.accessHash) ||
                current.state.revoked.includes(String(m.peer))
              ) {
                fail(socket, 'auth');
                return;
              }
              if (!host && current.state.locked && !resumeAdmission) {
                fail(socket, 'locked');
                return;
              }
              const peers = live(room.id);
              const existing = peers.get(String(m.peer));
              const replaced =
                existing &&
                resumeAdmission &&
                existing.session === m.session &&
                existing.host === host
                  ? existing
                  : undefined;
              if (existing && !replaced) {
                fail(socket, 'busy', RETRY_LATER);
                return;
              }
              if (host && [...peers.values()].some((p) => p.host && p !== replaced)) {
                fail(socket, 'host-busy', RETRY_LATER);
                return;
              }
              const others = [...peers.values()].filter((p) => p !== replaced);
              if (!seatFree(others, host)) {
                fail(socket, 'full');
                return;
              }
              if (
                !host &&
                !resumeAdmission &&
                others.filter((p) => !admitted(p)).length >= MAX_PENDING
              ) {
                fail(socket, 'waiting-full', RETRY_LATER);
                return;
              }
              if (replaced) {
                peers.delete(replaced.id);
                replaced.socket.terminate();
              }
              clearTimeout(authTimeout);
              client = {
                socket,
                id: String(m.peer),
                session: String(m.session),
                host,
                room: room.id,
                ready: false,
                lastSeen: Date.now(),
                messages: 0,
                windowStart: Date.now(),
                strayDrops: 0,
                lastDiag: 0,
                admission: resumeAdmission,
                certificate: resumeAdmission ? (m.certificate as string) : undefined,
                challenge: randomSecret(),
              };
              peers.set(client.id, client);
              send(socket, {
                type: 'hello',
                hostPeer: [...peers.values()].find((p) => p.host && p.ready)?.id || null,
                peers: [...peers.values()]
                  .filter((p) => p.ready && p.certificate)
                  .map((p) => ({
                    id: p.id,
                    certificate: p.certificate!,
                    ...(p.e2ee ? { e2ee: p.e2ee } : {}),
                  })),
                iceServers: relayFor(client.id, current.expiresAt),
                expiresAt: current.expiresAt,
                challenge: client.challenge,
                // Tells a returning host which of its commands the server still lacks.
                version: current.state.version,
                ...(offersSfu ? { sfu: sfuLimits } : {}),
              });
              return;
            }
            if (Date.now() - client.windowStart > 10_000) {
              client.windowStart = Date.now();
              client.messages = 0;
            }
            if (++client.messages > 1200) {
              fail(socket, 'unavailable');
              return;
            }
            const peers = live(room.id);
            if (m.type === 'possession' && typeof m.proof === 'string' && !client.key) {
              // Participant and session IDs are chosen by the connection itself, and
              // certificates are public. Only this signature of the connection's own
              // challenge shows which session key it actually holds.
              try {
                client.key = await verifyPossession(m.proof, {
                  room: room.id,
                  peer: client.id,
                  session: client.session,
                  challenge: client.challenge,
                });
              } catch {
                fail(socket, 'auth');
              }
            } else if (m.type === 'ready' && typeof m.certificate === 'string') {
              const admission = await verifyAdmission(m.certificate, room.hostPublic, room.id);
              if (
                admission.peer !== client.id ||
                admission.session !== client.session ||
                admission.role !== (client.host ? 'host' : 'guest') ||
                room.state.revoked.includes(admission.peer)
              ) {
                fail(socket, 'auth');
                return;
              }
              // A copied certificate is worthless without its session key. Pages from
              // before this check never prove the key and are asked to reload.
              if (!sameKey(client.key, admission.key)) {
                fail(socket, client.key ? 'auth' : 'outdated');
                return;
              }
              if (!admitted(client) && !seatFree([...peers.values()].filter((p) => p !== client))) {
                fail(socket, 'full');
                return;
              }
              // Server mode: the participant's key for receiving media keys, signed with
              // the session key of this very admission. Others verify it again.
              let e2ee: string | undefined;
              if (offersSfu && typeof m.e2ee === 'string')
                try {
                  await verifyE2eeKey(m.e2ee, admission);
                  e2ee = m.e2ee;
                } catch {
                  /* Without a valid key this participant receives no media keys. */
                }
              if (store.get(room.id)?.state.revoked.includes(admission.peer)) {
                fail(socket, 'auth');
                return;
              }
              client.certificate = m.certificate;
              client.admission = admission;
              client.ready = true;
              client.e2ee = e2ee;
              broadcast(
                room.id,
                {
                  type: 'peer',
                  id: client.id,
                  certificate: m.certificate,
                  ...(e2ee ? { e2ee } : {}),
                },
                client.id,
              );
              if (client.host)
                broadcast(room.id, { type: 'host-available', id: client.id }, client.id);
            } else if (
              m.type === 'admit' &&
              typeof m.proof === 'string' &&
              m.proof.length < 8000 &&
              !client.host
            ) {
              const h = [...peers.values()].find((p) => p.host && p.ready);
              if (h) send(h.socket, { type: 'admit', from: client.id, proof: m.proof });
            } else if (
              m.type === 'renew' &&
              typeof m.token === 'string' &&
              m.token.length < 8000 &&
              client.admission &&
              client.certificate &&
              !client.host
            ) {
              const h = [...peers.values()].find((p) => p.host && p.ready);
              if (h)
                send(h.socket, {
                  type: 'renew',
                  from: client.id,
                  token: m.token,
                  certificate: client.certificate,
                });
            } else if (
              m.type === 'certificate' &&
              client.host &&
              typeof m.to === 'string' &&
              typeof m.certificate === 'string'
            ) {
              const target = peers.get(m.to);
              if (target) {
                // Remember the host's admission at once, so a removal that follows before
                // the guest reports `ready` still reaches this guest. Only if the target
                // has proven the certificate's session key on this connection: the host
                // also certifies a key it merely recognises from an earlier admission.
                try {
                  const admission = await verifyAdmission(m.certificate, room.hostPublic, room.id);
                  if (
                    admission.peer === target.id &&
                    admission.session === target.session &&
                    admission.role === (target.host ? 'host' : 'guest') &&
                    sameKey(target.key, admission.key) &&
                    !room.state.revoked.includes(admission.peer)
                  ) {
                    // Admitting takes a seat. Without one the guest gets the same answer
                    // as at the door, and the host learns why.
                    if (
                      !admitted(target) &&
                      !seatFree([...peers.values()].filter((p) => p !== target))
                    ) {
                      fail(target.socket, 'full');
                      fail(socket, 'full', false);
                      return;
                    }
                    target.admission = admission;
                  }
                } catch {
                  /* The guest verifies the certificate itself. */
                }
                send(target.socket, { type: 'certificate', certificate: m.certificate });
              }
            } else if (m.type === 'signal' && mediaMode(room.state) === 'sfu') {
              // Server mode: no direct connections, so no addresses between participants.
              // Late signals from the time before a switch are dropped silently.
              if (client.ready && typeof m.to === 'string') countSignal(client, m.to, peers, false);
            } else if (m.type === 'diag') {
              // Signal counts of the pairs this participant is part of. Connections not
              // admitted yet get no answer at all, so the request cannot probe the room
              // before admission; neither can a malformed or too frequent one.
              const now = Date.now();
              if (
                client.ready &&
                !room.state.revoked.includes(client.id) &&
                typeof m.peer === 'string' &&
                m.peer.length <= MAX_DIAG_PEER &&
                now - client.lastDiag >= DIAG_INTERVAL_MS
              ) {
                client.lastDiag = now;
                send(socket, {
                  type: 'diag',
                  peer: m.peer,
                  toPeer: { ...pairCount(room.id, client.id, m.peer) },
                  fromPeer: { ...pairCount(room.id, m.peer, client.id) },
                });
              }
            } else if (m.type.startsWith('sfu-') || m.type === 'relay' || m.type === 'e2ee-epoch') {
              handleSfu(client, room, m);
            } else if (
              m.type === 'signal' &&
              client.ready &&
              typeof m.to === 'string' &&
              typeof m.token === 'string' &&
              m.token.length < 110_000
            ) {
              const target = peers.get(m.to);
              const forwarded =
                !!target?.ready &&
                !room.state.revoked.includes(target.id) &&
                send(target.socket, {
                  type: 'signal',
                  from: client.id,
                  certificate: client.certificate!,
                  token: m.token,
                });
              countSignal(client, m.to, peers, forwarded);
            } else if (
              (m.type === 'waiting' || m.type === 'deny') &&
              client.host &&
              typeof m.to === 'string'
            ) {
              // Waiting-room decisions come only from the host socket and only concern
              // guests the host has not admitted. A removal of an admitted guest stays a
              // signed admin command. Guests sending these fall through to `protocol`.
              const target = peers.get(m.to);
              if (target && !target.host && !target.admission) {
                if (m.type === 'waiting') send(target.socket, { type: 'waiting' });
                else fail(target.socket, 'denied');
              }
            } else if (m.type === 'admin' && client.host && typeof m.token === 'string') {
              const signed = await verifyCommand(room, m.token, m.state);
              if (!applyAdmin(signed, room.id, client.id)) fail(socket, 'protocol', false);
            } else {
              fail(socket, 'protocol', false);
            }
          })
          .catch(() => fail(socket, 'protocol', false));
      });
      socket.on('close', () => {
        clearTimeout(authTimeout);
        if (!client) return;
        sfuLeave(client);
        const peers = rooms.get(client.room);
        if (peers?.get(client.id) === client) {
          peers.delete(client.id);
          forgetSignals(client);
          broadcast(client.room, { type: 'left', id: client.id });
        }
        if (!peers?.size) {
          rooms.delete(client.room);
          signalPairs.delete(client.room);
        }
      });
      socket.on('error', () => {
        socket.close();
      });
    },
  );

  const root = options.staticDir || resolve('apps/web/dist');
  if (existsSync(root)) {
    await app.register(staticFiles, { root, maxAge: 0, index: false, preCompressed: true });
    app.get('/', async (_request, reply) => reply.type('text/html').sendFile('index.html'));
    // The connection test: public on purpose, also with organiser accounts.
    app.get('/test', async (_request, reply) => reply.type('text/html').sendFile('index.html'));
    app.get<{ Params: { id: string } }>('/room/:id', async (request, reply) =>
      UUID.test(request.params.id)
        ? reply.type('text/html').sendFile('index.html')
        : reply.code(404).send({ error: 'Nicht gefunden.' }),
    );
    if (organizers)
      for (const page of PAGES)
        app.get(page, async (_request, reply) => reply.type('text/html').sendFile('index.html'));
    app.setNotFoundHandler(async (request, reply) => {
      if (
        request.method === 'GET' &&
        (request.url === '/' ||
          request.url === '/test/' ||
          /^\/room\/[0-9a-f-]+\/?$/.test(request.url))
      )
        return reply.type('text/html').sendFile('index.html');
      return reply.code(404).send({ error: 'Nicht gefunden.' });
    });
  }
  const heartbeat = setInterval(() => {
    for (const [id, peers] of rooms) {
      if (!peers.size) {
        rooms.delete(id);
        signalPairs.delete(id);
        continue;
      }
      const room = store.get(id);
      for (const c of peers.values()) {
        if (!room || room.state.ended) {
          send(c.socket, { type: 'ended' });
          c.socket.close(1000, 'expired');
        } else if (Date.now() - c.lastSeen > 90_000) c.socket.terminate();
        else c.socket.ping();
      }
    }
    for (const [ip, a] of authAttempts) if (a.until < Date.now()) authAttempts.delete(ip);
    store.cleanup();
    organizers?.cleanup();
  }, 30_000);
  heartbeat.unref();
  app.addHook('onClose', async () => {
    clearInterval(heartbeat);
    sfu?.close();
    for (const peers of rooms.values()) for (const c of peers.values()) c.socket.terminate();
    store.close();
    organizers?.close();
  });
  return app;
}
