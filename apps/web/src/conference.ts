import { shallowReactive } from 'vue';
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
  signWhiteboardClear,
  verifyAdmin,
  verifyAdmission,
  verifyChatDeletion,
  verifyMute,
  verifyRenewableAdmission,
  verifyInvitationProof,
  verifyRenewal,
  verifyRoomState,
  verifyWhiteboardClear,
} from '../../../packages/protocol/crypto.ts';
import {
  MAX_CATCH_UP,
  TOKEN,
  chatMode,
  initialState,
  isRoomState,
  mediaMode,
  roomState,
  sameState,
  waitingRoomOn,
  whiteboardMode,
  type Admission,
  type AdminCommand,
  type ChatMode,
  type Invite,
  type MediaMode,
  type PeerIdentity,
  type RoomInfo,
  type RoomState,
  type ServerMessage,
  type SfuOffer,
  type WhiteboardMode,
} from '../../../packages/protocol/index.ts';
import {
  CHAT_HISTORY,
  CHAT_RECEIVE_RATE,
  CHAT_SEND_RATE,
  RateLimit,
  cleanChatText,
  mayChat,
  parseChatPayload,
  type ChatPayload,
} from '../../../packages/protocol/chat.ts';
import {
  MAX_CLEARED,
  MAX_PART_POINTS,
  MAX_SNAPSHOT_PARTS,
  MAX_STROKE_POINTS,
  WHITEBOARD_RECEIVE_RATE,
  WHITEBOARD_SCALE,
  WHITEBOARD_SEND_RATE,
  WHITEBOARD_SYNC_RATE,
  isColor,
  isWidth,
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
  type OwnStroke,
  type SnapshotStroke,
} from '../../../packages/protocol/whiteboard.ts';
import { Board, strokeKey, type BoardChange, type Stroke } from './whiteboard.ts';
import { LocalMedia, type LocalStream } from './media/local.ts';
import { Mesh, type ChatSender, type NetworkStats, type PeerView } from './media/mesh.ts';
import { SfuTransport, encodedTransformSupport, type SfuStatus } from './media/sfu.ts';
import type { Transport } from './media/transport.ts';
import type { CameraStatus } from './media/camera.ts';
import { isResolutionChoice, type ResolutionChoice } from './media/quality.ts';
import { type Environment, type PeerDiagnostics, type ServerCounts } from './diagnostics/peer.ts';

const RESOLUTION_KEY = 'vidconfer-resolution';
// The server answers at most one diagnosis request per second and connection.
const DIAG_INTERVAL_MS = 1100;
const DIAG_TIMEOUT_MS = 2500;
const count = (value: unknown) =>
  Number.isSafeInteger(value) && (value as number) >= 0 ? (value as number) : undefined;
// The server's answer to `{ type: 'diag' }`, checked field by field.
function serverCounts(message: Record<string, unknown>): ServerCounts | undefined {
  const pair = (value: unknown) => {
    const v = value as { forwarded?: unknown; dropped?: unknown } | null;
    const forwarded = count(v?.forwarded);
    const dropped = count(v?.dropped);
    return forwarded === undefined || dropped === undefined ? undefined : { forwarded, dropped };
  };
  const toPeer = pair(message.toPeer);
  const fromPeer = pair(message.fromPeer);
  return toPeer && fromPeer ? { toPeer, fromPeer } : undefined;
}
export const SFU_UNSUPPORTED =
  'Diese Konferenz läuft über den Server und ist Ende-zu-Ende-verschlüsselt. Dieser Browser kann das nicht; bitte einen aktuellen Chrome, Edge, Firefox oder Safari verwenden.';

type AdmissionRequest = Pick<Admission, 'peer' | 'session' | 'name' | 'key'>;
export interface WaitingGuest {
  id: string;
  name: string;
  since: number;
}
export interface ChatEntry {
  key: string;
  id: string;
  from: string;
  name: string;
  host: boolean;
  self: boolean;
  at: number;
  text: string;
  deleted: boolean;
}
const RECOVERY_ERROR =
  'Der aktuelle Gastgeberzustand konnte nicht wiederhergestellt werden. Bitte den neuesten Gastgeberlink verwenden.';
const WAITING_TEXT = 'Du bist im Warteraum. Der Gastgeber lässt dich gleich herein.';
const DENIED_TEXT = 'Der Gastgeber hat deine Teilnahme abgelehnt.';
const INVITE_RENEWED_TEXT =
  'Der Gastgeber hat den Einladungslink erneuert. Dieser Link gilt nicht mehr; bitte um den aktuellen Link.';
const DENIED_RENEWED_TEXT =
  'Abgelehnt. Der Einladungslink wurde erneuert: Der bisherige Link gilt nicht mehr. Wer noch nicht in der Konferenz ist, braucht den neuen Link unter „Einladen“.';
const MAX_WAITING = 50;
const LOCKED_TEXT =
  'Der Raum ist gesperrt. Wartende kommen erst herein, wenn du ihn wieder öffnest.';
const WHITEBOARD_MODE_TEXT: Record<WhiteboardMode, string> = {
  all: 'Whiteboard: Alle dürfen zeichnen.',
  host: 'Whiteboard: Nur der Gastgeber darf zeichnen.',
  off: 'Whiteboard: Der Gastgeber hat das Whiteboard ausgeschaltet.',
};
const WHITEBOARD_CLEARED = 'Der Gastgeber hat das Whiteboard für alle gelöscht.';
export const MUTED_TEXT = 'Der Gastgeber hat dein Mikrofon stummgeschaltet.';
const WHITEBOARD_FULL =
  'Das Whiteboard ist voll. Neue Striche gehen erst wieder, wenn Striche entfernt werden oder der Gastgeber alles löscht.';
// Drawing sends the newest points about every 80 ms; tiny movements are skipped.
const FLUSH_MS = 80;
const MIN_STEP = 6;
const ERASER_RADIUS = 90;
const MAX_OUTBOX = 600;
// A new participant asks the host for the board first. Without a host channel shortly
// after joining it asks a guest (only while everybody may draw), and after a while it
// continues with what it has.
const HOST_PREFERENCE_MS = 2500;
const BOARD_REQUEST_MS = 6000;
const BOARD_GIVE_UP_MS = 20_000;
// A snapshot that lacks a clear applied here is asked for again after a moment, twice.
const BOARD_RETRY_MS = 1000;
const BOARD_RETRIES = 2;
// Clears signed this long before this device was admitted are older than anything it
// holds; tokens stay valid for 45 seconds and could otherwise be replayed against it.
const CLOCK_MARGIN_MS = 5000;
// An own-stroke list must include every clear applied here this recently.
const RECENT_CLEAR_MS = 60_000;
const boardPoint = (x: number, y: number) => [
  Math.round(Math.min(WHITEBOARD_SCALE, Math.max(0, Number(x) || 0))),
  Math.round(Math.min(WHITEBOARD_SCALE, Math.max(0, Number(y) || 0))),
];

// A new room starts with a host-signed state of version 0 that already contains the
// waiting-room choice. The host chooses the room ID for it, so the server can store the
// signed state together with the room and hand it to the host link on any device.
export async function prepareRoom(waitingRoom: boolean, media: MediaMode = 'p2p') {
  const keys = await createHostKeys();
  const roomId = crypto.randomUUID();
  const state: RoomState = {
    ...initialState(),
    waitingRoom,
    chat: 'all',
    whiteboard: 'all',
    // P2P rooms keep the state of earlier releases; only the server mode is written.
    ...(media === 'sfu' ? { media } : {}),
  };
  return {
    keys,
    roomId,
    state,
    stateToken: await signRoomState({ roomId, hostPrivate: keys.privateKey }, state),
  };
}

// The room state a host restores after a reload or with its link on another device.
// A host-signed state from the server is verified with the host's own key. Without one
// (rooms only changed by older releases, or a server that withholds it) the unsigned
// state is accepted with the original fields only, marked as unverified, and never
// overrides a newer state this browser tab signed itself. `state` is undefined when
// the tab's own saved state is to be kept.
export async function resolveHostState(
  room: RoomInfo,
  invite: Invite,
  saved?: RoomState,
): Promise<{ state?: RoomState; verified: boolean }> {
  if (room.stateToken) {
    try {
      return {
        state: await verifyRoomState(room.stateToken, invite.hostPublic, invite.roomId),
        verified: true,
      };
    } catch {
      throw new Error(RECOVERY_ERROR);
    }
  }
  if (!room.state || !isRoomState(room.state)) throw new Error(RECOVERY_ERROR);
  if (saved) {
    if (room.state.version > saved.version) throw new Error(RECOVERY_ERROR);
    return { verified: true };
  }
  if (room.state.version === 0) return { state: initialState(), verified: false };
  const { version, locked, ended, revoked } = room.state;
  return { state: { version, locked, ended, revoked: [...revoked] }, verified: false };
}

export class Conference {
  readonly state = shallowReactive({
    stage: 'home' as 'home' | 'loading' | 'preview' | 'call' | 'left',
    busy: false,
    error: '',
    toast: '',
    name: '',
    password: '',
    room: undefined as RoomInfo | undefined,
    host: false,
    hostOnline: false,
    microphoneOn: false,
    cameraOn: false,
    localStreams: [] as LocalStream[],
    peers: [] as PeerView[],
    camera: {
      state: 'idle',
      message: 'Die Kamera ist ausgeschaltet.',
      inferenceMs: 0,
      frames: 0,
    } as CameraStatus,
    signalOnline: false,
    authenticated: false,
    status: '',
    locked: false,
    startedAt: 0,
    guestLink: '',
    canInvite: true,
    // When this device last took over a renewed invitation; older links no longer work.
    inviteRenewedAt: 0,
    background: '#d9e4d9',
    devices: [] as MediaDeviceInfo[],
    network: {
      uploadKbps: 0,
      downloadKbps: 0,
      roundTripMs: 0,
      connected: 0,
      total: 0,
      sendWidth: 0,
      sendHeight: 0,
      availableKbps: 0,
      lossPercent: 0,
    } as NetworkStats,
    // Sending resolution of the camera: the user's choice and the current profile.
    resolution: {
      choice: 'auto' as ResolutionChoice,
      width: 960,
      height: 540,
      frameRate: 15,
      reason: '',
    },
    leftReason: 'Du hast die Konferenz verlassen.',
    // Host-signed settings from the current room state.
    waitingRoom: false,
    chatMode: 'all' as ChatMode,
    // Host only: guests waiting for a decision. Guest only: waiting for the host.
    waiting: [] as WaitingGuest[],
    inWaitingRoom: false,
    // Host only: the restored settings carry no host signature and may be outdated.
    stateUnverified: false,
    // Chat since this device joined; nothing is stored or fetched from elsewhere.
    chat: [] as ChatEntry[],
    chatIncoming: 0,
    chatAnnouncement: '',
    // Whiteboard since this device joined. The strokes live in `board`, outside Vue.
    whiteboardMode: 'all' as WhiteboardMode,
    whiteboardStrokes: 0,
    whiteboardOwn: 0,
    whiteboardFull: false,
    whiteboardLoading: false,
    // Counts new strokes of others and received snapshots, for a hint on the closed board.
    whiteboardActivity: 0,
    whiteboardAnnouncement: '',
    // Shown to a participant whose microphone the host switched off, until it is on again.
    muteNotice: '',
    // Participants whose audio this device does not play. Nobody else is told.
    localMuted: [] as string[],
    // How media travel in this room (host-signed) and, in the server mode, the state of
    // the connection to the SFU and of the media keys.
    mediaMode: 'p2p' as MediaMode,
    sfu: undefined as SfuStatus | undefined,
    // The media mode a new room gets; only offered when the server has the server mode.
    createMediaMode: 'p2p' as MediaMode,
  });
  readonly board = new Board();
  private invite?: Invite;
  private identity?: PeerIdentity;
  private media?: LocalMedia;
  // The media transport: P2P mesh or server mode, as the host-signed room state says.
  private mesh?: Transport;
  private socket?: WebSocket;
  // The connection on which this device has proven its session key; `ready` waits for it.
  private provenSocket?: WebSocket;
  private certificate?: string;
  private stopped = true;
  private joined = false;
  private reconnectAttempts = 0;
  // The server closed this not yet admitted connection because the access token changed.
  private reauthenticating = false;
  private reconnectTimer?: ReturnType<typeof setTimeout>;
  private admissionTimer?: ReturnType<typeof setInterval>;
  private renewalTimer?: ReturnType<typeof setInterval>;
  private messageQueue = Promise.resolve();
  private pendingPeers = new Map<string, { certificate: string; e2ee?: string }>();
  // Every admitted participant the server announced, for a new transport after a switch
  // of the media mode. In the server mode also its signed key for media keys.
  private knownPeers = new Map<string, { certificate: string; e2ee?: string }>();
  private transportConfig?: { iceServers: RTCIceServer[]; sfu?: SfuOffer };
  private issued = new Map<string, { admission: Admission; certificate: string }>();
  // Placeholder until the first real state arrives. It is no reference for consistency
  // checks: a room's version 0 may already carry a signed waiting-room setting.
  private readonly noState: RoomState = initialState();
  private roomState: RoomState = this.noState;
  private lastAdmin?: { token: string; secret?: string; timestamp: number };
  private toastTimer?: ReturnType<typeof setTimeout>;
  private lastBackground = '#d9e4d9';
  private expiryTimer?: ReturnType<typeof setTimeout>;
  private adminQueue = Promise.resolve();
  private outgoingAdminQueue = Promise.resolve();
  // Host only: commands this tab signed that the server has not confirmed yet, oldest
  // first. They stay in the tab's storage, like the room state, and reach the server
  // with the next authentication or after its `hello`, so it never falls behind.
  private unsynced: AdminCommand[] = [];
  // The access token the server held before the first of them. With it the server can
  // tell this link from one that is outdated by a removal.
  private accessBase = '';
  // Signatures of unconfirmed commands, reused while they are fresh.
  private signedCommands = new WeakMap<
    AdminCommand,
    { token: string; state: string; at: number }
  >();
  // The newest version the current signaling connection has, from its `hello` on.
  private flushed = 0;
  private flushQueue = Promise.resolve();
  // Version of a state restored without host signature, until a signed newer one arrives.
  private unverifiedVersion?: number;
  private waitingRequests = new Map<string, { request: AdmissionRequest; since: number }>();
  private denied = new Set<string>();
  private chatKeys = new Set<string>();
  private deletedChat = new Set<string>();
  private chatLimit = new RateLimit(CHAT_RECEIVE_RATE.messages, CHAT_RECEIVE_RATE.windowMs);
  private ownChatLimit = new RateLimit(CHAT_SEND_RATE.messages, CHAT_SEND_RATE.windowMs);
  private deletionLimit = new RateLimit(30, 10_000);
  private boardLimit = new RateLimit(
    WHITEBOARD_RECEIVE_RATE.messages,
    WHITEBOARD_RECEIVE_RATE.windowMs,
  );
  private ownBoardLimit = new RateLimit(
    WHITEBOARD_SEND_RATE.messages,
    WHITEBOARD_SEND_RATE.windowMs,
  );
  private syncLimit = new RateLimit(WHITEBOARD_SYNC_RATE.messages, WHITEBOARD_SYNC_RATE.windowMs);
  private clearLimit = new RateLimit(30, 10_000);
  // IDs of host-signed clears known here: when this device applied them (0 if it only
  // learned them from a snapshot). Each clear applies once.
  private clears = new Map<string, number>();
  private drawing?: {
    stroke: Stroke;
    part: number;
    pending: number[];
    timer?: ReturnType<typeof setTimeout>;
  };
  private outbox: object[] = [];
  private outboxTimer?: ReturnType<typeof setTimeout>;
  // Whether this device has the whole board and may hand it to others: it was first in
  // the room, received a complete snapshot, or applied a clear. Giving up is not enough.
  private boardComplete = true;
  // Whether this device still asks others for a snapshot.
  private boardWanted = false;
  // When this device was admitted and when its first data channel opened.
  private boardSince = 0;
  private boardOpenedAt = 0;
  private boardRequest?: {
    peer: string;
    id: string;
    part: number;
    timer: ReturnType<typeof setTimeout>;
  };
  private boardAsked = new Set<string>();
  private boardRetries = new Map<string, number>();
  // Clears applied while waiting for a snapshot: a snapshot must already include them.
  private syncClears = new Set<string>();
  private boardRetry?: ReturnType<typeof setTimeout>;
  private boardGiveUp?: ReturnType<typeof setTimeout>;
  // Own-stroke lists in transfer, and participants whose list is complete.
  private ownLists = new Map<string, { part: number; ids: Set<string> }>();
  private ownListed = new Set<string>();
  private announceToggle = false;
  // Host-signed mute requests acted on here, by token ID, until they expire.
  private mutes = new Map<string, number>();
  private muteLimit = new RateLimit(30, 10_000);
  private muteToggle = false;
  // When this device joined the call.
  private joinedAt = 0;
  // Connection diagnosis: whether the server counts signals (from /api/config), its
  // last answers per peer and the requests waiting for one.
  private diagConfig?: Promise<{ diagnostics: boolean; version: string }>;
  private serverCounts = new Map<string, ServerCounts>();
  private diagWaiters = new Map<string, ((counts?: ServerCounts) => void)[]>();
  private diagQueue = Promise.resolve();
  private lastDiagAt = 0;

  constructor() {
    try {
      this.state.name = localStorage.getItem('vidconfer-name') || '';
    } catch {
      /* Preferences are optional. */
    }
    this.board.subscribe((change) => this.boardChanged(change));
  }
  notify(message: string) {
    this.state.toast = message;
    clearTimeout(this.toastTimer);
    this.toastTimer = setTimeout(() => {
      this.state.toast = '';
    }, 6500);
  }
  async init() {
    if (location.pathname.startsWith('/room/')) {
      try {
        this.invite = parseInvite(location.href);
        await this.loadRoom();
      } catch (error) {
        this.state.stage = 'preview';
        this.state.error = this.message(error);
      }
    }
  }
  private message(error: unknown) {
    return error instanceof Error
      ? error.message
      : 'Das hat nicht geklappt. Bitte erneut versuchen.';
  }
  private async json(response: Response) {
    // A reverse proxy may answer with HTML, for example when room creation requires a login.
    const body = await response.json().catch(() => ({}));
    if (!response.ok)
      throw new Error(
        body.error ||
          (response.status === 401
            ? 'Zum Anlegen eines Raums ist eine Anmeldung nötig. Bitte die Adresse /anmelden öffnen.'
            : 'Die Anfrage ist fehlgeschlagen.'),
      );
    return body;
  }
  // `csrf` only with ORGANIZER_AUTH=app: the token of the organiser's session.
  async create(
    title: string,
    password: string,
    durationMinutes: number,
    waitingRoom = false,
    csrf?: string,
  ) {
    if (this.state.busy) return;
    this.state.busy = true;
    this.state.error = '';
    try {
      if (!window.isSecureContext || !crypto.subtle)
        throw new Error('VidConfer benötigt HTTPS. Für lokale Tests ist localhost geeignet.');
      const media = this.state.createMediaMode;
      if (media === 'sfu' && !encodedTransformSupport()) throw new Error(SFU_UNSUPPORTED);
      const { keys, roomId, state, stateToken } = await prepareRoom(waitingRoom, media);
      const result = await this.json(
        await fetch('/api/rooms', {
          method: 'POST',
          headers: {
            'Content-Type': 'application/json',
            ...(csrf ? { 'X-CSRF-Token': csrf } : {}),
          },
          body: JSON.stringify({
            title,
            password,
            durationMinutes,
            hostPublic: keys.publicKey,
            roomId,
            state: stateToken,
          }),
        }),
      );
      if (result.room?.id !== roomId) throw new Error('Der Raum konnte nicht angelegt werden.');
      this.invite = {
        roomId: result.room.id,
        secret: randomSecret(),
        accessToken: result.accessToken,
        hostPublic: keys.publicKey,
        hostPrivate: keys.privateKey,
        hostToken: result.hostToken,
      };
      this.state.password = password;
      this.state.room = {
        ...result.room,
        expiresAt: Math.min(result.room.expiresAt, Date.now() + durationMinutes * 60_000),
      };
      this.state.host = true;
      this.unsynced = [];
      // The server keeps this signed state; this tab keeps its own copy as well.
      this.adoptState(state);
      history.pushState(null, '', inviteUrl(this.invite, location.origin, true));
      this.updateInviteLink();
      this.preparePreview();
    } catch (error) {
      this.state.error = this.message(error);
    } finally {
      this.state.busy = false;
    }
  }
  async openLink(link: string) {
    this.state.error = '';
    try {
      const url = new URL(link.trim());
      parseInvite(url.href);
      if (!['http:', 'https:'].includes(url.protocol))
        throw new Error('Bitte einen vollständigen VidConfer-Einladungslink verwenden.');
      if (url.origin !== location.origin) {
        location.assign(url.href);
        return;
      }
      this.invite = parseInvite(url.href);
      history.pushState(null, '', url.href);
      await this.loadRoom();
    } catch (error) {
      this.state.error = this.message(error);
    }
  }
  private async loadRoom() {
    if (!this.invite) return;
    this.state.stage = 'loading';
    if (this.invite.hostPrivate) {
      // Commands this tab could not hand over before a reload. A removal among them has
      // rotated the access token in this link, which the server accepts only afterwards.
      this.unsynced = this.loadPending();
      await this.deliverPending();
    }
    this.state.room = await this.json(
      await fetch(`/api/rooms/${this.invite.roomId}`, {
        headers: {
          'X-Room-Access': this.invite.accessToken,
          ...(this.invite.hostToken ? { 'X-Host-Access': this.invite.hostToken } : {}),
        },
      }),
    );
    this.state.host = !!this.invite.hostPrivate;
    if (this.state.host) {
      let saved: RoomState | undefined;
      try {
        const value = JSON.parse(
          sessionStorage.getItem(`vidconfer-state:${this.invite.roomId}`) || 'null',
        );
        if (isRoomState(value)) saved = roomState(value);
      } catch {
        /* A new host device starts from the server's version, without restoring admissions. */
      }
      if (saved) this.roomState = saved;
      this.serverHas(this.state.room!.version);
      const restored = await resolveHostState(this.state.room!, this.invite, saved);
      this.applyState(restored.state || this.roomState, restored.verified);
    }
    this.state.locked = this.state.host ? this.roomState.locked : this.state.room!.locked;
    this.updateInviteLink();
    this.preparePreview();
  }
  private preparePreview() {
    this.state.stage = 'preview';
    if (!this.media) {
      this.media = new LocalMedia();
      // A new camera always starts with replacement; showing the real room again needs a
      // new explicit choice.
      if (this.state.background === 'none') this.state.background = this.lastBackground;
      this.media.onChange = () => {
        this.state.microphoneOn = this.media!.microphoneOn;
        if (this.state.microphoneOn) this.state.muteNotice = '';
        this.state.cameraOn = this.media!.cameraOn;
        this.state.localStreams = [...this.media!.streams.values()];
        this.mesh?.syncLocal();
      };
      this.media.onCameraStatus = (status) => {
        this.state.camera = status;
      };
      const camera = this.media.camera;
      camera.onProfile = () => {
        this.showProfile();
        this.mesh?.refreshQuality();
      };
      // The resolution choice is a harmless preference and is kept on this device.
      let stored: string | null = null;
      try {
        stored = localStorage.getItem(RESOLUTION_KEY);
      } catch {
        /* Storage may be unavailable. */
      }
      camera.setResolution(isResolutionChoice(stored) ? stored : 'auto');
      this.showProfile();
      this.state.localStreams = [...this.media.streams.values()];
    }
    void this.refreshDevices();
  }
  private showProfile() {
    const camera = this.media?.camera;
    if (!camera) return;
    const { width, height, frameRate } = camera.profile;
    this.state.resolution = {
      choice: camera.resolution,
      width,
      height,
      frameRate,
      reason: camera.autoReason,
    };
  }
  setResolution(choice: string) {
    if (!isResolutionChoice(choice) || !this.media) return;
    try {
      localStorage.setItem(RESOLUTION_KEY, choice);
    } catch {
      /* The choice still applies to this session. */
    }
    this.media.camera.setResolution(choice);
    this.showProfile();
    this.mesh?.refreshQuality();
  }
  async refreshDevices() {
    try {
      this.state.devices = (await navigator.mediaDevices.enumerateDevices()).filter((d) =>
        ['videoinput', 'audioinput', 'audiooutput'].includes(d.kind),
      );
    } catch {
      /* Devices appear after permissions are granted. */
    }
  }
  async camera(on = !this.state.cameraOn, deviceId?: string) {
    await this.media?.setCamera(on, deviceId);
    await this.refreshDevices();
  }
  async microphone(on = !this.state.microphoneOn, deviceId?: string) {
    try {
      await this.media?.setMicrophone(on, deviceId);
      await this.refreshDevices();
    } catch {
      this.notify('Mikrofonzugriff wurde nicht erlaubt oder das Gerät ist nicht verfügbar.');
    }
  }
  async background(color: string, file?: File) {
    if (
      file &&
      (!['image/png', 'image/jpeg', 'image/webp'].includes(file.type) || file.size > 10_000_000)
    ) {
      this.notify('Bitte ein PNG-, JPEG- oder WebP-Bild mit höchstens 10 MB auswählen.');
      return;
    }
    // 'none' is the explicit choice to send the real background; any colour or image
    // turns replacement back on.
    if (color === 'none' && !file) {
      this.state.background = 'none';
      await this.media?.camera.setReplacement(false);
      return;
    }
    if (color === 'none') color = this.lastBackground;
    this.state.background = color;
    this.lastBackground = color;
    try {
      await this.media?.camera.setReplacement(true);
      await this.media?.camera.setBackground(color, file);
    } catch {
      this.notify('Das Hintergrundbild konnte nicht geladen werden.');
    }
  }
  async share() {
    try {
      await this.media?.share();
    } catch (error) {
      if (!(error instanceof DOMException && error.name === 'NotAllowedError'))
        this.notify(this.message(error));
    }
  }
  stopShare(id: string) {
    this.media?.stopShare(id);
  }
  async join() {
    if (this.state.busy || !this.invite || !this.state.room || !this.media) return;
    this.state.busy = true;
    this.state.error = '';
    try {
      this.identity = await createIdentity(this.state.name);
      this.state.name = this.identity.name;
      try {
        localStorage.setItem('vidconfer-name', this.state.name);
      } catch {
        /* Optional. */
      }
      this.stopped = false;
      this.joined = false;
      this.reauthenticating = false;
      this.resetChat();
      this.resetWhiteboard();
      this.resetMutes();
      this.joinedAt = Date.now();
      this.state.inWaitingRoom = false;
      this.state.stage = 'call';
      this.state.status = 'Verbindung wird aufgebaut …';
      this.state.startedAt = Date.now();
      this.connect();
      this.renewalTimer = setInterval(() => {
        void this.renew();
      }, 90_000);
      this.admissionTimer = setInterval(() => {
        if (!this.state.authenticated && this.state.signalOnline) void this.requestAdmission();
      }, 5000);
    } catch (error) {
      this.state.error = this.message(error);
    } finally {
      this.state.busy = false;
    }
  }
  private connect() {
    if (this.stopped || !this.invite || !this.identity) return;
    const socket = new WebSocket(this.socketUrl(this.invite.roomId));
    this.socket = socket;
    socket.onopen = async () => {
      if (!this.invite || !this.identity) return;
      socket.send(
        JSON.stringify({
          type: 'auth',
          peer: this.identity.id,
          session: this.identity.session,
          accessToken: this.invite.accessToken,
          hostToken: this.invite.hostToken,
          password: this.state.password,
          certificate: this.certificate,
          resume: this.certificate
            ? await signRenewal(this.identity, this.invite.roomId)
            : undefined,
          ...(this.state.host ? await this.handover() : {}),
        }),
      );
    };
    socket.onmessage = (event) => {
      if (typeof event.data !== 'string' || event.data.length > 180_000) return;
      this.messageQueue = this.messageQueue
        .then(async () => {
          const message = JSON.parse(event.data) as ServerMessage;
          await this.handle(message, socket);
        })
        .catch(() => this.notify('Eine ungültige Verbindungsnachricht wurde verworfen.'));
    };
    socket.onclose = (event) => {
      if (this.socket !== socket) return;
      this.state.signalOnline = false;
      // The server ends the SFU session together with the signaling connection.
      if (this.mesh instanceof SfuTransport) this.mesh.signalLost();
      if (this.stopped) return;
      // 1008 is a final rejection. Any other code, including 1013 for a socket the server
      // still holds open from before a network drop, leads to another attempt.
      if (event.code === 1008 && event.reason === 'denied') {
        this.leave(DENIED_TEXT);
        return;
      }
      if (event.code === 1013 && event.reason === 'reauthenticate') this.reauthenticating = true;
      if (event.code === 1008) {
        this.state.status = 'Der Zugang wurde abgewiesen. Bitte Einladung und Passwort prüfen.';
        if (!this.joined) {
          this.state.stage = 'preview';
          this.state.error ||= this.state.status;
          this.stopConnection(false);
        }
        return;
      }
      this.state.status =
        'Vermittlung unterbrochen. Bestehende Gespräche laufen weiter; Wiederverbindung …';
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = setTimeout(
        () => this.connect(),
        Math.min(15_000, 1000 * 2 ** Math.min(this.reconnectAttempts++, 4)),
      );
    };
    socket.onerror = () => {
      this.state.status = 'Der Vermittlungsdienst ist gerade nicht erreichbar.';
    };
  }
  private send(message: object) {
    if (this.socket?.readyState === WebSocket.OPEN) this.socket.send(JSON.stringify(message));
  }
  private async handle(message: ServerMessage, socket?: WebSocket) {
    if (!this.invite || !this.identity || this.stopped) return;
    // Not part of ServerMessage: only servers that advertise `diagnostics` send it.
    if ((message as { type: string }).type === 'diag') {
      this.receiveDiag(message as unknown as Record<string, unknown>);
      return;
    }
    if (message.type === 'hello') {
      // First prove the session key on this connection; the server accepts `ready` and
      // passes on what only admitted participants may receive only after this proof.
      const proof = await signPossession(this.identity, this.invite.roomId, message.challenge);
      if (socket && socket === this.socket) {
        this.send({ type: 'possession', proof });
        this.provenSocket = socket;
      }
      this.state.signalOnline = true;
      this.reconnectAttempts = 0;
      this.reauthenticating = false;
      this.state.hostOnline = this.state.host || !!message.hostPeer;
      // An older server without version gets only commands signed from now on.
      if (this.state.host) void this.resumeAdmin(message.version ?? this.roomState.version);
      for (const peer of message.peers) this.notePeer(peer.id, peer.certificate, peer.e2ee);
      // The transport (P2P mesh or server mode) follows the host-signed room state; it is
      // created once this device holds its admission.
      this.transportConfig = { iceServers: message.iceServers, sfu: message.sfu };
      if (this.state.host)
        await this.installCertificate(
          await issueAdmission(
            this.invite,
            {
              peer: this.identity.id,
              session: this.identity.session,
              name: this.identity.name,
              key: this.identity.publicKey,
            },
            'host',
            this.roomState,
            this.state.room!.expiresAt,
          ),
        );
      else if (this.certificate) {
        try {
          await verifyAdmission(this.certificate, this.invite.hostPublic, this.invite.roomId);
          await this.installCertificate(this.certificate);
        } catch {
          await this.requestAdmission();
        }
      } else await this.requestAdmission();
    } else if (message.type === 'admit' && this.state.host) {
      if (this.roomState.locked || this.roomState.ended) return;
      const request = await verifyInvitationProof(message.proof, this.invite);
      if (
        request.peer !== message.from ||
        this.roomState.revoked.includes(request.peer) ||
        this.denied.has(request.peer)
      )
        return;
      // A guest this host already admitted with the same session key is returning,
      // for example after a network drop. It keeps the name it was admitted with, so a
      // new name cannot slip past the waiting room. Only new sessions wait for a decision.
      const known = this.admittedSession(request);
      if (known) await this.admitGuest({ ...request, name: known.name });
      else if (waitingRoomOn(this.roomState)) this.enqueueWaiting(request);
      else await this.admitGuest(request);
    } else if (message.type === 'renew' && this.state.host) {
      if (this.roomState.revoked.includes(message.from)) return;
      const previous = await verifyRenewableAdmission(
        message.certificate,
        this.invite.hostPublic,
        this.invite.roomId,
      );
      if (previous.peer !== message.from || previous.role !== 'guest') return;
      await verifyRenewal(message.token, previous);
      const certificate = await issueAdmission(
        this.invite,
        previous,
        'guest',
        this.roomState,
        this.state.room!.expiresAt,
      );
      // Renewals prove an earlier admission and never go to the waiting room.
      this.issued.set(message.from, {
        certificate,
        admission: await verifyAdmission(certificate, this.invite.hostPublic, this.invite.roomId),
      });
      this.dropWaiting(message.from);
      this.send({ type: 'certificate', to: message.from, certificate });
    } else if (message.type === 'certificate') await this.installCertificate(message.certificate);
    else if (message.type === 'waiting') {
      if (!this.state.host && !this.state.authenticated) {
        this.state.inWaitingRoom = true;
        this.state.status = WAITING_TEXT;
      }
    } else if (message.type === 'peer') {
      this.notePeer(message.id, message.certificate, message.e2ee);
      if (this.state.authenticated) await this.addPendingPeers();
    } else if (message.type === 'signal') {
      if (this.state.authenticated && this.mesh instanceof Mesh)
        await this.mesh.receive(message.from, message.certificate, message.token);
    } else if (
      message.type === 'relay' ||
      message.type === 'e2ee-epoch' ||
      message.type.startsWith('sfu-')
    ) {
      if (this.state.authenticated && this.mesh instanceof SfuTransport)
        await this.mesh.handle(message);
    } else if (message.type === 'host-available') {
      this.state.hostOnline = true;
      if (!this.state.authenticated) await this.requestAdmission();
      else await this.renew();
    } else if (message.type === 'left') {
      this.pendingPeers.delete(message.id);
      this.knownPeers.delete(message.id);
      this.dropWaiting(message.id);
      // A peer whose media path is up may only have lost its signaling socket and stays;
      // one still connecting can never finish without signaling and would hang forever.
      // In the server mode the SFU session ended with the signaling connection.
      const peer = this.state.peers.find((p) => p.id === message.id);
      if (peer?.status !== 'connected' || this.mesh?.kind === 'sfu') this.mesh?.remove(message.id);
      this.state.hostOnline =
        this.state.host || this.state.peers.some((p) => p.role === 'host' && p.id !== message.id);
    } else if (message.type === 'admin') await this.acceptAdmin(message.token, undefined, true);
    else if (message.type === 'ended') this.leave('Die Konferenz ist abgelaufen.');
    else if (message.type === 'error') {
      if (message.code === 'expired')
        this.leave('Diese Konferenz wurde beendet oder ist abgelaufen.');
      // The removed device does not receive the signed removal with the new access token.
      else if (message.code === 'removed') this.leave('Der Gastgeber hat deine Teilnahme beendet.');
      else if (message.code === 'denied') this.leave(DENIED_TEXT);
      // The server speaks a newer protocol than this page; only a reload helps.
      else if (message.code === 'outdated') this.leave(message.message);
      // Closed for a new access token and now refused: the invitation was renewed.
      else if (message.code === 'auth' && this.reauthenticating && !this.state.authenticated) {
        this.notify(INVITE_RENEWED_TEXT);
        this.state.error = INVITE_RENEWED_TEXT;
      } else {
        this.notify(message.message);
        if (!this.state.authenticated) this.state.error = message.message;
      }
    }
  }
  // A data channel to `id` has opened, for the first time or after a dropped connection.
  private controlReady(id: string) {
    if (this.lastAdmin && Date.now() - this.lastAdmin.timestamp < 40_000)
      this.mesh?.sendControl(this.lastAdmin.token, this.lastAdmin.secret, id);
    // The participant gets this device's own strokes, and a newcomer asks for the board.
    this.sendOwnStrokes(id);
    this.requestBoard();
  }
  private async requestAdmission() {
    if (!this.invite || !this.identity || this.state.host) return;
    this.state.status = this.state.inWaitingRoom
      ? WAITING_TEXT
      : this.state.hostOnline
        ? 'Teilnahmeberechtigung wird geprüft …'
        : 'Warte auf den Gastgeber. Bereits verbundene Teilnehmer können weiter sprechen.';
    if (this.certificate) {
      this.send({ type: 'renew', token: await signRenewal(this.identity, this.invite.roomId) });
      if (this.state.locked) return;
    }
    this.send({ type: 'admit', proof: await invitationProof(this.invite, this.identity) });
  }
  private async installCertificate(certificate: string) {
    if (!this.invite || !this.identity) return;
    const admission = await verifyAdmission(
      certificate,
      this.invite.hostPublic,
      this.invite.roomId,
    );
    if (
      admission.peer !== this.identity.id ||
      admission.session !== this.identity.session ||
      admission.key.x !== this.identity.publicKey.x ||
      admission.key.y !== this.identity.publicKey.y ||
      admission.role !== (this.state.host ? 'host' : 'guest')
    )
      throw new Error('Der Zugangsschlüssel passt nicht zu diesem Gerät.');
    this.applyState(admission.state);
    if (this.stopped) return;
    this.certificate = certificate;
    this.state.authenticated = true;
    this.state.inWaitingRoom = false;
    // Whoever is first in the room has the board. Everybody else asks for it once the
    // first data channels are open.
    if (!this.joined) this.beginBoardSync(this.pendingPeers.size > 0);
    this.joined = true;
    this.state.status = '';
    this.state.room = {
      ...this.state.room!,
      expiresAt: Math.min(this.state.room!.expiresAt, admission.roomExpiresAt),
    };
    clearTimeout(this.expiryTimer);
    this.expiryTimer = setTimeout(
      () => this.leave('Die Konferenz ist abgelaufen.'),
      Math.max(0, this.state.room.expiresAt - Date.now()),
    );
    if (!this.ensureTransport()) return;
    await this.reportReady();
    await this.addPendingPeers();
  }
  // A connection still waiting for its `hello` reports `ready` after its proof. In the
  // server mode it also hands over its signed key for receiving media keys and joins the SFU.
  private async reportReady() {
    const certificate = this.certificate;
    const socket = this.socket;
    if (!certificate || this.provenSocket !== socket) return;
    const e2ee = this.mesh instanceof SfuTransport ? await this.mesh.e2eeToken() : undefined;
    if (this.socket !== socket || this.stopped) return;
    this.send({ type: 'ready', certificate, ...(e2ee ? { e2ee } : {}) });
    if (this.mesh instanceof SfuTransport) this.mesh.signalReady();
  }
  private notePeer(id: string, certificate: string, e2ee?: string) {
    this.pendingPeers.set(id, { certificate, e2ee });
    this.knownPeers.set(id, { certificate, e2ee });
  }
  // Creates the transport the host-signed room state asks for, or replaces the current
  // one after a switch of the media mode. Returns false if this device cannot take part.
  private ensureTransport(): boolean {
    if (!this.invite || !this.identity || !this.media || !this.transportConfig || this.stopped)
      return false;
    const mode = mediaMode(this.roomState);
    this.state.mediaMode = mode;
    if (this.mesh?.kind === mode) return true;
    if (this.mesh) {
      const previous = this.mesh;
      previous.onPeers = undefined;
      previous.dispose();
      this.mesh = undefined;
      this.state.peers = [];
      this.state.sfu = undefined;
      // Everybody known so far is registered again with the new transport.
      for (const [id, peer] of this.knownPeers) this.pendingPeers.set(id, peer);
      this.notify(
        mode === 'sfu'
          ? 'Die Konferenz läuft jetzt über den Server, Ende-zu-Ende-verschlüsselt.'
          : 'Die Konferenz läuft jetzt direkt zwischen den Geräten.',
      );
    }
    let transport: Transport;
    if (mode === 'sfu') {
      if (!this.transportConfig.sfu) {
        this.leave(
          'Dieser Server bietet den Servermodus nicht mehr an. Bitte den Gastgeber fragen.',
        );
        return false;
      }
      if (!encodedTransformSupport()) {
        this.leave(SFU_UNSUPPORTED);
        return false;
      }
      const sfu = new SfuTransport(
        this.invite,
        this.identity,
        this.media,
        this.transportConfig.sfu,
        (message) => this.send(message),
        this.state.host,
      );
      sfu.onStatus = (status) => {
        this.state.sfu = status;
      };
      this.state.sfu = sfu.status;
      transport = sfu;
    } else
      transport = new Mesh(
        this.invite,
        this.identity,
        this.media,
        this.transportConfig.iceServers,
        (to, token) => this.send({ type: 'signal', to, token }),
      );
    transport.onPeers = (peers) => {
      this.state.peers = peers;
      this.state.hostOnline = this.state.host || peers.some((p) => p.role === 'host');
    };
    transport.onStats = (network) => {
      this.state.network = network;
    };
    transport.onError = (text) => this.notify(text);
    transport.onState = (state) => this.applyState(state);
    transport.onControl = (token, secret) => {
      void this.acceptAdmin(token, secret).catch(() =>
        this.notify('Eine ungültige Gastgebernachricht wurde abgewiesen.'),
      );
    };
    transport.onControlReady = (id) => this.controlReady(id);
    transport.onChat = (sender, message) => this.receiveChat(sender, message);
    transport.onChatDelete = (token, from) => {
      void this.receiveChatDeletion(token, from);
    };
    transport.onWhiteboard = (sender, message) => this.receiveWhiteboard(sender, message);
    transport.onMute = (sender, token) => {
      void this.receiveMute(sender, token);
    };
    this.mesh = transport;
    transport.applyRevocations(this.roomState.revoked);
    return true;
  }
  private async addPendingPeers() {
    for (const [id, { certificate, e2ee }] of this.pendingPeers) {
      this.pendingPeers.delete(id);
      if (this.roomState.revoked.includes(id)) continue;
      try {
        await this.mesh?.register(certificate, e2ee);
        if (this.state.host && this.invite) {
          const admission = await verifyAdmission(
            certificate,
            this.invite.hostPublic,
            this.invite.roomId,
          );
          if (admission.role === 'guest' && !this.roomState.revoked.includes(admission.peer))
            this.issued.set(id, { admission, certificate });
        }
      } catch {
        this.notify('Ein nicht authentifizierter Teilnehmer wurde abgewiesen.');
      }
    }
  }
  private async renew() {
    if (!this.invite || !this.identity || !this.state.signalOnline || !this.state.authenticated)
      return;
    if (this.state.host)
      await this.installCertificate(
        await issueAdmission(
          this.invite,
          {
            peer: this.identity.id,
            session: this.identity.session,
            name: this.identity.name,
            key: this.identity.publicKey,
          },
          'host',
          this.roomState,
          this.state.room!.expiresAt,
        ),
      );
    else this.send({ type: 'renew', token: await signRenewal(this.identity, this.invite.roomId) });
  }
  private validateState(state: RoomState): boolean {
    if (this.roomState === this.noState) return true;
    if (state.version < this.roomState.version) return false;
    // An unsigned state restored from the server is no reference: a host-signed state
    // of the same or a newer version replaces it.
    if (this.unverifiedVersion !== undefined) return true;
    if (
      this.roomState.revoked.some((id) => !state.revoked.includes(id)) ||
      (state.version === this.roomState.version && !sameState(state, this.roomState))
    )
      throw new Error(
        'Widersprüchlicher Konferenzzustand. Bitte den aktuellen Gastgeberlink verwenden.',
      );
    return true;
  }
  private syncSettings() {
    this.state.waitingRoom = waitingRoomOn(this.roomState);
    this.state.chatMode = chatMode(this.roomState);
    const mode = whiteboardMode(this.roomState);
    if (mode !== this.state.whiteboardMode) {
      // Only changes during the call are announced, not the mode found on joining.
      const announce = this.joined && this.state.stage === 'call';
      this.state.whiteboardMode = mode;
      if (announce) this.announceWhiteboard(WHITEBOARD_MODE_TEXT[mode]);
      if (!this.mayDrawNow()) this.stopDrawing();
      this.requestBoard();
    }
  }
  // `verified` is false only for a state restored without host signature. The warning
  // stays until a signed state with a newer version arrives, for example the host's next
  // own change: certificates this host issues itself carry the unverified state.
  private applyState(state: RoomState, verified = true) {
    if (!this.validateState(state)) return;
    if (!verified) this.unverifiedVersion = state.version;
    else if (this.unverifiedVersion !== undefined && state.version > this.unverifiedVersion)
      this.unverifiedVersion = undefined;
    this.state.stateUnverified = this.unverifiedVersion !== undefined;
    this.adoptState(state);
  }
  private adoptState(state: RoomState) {
    this.roomState = roomState(state);
    this.state.locked = state.locked;
    this.syncSettings();
    // A signed switch of the media mode replaces the transport during the call.
    if (this.mesh && this.mesh.kind !== mediaMode(this.roomState) && this.ensureTransport())
      void this.reportReady().then(() => this.addPendingPeers());
    this.mesh?.applyRevocations(state.revoked);
    if (state.revoked.length) this.board.removeAuthors(state.revoked);
    if (this.state.host && this.invite)
      try {
        sessionStorage.setItem(
          `vidconfer-state:${this.invite.roomId}`,
          JSON.stringify(this.roomState),
        );
      } catch {
        /* Optional recovery state. */
      }
    if (state.ended) this.leave('Der Gastgeber hat die Konferenz beendet.');
    else if (this.identity && state.revoked.includes(this.identity.id))
      this.leave('Der Gastgeber hat deine Teilnahme beendet.');
  }
  admin(action: AdminCommand['action'], target?: string): Promise<void> {
    return this.queueAdmin(action, target);
  }
  private queueAdmin(
    action: AdminCommand['action'],
    target?: string,
    settings: Pick<RoomState, 'waitingRoom' | 'chat' | 'whiteboard' | 'media'> = {},
  ): Promise<void> {
    const task = this.outgoingAdminQueue.then(() => this.sendAdmin(action, target, settings));
    this.outgoingAdminQueue = task.catch(() =>
      this.notify('Die Gastgeberaktion konnte nicht abgeschlossen werden.'),
    );
    return task;
  }
  async setWaitingRoom(on: boolean) {
    if (!this.state.host || this.stopped) return;
    await this.queueAdmin('waiting-room', undefined, { waitingRoom: on });
    // Switching it off opens the door for everyone waiting right now, unless the room
    // is locked: then nobody gets in until it is opened again.
    if (!on && !waitingRoomOn(this.roomState)) await this.admitAllWaiting();
  }
  async setChatMode(mode: ChatMode) {
    if (this.state.host && mode !== chatMode(this.roomState))
      await this.queueAdmin('chat', undefined, { chat: mode });
  }
  // Moves the running conference between P2P and the server mode (signed like the other
  // settings). Every device follows the signed state and replaces its transport.
  async setMediaMode(mode: MediaMode) {
    if (!this.state.host || this.stopped || mode === mediaMode(this.roomState)) return;
    if (mode === 'sfu' && (!this.transportConfig?.sfu || !encodedTransformSupport())) {
      this.notify(
        this.transportConfig?.sfu ? SFU_UNSUPPORTED : 'Dieser Server bietet keinen Servermodus an.',
      );
      return;
    }
    await this.queueAdmin('media', undefined, { media: mode });
  }
  // Whether the server offers the server mode (from `hello`).
  get sfuOffered(): boolean {
    return !!this.transportConfig?.sfu;
  }
  async setWhiteboardMode(mode: WhiteboardMode) {
    if (this.state.host && mode !== whiteboardMode(this.roomState))
      await this.queueAdmin('whiteboard', undefined, { whiteboard: mode });
  }
  private async sendAdmin(
    action: AdminCommand['action'],
    target?: string,
    settings: Pick<RoomState, 'waitingRoom' | 'chat' | 'whiteboard' | 'media'> = {},
  ) {
    if (!this.invite || !this.state.host || this.stopped) return;
    const command: AdminCommand = {
      ...roomState(this.roomState),
      ...settings,
      room: this.invite.roomId,
      action,
      version: this.roomState.version + 1,
    };
    let newSecret: string | undefined;
    if (action === 'lock') command.locked = true;
    if (action === 'unlock') command.locked = false;
    if (action === 'end') command.ended = true;
    if (action === 'remove' && target) {
      command.target = target;
      command.revoked.push(target);
    }
    // A removal and a renewal without removal (`rotate`) both replace the access token
    // and the invitation secret, so the previous link stops working.
    if ((action === 'remove' && target) || action === 'rotate') {
      command.accessToken = randomSecret();
      newSecret = randomSecret();
      command.secretHash = await secretHash(newSecret);
    }
    const { token } = await this.signCommand(command);
    // Exclude the removed endpoint before sharing updated invitation material.
    if (target) {
      this.mesh?.applyRevocations(command.revoked);
      this.issued.delete(target);
    }
    this.mesh?.sendControl(token, newSecret, undefined, target);
    // Kept until the server confirms it. Without signaling connection it follows later.
    if (!this.unsynced.length) this.accessBase = this.invite.accessToken;
    this.unsynced.push(command);
    this.storePending();
    await this.flushAdmin();
    const sent = this.flushed >= command.version;
    await this.acceptAdmin(token, newSecret);
    // Server mode: a renewed link also gets a new media key.
    if (action === 'rotate' && this.mesh instanceof SfuTransport) this.mesh.rotateKeys();
    // Ending the room closes this tab's connection; an end the server has not received
    // yet is handed over separately.
    if (command.ended && !sent) void this.deliverPending();
  }
  // The server keeps only the signed bare state for a later host recovery, never the
  // command with its readable access token. Signatures are valid for 45 seconds, so a
  // command handed over later is signed again with the same content.
  private async signCommand(command: AdminCommand) {
    const known = this.signedCommands.get(command);
    if (known && Date.now() - known.at < 20_000) return known;
    const signed = {
      token: await signAdmin(this.invite!, command),
      state: await signRoomState(this.invite!, command),
      at: Date.now(),
    };
    this.signedCommands.set(command, signed);
    return signed;
  }
  // A new signaling connection holds `version`, including whatever came with the
  // authentication. Commands signed since then follow in order.
  private resumeAdmin(version: number) {
    this.flushed = version;
    this.serverHas(version);
    return this.flushAdmin();
  }
  // Sends the unconfirmed commands this signaling connection does not have yet, in order.
  private flushAdmin(): Promise<void> {
    const task = this.flushQueue.then(async () => {
      const socket = this.socket;
      for (const command of this.unsynced) {
        if (!this.state.signalOnline || command.version <= this.flushed) continue;
        const { token, state } = await this.signCommand(command);
        // A new connection gets them after its own `hello`.
        if (this.socket !== socket || !this.state.signalOnline) return;
        this.send({ type: 'admin', token, state });
        this.flushed = command.version;
      }
    });
    // A failure leaves the command for the next authentication.
    this.flushQueue = task.catch(() => {});
    return this.flushQueue;
  }
  // Unconfirmed commands for an authentication, oldest first, as many as fit into it.
  private async signPending() {
    if (!this.unsynced.length || !this.invite?.hostPrivate) return undefined;
    const entries: { token: string; state: string }[] = [];
    let size = 0;
    for (const command of this.unsynced.slice(0, MAX_CATCH_UP)) {
      const { token, state } = await this.signCommand(command);
      size += token.length + state.length;
      if (size > 100_000) break;
      entries.push({ token, state });
    }
    return entries;
  }
  // The part of an authentication that hands over unconfirmed commands, if any.
  private async handover() {
    const admin = await this.signPending();
    return admin ? { admin, accessBase: this.accessBase } : {};
  }
  // The server holds `version`: commands up to it need not be handed over again.
  private serverHas(version: number) {
    const left = this.unsynced.filter((c) => c.version > version);
    if (left.length === this.unsynced.length) return;
    // A confirmed removal or renewal (`rotate`) has moved the server's access token on.
    for (const c of this.unsynced)
      if (c.version <= version && (c.action === 'remove' || c.action === 'rotate') && c.accessToken)
        this.accessBase = c.accessToken;
    this.unsynced = left;
    this.storePending();
  }
  private storePending() {
    if (!this.invite) return;
    const key = `vidconfer-pending:${this.invite.roomId}`;
    try {
      if (this.unsynced.length)
        sessionStorage.setItem(
          key,
          JSON.stringify({ base: this.accessBase, commands: this.unsynced }),
        );
      else sessionStorage.removeItem(key);
    } catch {
      /* Without storage they are still handed over while this page stays open. */
    }
  }
  private loadPending(): AdminCommand[] {
    if (!this.invite) return [];
    try {
      const value = JSON.parse(
        sessionStorage.getItem(`vidconfer-pending:${this.invite.roomId}`) || 'null',
      );
      if (!value || typeof value.base !== 'string' || !Array.isArray(value.commands)) return [];
      this.accessBase = value.base;
      return (value.commands as AdminCommand[])
        .filter((c) => isRoomState(c) && c.room === this.invite!.roomId)
        .sort((a, b) => a.version - b.version);
    } catch {
      return [];
    }
  }
  // Hands the unconfirmed commands to the server over a short-lived connection: after
  // the host ended the room without signaling connection, and before a reload restores
  // the room. The server applies them during the authentication; the reply shows how far.
  private deliverPending(): Promise<void> {
    const invite = this.invite;
    if (!invite?.hostToken || !invite.hostPrivate || !this.unsynced.length)
      return Promise.resolve();
    return new Promise((resolve) => {
      let socket: WebSocket;
      try {
        socket = new WebSocket(this.socketUrl(invite.roomId));
      } catch {
        resolve();
        return;
      }
      const finish = () => {
        clearTimeout(timer);
        socket.onclose = socket.onerror = socket.onmessage = null;
        socket.close();
        resolve();
      };
      const timer = setTimeout(finish, 8000);
      socket.onopen = async () => {
        try {
          socket.send(
            JSON.stringify({
              type: 'auth',
              peer: crypto.randomUUID(),
              session: crypto.randomUUID(),
              accessToken: invite.accessToken,
              hostToken: invite.hostToken,
              ...(await this.handover()),
            }),
          );
        } catch {
          finish();
        }
      };
      socket.onmessage = (event) => {
        try {
          const message = JSON.parse(String(event.data)) as ServerMessage;
          if (message.type === 'hello' && typeof message.version === 'number')
            this.serverHas(message.version);
          // An ended or expired room needs nothing more.
          else if (message.type === 'error' && message.code === 'expired') this.serverHas(Infinity);
        } catch {
          /* Whatever is left follows with the next authentication. */
        }
        finish();
      };
      socket.onclose = socket.onerror = finish;
    });
  }
  private socketUrl(roomId: string) {
    return `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/api/rooms/${roomId}/socket`;
  }
  private acceptAdmin(token: string, secret?: string, fromServer = false): Promise<void> {
    const task = this.adminQueue.then(() => this.processAdmin(token, secret, fromServer));
    this.adminQueue = task.catch(() => {});
    return task;
  }
  private async processAdmin(token: string, secret?: string, fromServer = false) {
    if (!this.invite) return;
    const command = await verifyAdmin(token, this.invite.hostPublic, this.invite.roomId);
    // The server passes on only commands it has applied.
    if (fromServer && this.state.host) this.serverHas(command.version);
    if (!this.validateState(command)) return;
    const fresh = command.version > this.roomState.version;
    let secretChanged = false;
    if ((command.action === 'remove' || command.action === 'rotate') && command.accessToken) {
      this.invite.accessToken = command.accessToken;
      if (fresh) this.state.inviteRenewedAt = Date.now();
      if (secret && TOKEN.test(secret) && (await secretHash(secret)) === command.secretHash) {
        secretChanged = this.invite.secret !== secret;
        this.invite.secret = secret;
        this.state.canInvite = true;
      } else if (fresh) this.state.canInvite = false;
      this.updateInviteLink();
      this.lastAdmin = {
        token,
        secret: this.state.canInvite ? this.invite.secret : undefined,
        timestamp: Date.now(),
      };
    } else this.lastAdmin = { token, timestamp: Date.now() };
    this.applyState(command);
    if ((fresh || secretChanged) && !this.stopped)
      this.mesh?.sendControl(token, secret, undefined, command.target);
  }
  // The earlier admission of the same participant, session and session key, if any.
  private admittedSession(request: AdmissionRequest): Admission | undefined {
    const known = this.issued.get(request.peer)?.admission;
    return known &&
      known.session === request.session &&
      known.key.x === request.key.x &&
      known.key.y === request.key.y
      ? known
      : undefined;
  }
  // A locked or ended room admits nobody, including guests in the waiting room.
  private async admitGuest(request: AdmissionRequest): Promise<boolean> {
    if (
      !this.invite ||
      !this.state.room ||
      this.roomState.locked ||
      this.roomState.ended ||
      this.roomState.revoked.includes(request.peer)
    )
      return false;
    const certificate = await issueAdmission(
      this.invite,
      request,
      'guest',
      this.roomState,
      this.state.room.expiresAt,
    );
    this.issued.set(request.peer, {
      certificate,
      admission: await verifyAdmission(certificate, this.invite.hostPublic, this.invite.roomId),
    });
    this.dropWaiting(request.peer);
    this.send({ type: 'certificate', to: request.peer, certificate });
    return true;
  }
  private enqueueWaiting(request: AdmissionRequest) {
    const known = this.waitingRequests.get(request.peer);
    if (!known && this.waitingRequests.size >= MAX_WAITING) return;
    this.waitingRequests.set(request.peer, { request, since: known?.since ?? Date.now() });
    // Unsigned on purpose: it only tells the guest to keep waiting.
    this.send({ type: 'waiting', to: request.peer });
    if (known) return;
    this.publishWaiting();
    this.notify(`${request.name} wartet im Warteraum.`);
  }
  private dropWaiting(id: string) {
    if (this.waitingRequests.delete(id)) this.publishWaiting();
  }
  private publishWaiting() {
    this.state.waiting = [...this.waitingRequests.values()].map(({ request, since }) => ({
      id: request.peer,
      name: request.name,
      since,
    }));
  }
  async admitWaiting(id: string) {
    const entry = this.waitingRequests.get(id);
    if (!entry || !this.state.host || this.stopped) return;
    if (this.roomState.locked) {
      this.notify(LOCKED_TEXT);
      return;
    }
    try {
      await this.admitGuest(entry.request);
    } catch {
      this.notify('Die Teilnahme konnte nicht bestätigt werden.');
    }
  }
  async admitAllWaiting() {
    if (this.roomState.locked) {
      if (this.waitingRequests.size) this.notify(LOCKED_TEXT);
      return;
    }
    for (const id of [...this.waitingRequests.keys()]) await this.admitWaiting(id);
  }
  denyWaiting(id: string) {
    if (!this.state.host || !this.waitingRequests.has(id)) return;
    this.denied.add(id);
    this.dropWaiting(id);
    this.send({ type: 'deny', to: id });
  }
  // Denies like `denyWaiting` and renews the invitation with a signed `rotate`: the old
  // link stops working for everybody not admitted yet, other waiting guests included.
  // Admitted participants stay and receive the new link over their data channels. The
  // link is renewed even if the guest has left before the host confirmed.
  async denyAndRenewInvite(id: string) {
    if (!this.state.host || this.stopped) return;
    this.denyWaiting(id);
    try {
      await this.queueAdmin('rotate');
    } catch {
      return; // The queue has already reported the failure.
    }
    if (!this.stopped) this.notify(DENIED_RENEWED_TEXT);
  }
  private resetChat() {
    this.state.chat = [];
    this.state.chatIncoming = 0;
    this.state.chatAnnouncement = '';
    this.chatKeys.clear();
    this.deletedChat.clear();
    this.chatLimit.clear();
    this.ownChatLimit.clear();
    this.deletionLimit.clear();
  }
  private addChat(entry: ChatEntry) {
    this.chatKeys.add(entry.key);
    const entries = [...this.state.chat, entry];
    for (const old of entries.splice(0, Math.max(0, entries.length - CHAT_HISTORY)))
      this.chatKeys.delete(old.key);
    this.state.chat = entries;
  }
  // Sends to every directly connected participant. Returns false if nothing was sent;
  // the interface then keeps the draft.
  sendChat(text: string): boolean {
    if (!this.mesh || !this.identity || !this.state.authenticated || this.stopped) return false;
    const clean = cleanChatText(text);
    if (!clean) return false;
    if (!mayChat(chatMode(this.roomState), this.state.host ? 'host' : 'guest')) {
      this.notify(
        chatMode(this.roomState) === 'off'
          ? 'Der Chat ist ausgeschaltet.'
          : 'Nur der Gastgeber kann gerade schreiben.',
      );
      return false;
    }
    const unreachable =
      'Gerade ist niemand direkt verbunden. Die Nachricht wurde nicht gesendet; dein Entwurf bleibt erhalten.';
    if (!this.mesh.reachable()) {
      this.notify(unreachable);
      return false;
    }
    if (!this.ownChatLimit.allow('self')) {
      this.notify('Bitte etwas langsamer schreiben. Die Nachricht wurde nicht gesendet.');
      return false;
    }
    const message: ChatPayload = {
      type: 'chat',
      id: crypto.randomUUID(),
      sentAt: Date.now(),
      text: clean,
    };
    if (!this.mesh.broadcast(message)) {
      this.notify(unreachable);
      return false;
    }
    this.addChat({
      key: `${this.identity.id}:${message.id}`,
      id: message.id,
      from: this.identity.id,
      name: this.identity.name,
      host: this.state.host,
      self: true,
      at: message.sentAt,
      text: clean,
      deleted: false,
    });
    return true;
  }
  // Every receiver enforces the host-signed chat mode and its own per-sender limit.
  // Name and role come from the sender's host-signed admission, never from the message.
  private receiveChat(sender: ChatSender, value: unknown) {
    if (this.stopped || this.roomState.revoked.includes(sender.peer)) return;
    if (!mayChat(chatMode(this.roomState), sender.role)) return;
    if (!this.chatLimit.allow(sender.peer)) return;
    const message = parseChatPayload(value);
    if (!message) return;
    const key = `${sender.peer}:${message.id}`;
    if (this.chatKeys.has(key)) return;
    const now = Date.now();
    const deleted = this.deletedChat.has(key);
    this.addChat({
      key,
      id: message.id,
      from: sender.peer,
      name: sender.name,
      host: sender.role === 'host',
      self: false,
      // The sender's clock is shown unless it is clearly off.
      at: Math.abs(message.sentAt - now) <= 120_000 ? message.sentAt : now,
      text: deleted ? '' : message.text,
      deleted,
    });
    if (deleted) return;
    this.state.chatIncoming++;
    this.state.chatAnnouncement = `${sender.role === 'host' ? 'Gastgeber ' : ''}${sender.name}: ${
      message.text.length > 200 ? `${message.text.slice(0, 200)} …` : message.text
    }`;
  }
  async deleteChat(key: string) {
    const entry = this.state.chat.find((e) => e.key === key);
    if (!this.invite || !this.state.host || !this.mesh || !entry || entry.deleted) return;
    const token = await signChatDeletion(this.invite, { peer: entry.from, message: entry.id });
    this.markDeleted(key);
    this.mesh.broadcast({ type: 'chat-delete', token });
  }
  private async receiveChatDeletion(token: string, from: string) {
    if (!this.invite || this.stopped || !this.deletionLimit.allow(from)) return;
    let target: { peer: string; message: string };
    try {
      target = await verifyChatDeletion(token, this.invite.hostPublic, this.invite.roomId);
    } catch {
      this.notify('Eine ungültige Gastgebernachricht wurde abgewiesen.');
      return;
    }
    const key = `${target.peer}:${target.message}`;
    if (this.deletedChat.has(key)) return;
    this.markDeleted(key);
    // Pass it on once, for participants without a direct connection to the host.
    this.mesh?.broadcast({ type: 'chat-delete', token }, from);
  }
  private markDeleted(key: string) {
    this.deletedChat.add(key);
    if (this.deletedChat.size > 2 * CHAT_HISTORY)
      this.deletedChat.delete(this.deletedChat.values().next().value!);
    if (this.state.chat.some((e) => e.key === key))
      this.state.chat = this.state.chat.map((e) =>
        e.key === key ? { ...e, text: '', deleted: true } : e,
      );
  }
  // Muting. The host asks a participant's own device to switch its microphone off; it
  // does so through the normal path, so every participant sees the new state. Requests
  // travel only over the direct data channels, never via the server.
  async muteParticipant(id: string): Promise<boolean> {
    if (!this.invite || !this.state.host || !this.mesh || this.stopped) return false;
    const peer = this.state.peers.find((p) => p.id === id);
    const session = this.mesh.session(id);
    if (!peer || !session || this.roomState.revoked.includes(id)) return false;
    const token = await signMute(this.invite, { peer: id, session });
    if (this.stopped || !this.mesh?.sendTo(id, { type: 'mute', token })) {
      this.notify(
        `${peer.name} ist gerade nicht direkt verbunden. Die Stummschaltung wurde nicht gesendet.`,
      );
      return false;
    }
    this.notify(`${peer.name} wird stummgeschaltet.`);
    return true;
  }
  // One signed request for all guests; the host's own microphone stays as it is.
  async muteAll(): Promise<number> {
    if (!this.invite || !this.state.host || !this.mesh || this.stopped) return 0;
    const token = await signMute(this.invite, 'all');
    if (this.stopped || !this.mesh) return 0;
    const sent = this.mesh.broadcast({ type: 'mute', token });
    const open = new Set(this.mesh.openPeers().map((p) => p.peer));
    const missed = this.state.peers.filter((p) => p.microphoneOn && !open.has(p.id));
    this.notify(
      missed.length
        ? `Nicht direkt verbunden und daher nicht stummgeschaltet: ${missed.map((p) => p.name).join(', ')}.`
        : sent
          ? 'Alle Teilnehmer werden stummgeschaltet.'
          : 'Gerade ist niemand direkt verbunden. Die Stummschaltung wurde nicht gesendet.',
    );
    return sent;
  }
  // Acts only on a request that came over the host's own channel, carries the host's
  // signature for this room and this device, has not expired and was not seen before.
  // Anything else is ignored. A host never mutes itself.
  private async receiveMute(sender: ChatSender, token: string) {
    if (!this.invite || !this.identity || this.stopped || this.state.host) return;
    if (sender.role !== 'host' || this.roomState.revoked.includes(sender.peer)) return;
    if (!this.muteLimit.allow(sender.peer)) return;
    let request: Awaited<ReturnType<typeof verifyMute>>;
    try {
      request = await verifyMute(token, this.invite.hostPublic, this.invite.roomId, this.identity);
    } catch {
      return;
    }
    if (this.stopped) return;
    const now = Date.now();
    for (const [id, expires] of this.mutes) if (expires < now - 10_000) this.mutes.delete(id);
    if (this.mutes.has(request.id)) return;
    this.mutes.set(request.id, request.expiresAt);
    // A request for everyone that was signed before this device joined is not meant for it.
    if (request.issuedAt < this.joinedAt - CLOCK_MARGIN_MS) return;
    if (!this.state.microphoneOn) return;
    await this.microphone(false);
    if (this.stopped || this.state.microphoneOn) return;
    // A repeated text is announced again thanks to an alternating invisible space.
    this.muteToggle = !this.muteToggle;
    this.state.muteNotice = this.muteToggle ? MUTED_TEXT : `${MUTED_TEXT}\u00a0`;
  }
  dismissMuteNotice() {
    this.state.muteNotice = '';
  }
  // Only this device's playback; no message is sent.
  toggleLocalMute(id: string) {
    this.state.localMuted = this.state.localMuted.includes(id)
      ? this.state.localMuted.filter((p) => p !== id)
      : [...this.state.localMuted, id];
  }
  private resetMutes() {
    this.mutes.clear();
    this.muteLimit.clear();
    this.state.muteNotice = '';
    this.state.localMuted = [];
  }
  // Whiteboard. Strokes go incrementally over the direct data channels; every receiver
  // enforces the host-signed whiteboard mode, its per-sender limit and the board caps.
  private resetWhiteboard() {
    this.stopDrawing();
    this.stopBoardSync();
    this.boardComplete = true;
    this.boardAsked.clear();
    this.boardRetries.clear();
    this.syncClears.clear();
    this.ownLists.clear();
    this.ownListed.clear();
    this.board.reset();
    this.clears.clear();
    this.boardLimit.clear();
    this.ownBoardLimit.clear();
    this.syncLimit.clear();
    this.clearLimit.clear();
    this.state.whiteboardActivity = 0;
    this.state.whiteboardAnnouncement = '';
  }
  private boardChanged(change: BoardChange) {
    const full = this.board.full;
    if (full && !this.state.whiteboardFull) this.announceWhiteboard(WHITEBOARD_FULL);
    this.state.whiteboardFull = full;
    if (change.kind === 'append') return;
    this.state.whiteboardStrokes = this.board.strokes.size;
    this.state.whiteboardOwn = this.identity ? this.board.count(this.identity.id) : 0;
  }
  private announceWhiteboard(text: string) {
    // A repeated text is announced again thanks to an alternating invisible space.
    this.announceToggle = !this.announceToggle;
    this.state.whiteboardAnnouncement = this.announceToggle ? text : `${text}\u00a0`;
  }
  mayDrawNow(): boolean {
    return (
      !this.stopped &&
      this.state.authenticated &&
      mayDraw(whiteboardMode(this.roomState), this.state.host ? 'host' : 'guest')
    );
  }
  // Coordinates are board units from 0 to WHITEBOARD_SCALE. Returns false if drawing is
  // not allowed or the board is full.
  beginStroke(color: number, width: number, x: number, y: number): boolean {
    this.endStroke();
    if (!this.identity || !this.mayDrawNow() || !isColor(color) || !isWidth(width)) return false;
    const stroke = this.board.start(
      this.identity.id,
      crypto.randomUUID(),
      color,
      width,
      boardPoint(x, y),
    );
    if (!stroke) return false;
    this.drawing = { stroke, part: 0, pending: [...stroke.points] };
    this.scheduleFlush(this.drawing);
    return true;
  }
  extendStroke(x: number, y: number) {
    let drawing = this.drawing;
    if (!drawing) return;
    if (!this.mayDrawNow()) return this.stopDrawing();
    const point = boardPoint(x, y);
    const [lastX, lastY] = drawing.stroke.points.slice(-2);
    if (Math.abs(point[0] - lastX) + Math.abs(point[1] - lastY) < MIN_STEP) return;
    // A very long stroke continues seamlessly as a new stroke.
    if (drawing.stroke.points.length >= 2 * MAX_STROKE_POINTS) {
      const { color, width } = drawing.stroke;
      if (!this.beginStroke(color, width, lastX, lastY)) return;
      drawing = this.drawing!;
    }
    if (!this.board.append(drawing.stroke.key, point)) return this.endStroke();
    drawing.pending.push(...point);
    this.scheduleFlush(drawing);
  }
  endStroke() {
    const drawing = this.drawing;
    if (!drawing) return;
    clearTimeout(drawing.timer);
    this.flushStroke(drawing);
    this.drawing = undefined;
  }
  private scheduleFlush(drawing: NonNullable<Conference['drawing']>) {
    drawing.timer ??= setTimeout(() => {
      drawing.timer = undefined;
      this.flushStroke(drawing);
    }, FLUSH_MS);
  }
  private flushStroke(drawing: NonNullable<Conference['drawing']>) {
    while (drawing.pending.length)
      this.queueWhiteboard({
        type: 'wb-stroke',
        id: drawing.stroke.id,
        part: drawing.part++,
        color: drawing.stroke.color,
        width: drawing.stroke.width,
        points: drawing.pending.splice(0, 2 * MAX_PART_POINTS),
      });
  }
  // Drops the stroke in progress and everything not sent yet, for example when the mode
  // no longer allows drawing: receivers would reject it anyway.
  private stopDrawing() {
    if (this.drawing) clearTimeout(this.drawing.timer);
    this.drawing = undefined;
    this.outbox = [];
    clearTimeout(this.outboxTimer);
    this.outboxTimer = undefined;
  }
  private queueWhiteboard(message: object) {
    if (this.outbox.length >= MAX_OUTBOX) return;
    this.outbox.push(message);
    this.pumpWhiteboard();
  }
  // Sends in order and within the own rate limit; whatever exceeds it waits briefly.
  private pumpWhiteboard() {
    clearTimeout(this.outboxTimer);
    this.outboxTimer = undefined;
    while (this.outbox.length) {
      if (!this.mesh || !this.mayDrawNow()) {
        this.outbox = [];
        return;
      }
      if (!this.ownBoardLimit.allow('self')) {
        this.outboxTimer = setTimeout(() => this.pumpWhiteboard(), 200);
        return;
      }
      this.mesh.broadcast(this.outbox.shift()!);
    }
  }
  // Undo and the eraser remove only this participant's own strokes.
  undoStroke(): boolean {
    if (!this.identity || !this.mayDrawNow()) return false;
    this.endStroke();
    const stroke = this.board.lastOf(this.identity.id);
    return stroke ? this.removeOwnStroke(stroke) : false;
  }
  eraseAt(x: number, y: number): boolean {
    if (!this.identity || !this.mayDrawNow()) return false;
    const [bx, by] = boardPoint(x, y);
    const stroke = this.board.hit(this.identity.id, bx, by, ERASER_RADIUS);
    return stroke ? this.removeOwnStroke(stroke) : false;
  }
  private removeOwnStroke(stroke: Stroke): boolean {
    if (this.drawing?.stroke === stroke) this.endStroke();
    this.board.remove(stroke.key);
    this.queueWhiteboard({ type: 'wb-remove', id: stroke.id });
    return true;
  }
  async clearWhiteboard() {
    if (!this.invite || !this.state.host || this.stopped) return;
    await this.applyWhiteboardClear(await signWhiteboardClear(this.invite));
  }
  private async receiveWhiteboardClear(token: string, from: string) {
    if (!this.clearLimit.allow(from)) return;
    try {
      await this.applyWhiteboardClear(token, from);
    } catch {
      this.notify('Eine ungültige Gastgebernachricht wurde abgewiesen.');
    }
  }
  private async applyWhiteboardClear(token: string, from?: string) {
    if (!this.invite) return;
    const { id, issuedAt } = await verifyWhiteboardClear(
      token,
      this.invite.hostPublic,
      this.invite.roomId,
    );
    if (this.stopped || this.clears.has(id)) return;
    // Signed before this device was admitted: everything it holds is newer. A replay of
    // such a token changes nothing here and is not passed on.
    if (issuedAt < this.boardSince - CLOCK_MARGIN_MS) return;
    this.rememberClear(id, true);
    this.stopDrawing();
    this.board.clear();
    // After a clear the board is known everywhere: empty, plus what is drawn from now on.
    this.boardComplete = true;
    if (this.boardWanted) {
      // A snapshot on its way may predate the clear. Ask again with a new request; from
      // now on a snapshot must include this clear.
      this.syncClears.add(id);
      const asked = this.boardRequest?.peer;
      this.cancelBoardRequest();
      if (asked) this.boardAsked.delete(asked);
      this.requestBoard();
    }
    this.announceWhiteboard(WHITEBOARD_CLEARED);
    if (!this.state.host) this.notify(WHITEBOARD_CLEARED);
    // Pass it on once, for participants without a direct connection to the host.
    this.mesh?.broadcast({ type: 'wb-clear', token }, from);
  }
  // `applied` is false for clears only learned from a snapshot.
  private rememberClear(id: string, applied: boolean) {
    if (applied || !this.clears.has(id)) this.clears.set(id, applied ? Date.now() : 0);
    if (this.clears.size > 4 * MAX_CLEARED) this.clears.delete(this.clears.keys().next().value!);
  }
  // Clears this device applied itself within the last minute.
  private recentClears(): string[] {
    const now = Date.now();
    return [...this.clears].filter(([, at]) => at && now - at < RECENT_CLEAR_MS).map(([id]) => id);
  }
  private receiveWhiteboard(sender: ChatSender, value: Record<string, unknown>) {
    if (this.stopped || this.roomState.revoked.includes(sender.peer)) return;
    if (value.type === 'wb-stroke' || value.type === 'wb-remove') {
      // Mode and limit apply before parsing, so rejected senders cost little.
      if (!mayDraw(whiteboardMode(this.roomState), sender.role)) return;
      if (!this.boardLimit.allow(sender.peer)) return;
      if (value.type === 'wb-stroke') {
        const part = parseStrokePart(value);
        if (part && this.board.applyPart(sender.peer, part) && part.part === 0)
          this.state.whiteboardActivity++;
      } else {
        const removal = parseStrokeRemoval(value);
        if (removal) this.board.remove(strokeKey(sender.peer, removal.id));
      }
    } else if (value.type === 'wb-own') this.receiveOwnStrokes(sender, value);
    else if (value.type === 'wb-clear') {
      const clear = parseWhiteboardClear(value);
      if (clear) void this.receiveWhiteboardClear(clear.token, sender.peer);
    } else if (value.type === 'wb-sync') this.answerBoard(sender, value);
    else if (value.type === 'wb-snapshot') this.receiveBoard(sender, value);
  }
  // Hands this device's own strokes to a participant whose channel just opened. Of a
  // stroke still being drawn only the points already sent go; the rest follow live.
  private sendOwnStrokes(peer: string) {
    if (!this.identity || !this.mesh || !this.mayDrawNow()) return;
    const drawing = this.drawing;
    const strokes: OwnStroke[] = [];
    for (const s of this.board.strokes.values()) {
      if (s.author !== this.identity.id) continue;
      const live = drawing && drawing.stroke === s ? drawing : undefined;
      const points = live ? s.points.slice(0, s.points.length - live.pending.length) : s.points;
      if (points.length)
        strokes.push({
          id: s.id,
          color: s.color,
          width: s.width,
          points: [...points],
          next: live && live.part < MAX_STROKE_POINTS ? live.part : 0,
        });
    }
    for (const part of ownParts(strokes, [...this.clears.keys()]))
      if (!this.mesh.sendTo(peer, part)) return;
  }
  // Another participant's own strokes; the channel is the author. Like drawing, this
  // obeys the mode and the sender's limit. Once complete, the list replaces whatever this
  // device holds of that author, for example after a dropped connection.
  private receiveOwnStrokes(sender: ChatSender, value: unknown) {
    if (!mayDraw(whiteboardMode(this.roomState), sender.role)) return;
    if (!this.boardLimit.allow(sender.peer)) return;
    const part = parseOwnPart(value);
    if (!part) return;
    let list = this.ownLists.get(sender.peer);
    if (part.part === 0) {
      this.ownLists.delete(sender.peer);
      // Made before a clear applied here: ignored; newer strokes arrive live.
      if (this.recentClears().some((id) => !part.cleared.includes(id))) return;
      list = { part: 0, ids: new Set() };
      this.ownLists.set(sender.peer, list);
      this.ownListed.delete(sender.peer);
    } else if (!list || list.part !== part.part) return;
    list.part++;
    let added = 0;
    for (const stroke of part.strokes) {
      list.ids.add(stroke.id);
      if (this.board.adopt(sender.peer, stroke)) added++;
    }
    if (added) this.state.whiteboardActivity++;
    if (part.done || list.part >= MAX_SNAPSHOT_PARTS) {
      this.ownLists.delete(sender.peer);
      this.board.prune(sender.peer, list.ids);
      this.ownListed.add(sender.peer);
    }
  }
  private beginBoardSync(needed: boolean) {
    this.stopBoardSync();
    this.boardAsked.clear();
    this.boardRetries.clear();
    this.syncClears.clear();
    this.boardComplete = !needed;
    this.boardWanted = needed;
    this.boardSince = Date.now();
    this.boardOpenedAt = 0;
    this.state.whiteboardLoading = needed;
    // After a while the hint goes. The board stays incomplete and is not handed out.
    if (needed)
      this.boardGiveUp = setTimeout(() => {
        this.state.whiteboardLoading = false;
      }, BOARD_GIVE_UP_MS);
  }
  private cancelBoardRequest() {
    if (this.boardRequest) clearTimeout(this.boardRequest.timer);
    this.boardRequest = undefined;
    clearTimeout(this.boardRetry);
  }
  // Stops asking, for example when leaving; whether the board is complete stays as it is.
  private stopBoardSync() {
    this.cancelBoardRequest();
    clearTimeout(this.boardGiveUp);
    this.boardWanted = false;
    this.state.whiteboardLoading = false;
  }
  private finishBoardSync() {
    this.stopBoardSync();
    this.boardComplete = true;
  }
  // Asks one directly connected participant for the current board, the host first.
  private requestBoard(): void {
    if (!this.boardWanted || this.boardRequest || !this.mesh || this.stopped) return;
    const channels = this.mesh.openPeers();
    if (!channels.length) return;
    // The host's head start counts from the first open channel, not from admission.
    this.boardOpenedAt ||= Date.now();
    const mode = whiteboardMode(this.roomState);
    const open = channels.filter(
      (p) => !this.boardAsked.has(p.peer) && mayShareBoard(mode, p.role),
    );
    let target = open.find((p) => p.role === 'host');
    if (!target && open.length) {
      const wait = this.boardOpenedAt + HOST_PREFERENCE_MS - Date.now();
      if (wait > 0) {
        clearTimeout(this.boardRetry);
        this.boardRetry = setTimeout(() => this.requestBoard(), wait);
        return;
      }
      target = open[0];
    }
    if (!target) return;
    const id = crypto.randomUUID();
    const peer = target.peer;
    this.boardAsked.add(peer);
    if (!this.mesh.sendTo(peer, { type: 'wb-sync', id })) return this.requestBoard();
    this.boardRequest = { peer, id, part: 0, timer: this.boardTimeout() };
  }
  private boardTimeout() {
    return setTimeout(() => {
      this.boardRequest = undefined;
      this.requestBoard();
    }, BOARD_REQUEST_MS);
  }
  // The snapshot lacks a clear applied here; its sender probably has not received the
  // clear yet. Ask it again shortly, a limited number of times, then ask someone else.
  private retryBoard(peer: string) {
    this.cancelBoardRequest();
    const tries = (this.boardRetries.get(peer) ?? 0) + 1;
    this.boardRetries.set(peer, tries);
    if (tries > BOARD_RETRIES) return this.requestBoard();
    this.boardAsked.delete(peer);
    this.boardRetry = setTimeout(() => this.requestBoard(), BOARD_RETRY_MS);
  }
  // Only a participant with the whole board answers, and only if receivers would accept
  // its snapshot under the current mode.
  private answerBoard(sender: ChatSender, value: unknown) {
    const request = parseSyncRequest(value);
    if (!request || !this.syncLimit.allow(sender.peer)) return;
    const role = this.state.host ? 'host' : 'guest';
    if (!this.boardComplete || !mayShareBoard(whiteboardMode(this.roomState), role)) return;
    for (const part of snapshotParts(this.board.snapshot(), [...this.clears.keys()], request.id))
      if (!this.mesh?.sendTo(sender.peer, part)) return;
  }
  // Accepts only the snapshot this device asked for, from that participant, in order,
  // validated like live strokes and within the board caps.
  private receiveBoard(sender: ChatSender, value: unknown) {
    const request = this.boardRequest;
    if (
      !request ||
      request.peer !== sender.peer ||
      !mayShareBoard(whiteboardMode(this.roomState), sender.role)
    )
      return;
    const part = parseSnapshotPart(value);
    if (!part || part.request !== request.id || part.part !== request.part) return;
    // Taken before a clear applied here, it could bring cleared strokes back.
    if (part.part === 0 && [...this.syncClears].some((id) => !part.cleared.includes(id)))
      return this.retryBoard(sender.peer);
    request.part++;
    for (const id of part.cleared) this.rememberClear(id, false);
    if (this.board.merge(this.vouched(sender, part.strokes))) this.state.whiteboardActivity++;
    clearTimeout(request.timer);
    if (part.done || request.part >= MAX_SNAPSHOT_PARTS) this.finishBoardSync();
    else request.timer = this.boardTimeout();
  }
  // The snapshot strokes this device takes on the sender's word.
  private vouched(sender: ChatSender, strokes: SnapshotStroke[]): SnapshotStroke[] {
    const open = new Set(this.mesh?.openPeers().map((p) => p.peer));
    const known = new Set(this.state.peers.map((p) => p.id));
    const revoked = new Set(this.roomState.revoked);
    return strokes.filter(
      (s) =>
        !revoked.has(s.author) &&
        // This device knows its own strokes; nobody else speaks for them.
        s.author !== this.identity?.id &&
        // Directly connected authors have handed over their strokes themselves.
        !(this.ownListed.has(s.author) && open.has(s.author)) &&
        // A guest vouches only for participants this device knows as admitted.
        (sender.role === 'host' || known.has(s.author)),
    );
  }
  private updateInviteLink() {
    if (!this.invite) return;
    this.state.guestLink = inviteUrl(this.invite, location.origin);
    history.replaceState(null, '', inviteUrl(this.invite, location.origin, this.state.host));
  }
  async copyInvite() {
    if (!this.state.canInvite) {
      this.notify(
        'Die Einladung wurde erneuert. Bitte den Gastgeber um den aktuellen Link bitten.',
      );
      return;
    }
    await this.copy(this.state.guestLink, 'Einladungslink kopiert.');
  }
  async copyHostLink() {
    if (this.state.host)
      await this.copy(
        location.href,
        'Dein persönlicher Gastgeberlink wurde kopiert. Bitte privat aufbewahren.',
      );
  }
  private async copy(text: string, success: string) {
    try {
      await navigator.clipboard.writeText(text);
      this.notify(success);
    } catch {
      this.notify(
        'Kopieren ist hier nicht erlaubt. Bitte den angezeigten Link markieren und kopieren.',
      );
    }
  }
  retryConnections() {
    this.mesh?.retry();
  }
  // Connection diagnosis. Old servers answer an unknown message type with a `protocol`
  // error, which this page would show as a notice; requests therefore go only to servers
  // whose /api/config advertises `diagnostics`.
  private diagnosticsConfig() {
    this.diagConfig ??= fetch('/api/config', { cache: 'no-store' })
      .then((r) => r.json())
      .then((c) => ({
        diagnostics: c?.diagnostics === true,
        version: typeof c?.version === 'string' ? c.version : '',
      }))
      .catch(() => {
        this.diagConfig = undefined;
        return { diagnostics: false, version: '' };
      });
    return this.diagConfig;
  }
  private receiveDiag(message: Record<string, unknown>) {
    const peer = typeof message.peer === 'string' ? message.peer : '';
    const counts = serverCounts(message);
    if (!peer || !counts) return;
    this.serverCounts.set(peer, counts);
    for (const resolve of this.diagWaiters.get(peer)?.splice(0) || []) resolve(counts);
  }
  // Asks the server for its signal counts of these peers, one after another and spaced
  // so that none is dropped. Returns false when the server does not offer them.
  async refreshServerCounts(ids: string[]): Promise<boolean> {
    if (!(await this.diagnosticsConfig()).diagnostics) return false;
    for (const peer of ids)
      this.diagQueue = this.diagQueue.then(async () => {
        const wait = this.lastDiagAt + DIAG_INTERVAL_MS - Date.now();
        if (wait > 0) await new Promise((r) => setTimeout(r, wait));
        // Only after this device is admitted and has reported `ready` on this connection.
        if (
          this.stopped ||
          !this.state.authenticated ||
          !this.state.signalOnline ||
          this.provenSocket !== this.socket
        )
          return;
        this.lastDiagAt = Date.now();
        const answered = new Promise<ServerCounts | undefined>((resolve) => {
          const list = this.diagWaiters.get(peer) || [];
          list.push(resolve);
          this.diagWaiters.set(peer, list);
          setTimeout(() => {
            const waiting = this.diagWaiters.get(peer);
            if (waiting?.includes(resolve)) waiting.splice(waiting.indexOf(resolve), 1);
            resolve(undefined);
          }, DIAG_TIMEOUT_MS);
        });
        this.send({ type: 'diag', peer });
        await answered;
      });
    await this.diagQueue;
    return true;
  }
  // The diagnosis of one or all peers, with the server's last counts where known.
  async peerDiagnostics(id?: string): Promise<PeerDiagnostics[]> {
    const available = (await this.diagnosticsConfig()).diagnostics;
    const peers = (await this.mesh?.diagnose?.(id)) || [];
    for (const p of peers)
      p.server = available ? this.serverCounts.get(p.id) || 'pending' : 'unavailable';
    return peers;
  }
  async diagnosticEnvironment(): Promise<Environment> {
    return {
      time: new Date(),
      userAgent: navigator.userAgent,
      version: (await this.diagnosticsConfig()).version,
      mediaMode: this.state.mediaMode,
      role: this.state.host ? 'host' : 'guest',
      iceServers: this.transportConfig?.iceServers || [],
      signalOnline: this.state.signalOnline,
      sfuState: this.state.sfu?.state,
    };
  }
  // False when the browser refuses the clipboard; the dialog then shows the text to select.
  async copyDiagnosis(text: string): Promise<boolean> {
    try {
      await navigator.clipboard.writeText(text);
      this.notify('Diagnose kopiert. Sende sie per Mail oder Messenger an die Organisation.');
      return true;
    } catch {
      this.notify('Kopieren ist hier nicht erlaubt. Bitte den angezeigten Text markieren.');
      return false;
    }
  }
  private stopConnection(disposeMedia = true) {
    this.stopped = true;
    clearTimeout(this.reconnectTimer);
    clearTimeout(this.expiryTimer);
    clearInterval(this.admissionTimer);
    clearInterval(this.renewalTimer);
    this.socket?.close();
    const departing = this.mesh;
    if (departing) {
      departing.onPeers = undefined;
      departing.onError = undefined;
      if (departing.announceDeparture()) setTimeout(() => departing.dispose(), 150);
      else departing.dispose();
    }
    this.mesh = undefined;
    this.stopDrawing();
    this.stopBoardSync();
    this.certificate = undefined;
    this.pendingPeers.clear();
    this.knownPeers.clear();
    this.serverCounts.clear();
    this.transportConfig = undefined;
    this.state.sfu = undefined;
    this.waitingRequests.clear();
    this.state.waiting = [];
    this.state.inWaitingRoom = false;
    this.state.peers = [];
    this.state.authenticated = false;
    this.state.signalOnline = false;
    if (disposeMedia) {
      this.media?.dispose();
      this.media = undefined;
      this.state.localStreams = [];
      this.state.cameraOn = false;
      this.state.microphoneOn = false;
    }
  }
  leave(reason = 'Du hast die Konferenz verlassen.') {
    this.stopConnection();
    this.state.leftReason = reason;
    this.state.stage = 'left';
  }
  home() {
    this.stopConnection();
    this.invite = undefined;
    this.identity = undefined;
    this.roomState = this.noState;
    this.unverifiedVersion = undefined;
    this.state.stateUnverified = false;
    this.syncSettings();
    this.denied.clear();
    this.resetChat();
    this.resetWhiteboard();
    this.resetMutes();
    this.issued.clear();
    this.unsynced = [];
    this.joined = false;
    this.state.host = false;
    this.state.password = '';
    this.state.room = undefined;
    this.state.error = '';
    this.state.inviteRenewedAt = 0;
    this.state.stage = 'home';
    history.pushState(null, '', '/');
  }
  dispose() {
    this.stopConnection();
    clearTimeout(this.toastTimer);
  }
}
