// Server mode: one RTCPeerConnection to the operator's SFU instead of a direct connection
// to everybody. The SFU forwards SFrame-encrypted frames and never holds a key; the SDP it
// sends names only its own address, so participants do not learn each other's addresses.
//
// Keys: the host creates an epoch secret for the current members and seals it for each
// member's ECDH key (packages/protocol/e2ee.ts). Media are SFrame-encrypted in a worker
// (e2ee.worker.ts) with a KID that names epoch and member; messages that the P2P mode sends
// over data channels (chat, whiteboard, mute requests, media state, host commands) travel
// signed and encrypted through the signaling server, which cannot read them.
import { verifyAdmission } from '../../../../packages/protocol/crypto.ts';
import {
  createE2eeKeys,
  epochKeys,
  newEpoch,
  openEpoch,
  openRelay,
  relayEpoch,
  sealEpoch,
  sealRelay,
  signE2eeKey,
  verifyE2eeKey,
  type E2eeKeys,
  type Epoch,
} from '../../../../packages/protocol/e2ee.ts';
import {
  cleanName,
  type Admission,
  type Invite,
  type PeerIdentity,
  type ServerMessage,
  type SfuOffer,
  type StreamInfo,
} from '../../../../packages/protocol/index.ts';
import type { JWK } from 'jose';
import { isProtectedCameraTrack } from './camera.ts';
import type { LocalMedia } from './local.ts';
import type { ChatSender, NetworkStats, PeerView } from './mesh.ts';
import type { Transport } from './transport.ts';

// Senders switch to a new epoch this long after receiving it, so that the other members
// have it by then; receivers keep older epochs for a while.
const SWITCH_MS = 1000;
const KEEP_EPOCHS = 4;
// The host collects membership changes for this long before it creates a new epoch.
const REKEY_MS = 250;
// Relayed messages for an epoch that has not arrived yet wait this long.
const PENDING_MS = 4000;
const MAX_PENDING = 200;
// A tile at least this wide (device pixels) gets the large simulcast layer; the active
// speaker already from the smaller width.
const LARGE_LAYER_WIDTH = 480;
const SPEAKER_LAYER_WIDTH = 280;

export type SfuState =
  | 'connecting'
  | 'connected'
  | 'reconnecting'
  | 'unavailable'
  | 'full'
  | 'stopped';
export interface SfuStatus {
  state: SfuState;
  // Number of the current key epoch and its members, for the connection dialog.
  epoch: number;
  members: number;
  // The worker's frame counters, for tests and diagnosis.
  encrypted: number;
  decrypted: number;
}

// Whether this browser can encrypt encoded frames. Without it the server mode is refused:
// nothing is ever sent unencrypted through the SFU.
export function encodedTransformSupport(): 'script' | 'streams' | undefined {
  if (typeof window === 'undefined') return undefined;
  if ('RTCRtpScriptTransform' in window) return 'script';
  if (
    typeof RTCRtpSender !== 'undefined' &&
    'createEncodedStreams' in RTCRtpSender.prototype &&
    'createEncodedStreams' in RTCRtpReceiver.prototype
  )
    return 'streams';
  return undefined;
}

interface Peer {
  admission: Admission;
  certificate: string;
  key?: JWK;
  infos: (StreamInfo & { mid?: string })[];
  // Remote streams by the publisher's mid.
  streams: Map<string, MediaStream>;
  // Message IDs seen from this participant, against replays by the server.
  seen: Map<string, number>;
  reachable: boolean;
  layer: Map<string, 'l' | 'h'>;
}
interface Installed {
  epoch: Epoch;
  relay: Uint8Array;
}
type Slot = 'audio' | 'camera' | 'screen1' | 'screen2';

export class SfuTransport implements Transport {
  readonly kind = 'sfu' as const;
  revoked = new Set<string>();
  onPeers?: (peers: PeerView[]) => void;
  onStats?: (stats: NetworkStats) => void;
  onError?: (message: string) => void;
  onState?: (state: Admission['state']) => void;
  onControl?: (token: string, secret?: string) => void;
  onControlReady?: (peer: string) => void;
  onChat?: (sender: ChatSender, message: unknown) => void;
  onChatDelete?: (token: string, from: string) => void;
  onWhiteboard?: (sender: ChatSender, message: Record<string, unknown>) => void;
  onMute?: (sender: ChatSender, token: string) => void;
  onStatus?: (status: SfuStatus) => void;
  private peers = new Map<string, Peer>();
  private departed = new Set<string>();
  private keys?: E2eeKeys;
  private worker: Worker;
  private support = encodedTransformSupport();
  private pc?: RTCPeerConnection;
  private slots = new Map<Slot, RTCRtpTransceiver>();
  private joined = false;
  private state: SfuState = 'connecting';
  private retryTimer?: ReturnType<typeof setTimeout>;
  private retries = 0;
  private negotiation = Promise.resolve();
  private epochs = new Map<number, Installed>();
  private current?: Epoch;
  private sendEpoch?: number;
  private switchTimer?: ReturnType<typeof setTimeout>;
  private rekeyTimer?: ReturnType<typeof setTimeout>;
  private outgoing = Promise.resolve();
  private pending: { from: string; data: string; at: number }[] = [];
  private seenEpochTokens = new Set<string>();
  private statsTimer: ReturnType<typeof setInterval>;
  private layerTimer: ReturnType<typeof setInterval>;
  private previous = { sent: 0, received: 0, time: performance.now() };
  private workerCalls = new Map<number, (value: unknown) => void>();
  private workerCall = 0;
  private counters = { encrypted: 0, decrypted: 0 };
  private disposed = false;

  constructor(
    private invite: Invite,
    readonly identity: PeerIdentity,
    private media: LocalMedia,
    private offer: SfuOffer,
    private send: (message: object) => void,
    private host: boolean,
  ) {
    if (!this.support)
      throw new Error(
        'Dieser Browser kann Medien nicht Ende-zu-Ende verschlüsseln. Konferenzen über den Server brauchen einen aktuellen Chrome, Edge, Firefox oder Safari.',
      );
    this.worker = new Worker(new URL('./e2ee.worker.ts', import.meta.url), {
      type: 'module',
      name: 'vidconfer-e2ee',
    });
    this.worker.onmessage = (event) => {
      const resolve = this.workerCalls.get(event.data?.id);
      if (resolve) {
        this.workerCalls.delete(event.data.id);
        resolve(event.data.stats);
      }
    };
    this.statsTimer = setInterval(() => void this.collectStats(), 5000);
    this.layerTimer = setInterval(() => void this.chooseLayers(), 1500);
    // In the server mode every participant uploads once, as if there were one receiver.
    this.media.camera.setParticipantCount(2, Number(this.media.microphoneOn));
  }
  // The ECDH key for receiving media keys, created once for this session.
  async e2eeToken(): Promise<string> {
    this.keys ??= await createE2eeKeys();
    return signE2eeKey(this.identity, this.invite.roomId, this.keys.publicKey);
  }
  get status(): SfuStatus {
    return {
      state: this.state,
      epoch: this.sendEpoch ?? 0,
      members: this.current?.members.length ?? 0,
      ...this.counters,
    };
  }
  private setState(state: SfuState) {
    this.state = state;
    this.onStatus?.(this.status);
    this.publish();
  }
  // The worker's counters, for tests and the connection dialog.
  workerStats(): Promise<unknown> {
    const id = ++this.workerCall;
    return new Promise((resolve) => {
      this.workerCalls.set(id, resolve);
      this.worker.postMessage({ type: 'stats', id });
    });
  }

  // --- Participants and keys ---------------------------------------------------------
  async register(certificate: string, e2ee?: string): Promise<Peer | undefined> {
    const admission = await verifyAdmission(
      certificate,
      this.invite.hostPublic,
      this.invite.roomId,
    );
    if (
      admission.peer === this.identity.id ||
      this.revoked.has(admission.peer) ||
      this.departed.has(`${admission.peer}:${admission.session}`) ||
      admission.state.revoked.includes(this.identity.id)
    )
      return;
    this.onState?.(admission.state);
    let key: JWK | undefined;
    if (e2ee)
      try {
        key = await verifyE2eeKey(e2ee, admission);
      } catch {
        this.onError?.('Ein Schlüssel für die Verschlüsselung wurde abgewiesen.');
      }
    let peer = this.peers.get(admission.peer);
    if (
      peer &&
      (peer.admission.session !== admission.session ||
        peer.admission.key.x !== admission.key.x ||
        peer.admission.key.y !== admission.key.y)
    ) {
      this.remove(admission.peer);
      peer = undefined;
    }
    if (peer) {
      if (admission.iat >= peer.admission.iat) {
        peer.admission = admission;
        peer.certificate = certificate;
      }
      const changed = !!key && (key.x !== peer.key?.x || key.y !== peer.key?.y);
      if (key) peer.key = key;
      if (changed) this.membershipChanged();
      // A member that returns, for example after a network drop, gets the epoch again.
      else if (this.host && key && this.current?.members.includes(admission.peer))
        void this.sealFor(peer, this.current);
      return peer;
    }
    peer = {
      admission,
      certificate,
      key,
      infos: [],
      streams: new Map(),
      seen: new Map(),
      reachable: false,
      layer: new Map(),
    };
    this.peers.set(admission.peer, peer);
    this.membershipChanged();
    this.publish();
    return peer;
  }
  remove(id: string) {
    const peer = this.peers.get(id);
    if (!peer) return;
    this.peers.delete(id);
    this.membershipChanged();
    this.publish();
  }
  applyRevocations(revoked: string[]) {
    this.revoked = new Set(revoked);
    for (const id of revoked) this.remove(id);
  }
  // Host only: a new epoch although nobody joined or left, for a renewed invitation link.
  rotateKeys() {
    this.membershipChanged();
  }
  // Host only: a new epoch for the current members, shortly after a change.
  private membershipChanged() {
    if (!this.host || this.disposed) return;
    clearTimeout(this.rekeyTimer);
    this.rekeyTimer = setTimeout(() => void this.rekey(), REKEY_MS);
  }
  private members(): string[] {
    return [
      this.identity.id,
      ...[...this.peers]
        .filter(([id, p]) => p.key && !this.revoked.has(id))
        .map(([id]) => id)
        .slice(0, 254),
    ];
  }
  private async rekey() {
    if (!this.host || this.disposed) return;
    const members = this.members();
    const epoch = newEpoch(members, this.current);
    await this.install(epoch);
    await Promise.all(
      members
        .filter((id) => id !== this.identity.id)
        .map((id) => this.sealFor(this.peers.get(id), epoch)),
    );
  }
  private async sealFor(peer: Peer | undefined, epoch: Epoch) {
    if (!peer?.key) return;
    try {
      const token = await sealEpoch(
        this.invite,
        { peer: peer.admission.peer, session: peer.admission.session, key: peer.key },
        epoch,
      );
      this.send({ type: 'e2ee-epoch', to: peer.admission.peer, token });
    } catch {
      this.onError?.('Ein Medienschlüssel konnte nicht verteilt werden.');
    }
  }
  private async receiveEpoch(token: string) {
    if (!this.keys || this.host) return;
    const epoch = await openEpoch(token, this.invite.hostPublic, this.invite.roomId, {
      id: this.identity.id,
      session: this.identity.session,
      privateKey: this.keys.privateKey,
    });
    if (this.seenEpochTokens.has(epoch.jti)) return;
    this.seenEpochTokens.add(epoch.jti);
    if (this.seenEpochTokens.size > 500) this.seenEpochTokens.clear();
    await this.install(epoch);
  }
  private async install(epoch: Epoch) {
    if (this.disposed) return;
    const known = this.epochs.get(epoch.id);
    if (!known) {
      const { media, relay } = await epochKeys(epoch.secret);
      this.epochs.set(epoch.id, { epoch, relay });
      this.worker.postMessage(
        { type: 'epoch', epoch: epoch.id, key: media.buffer, members: epoch.members },
        [media.buffer],
      );
      // Keep the newest epochs only.
      const old = [...this.epochs.values()]
        .sort((a, b) => b.epoch.at - a.epoch.at)
        .slice(KEEP_EPOCHS);
      for (const { epoch: e } of old) {
        this.epochs.delete(e.id);
        this.worker.postMessage({ type: 'forget', epoch: e.id });
      }
    }
    if (this.current && epoch.at <= this.current.at) return this.retryPending();
    this.current = epoch;
    clearTimeout(this.switchTimer);
    // The first epoch applies at once; later ones after the others have them, too.
    if (this.sendEpoch === undefined) this.switchTo(epoch);
    else this.switchTimer = setTimeout(() => this.switchTo(epoch), SWITCH_MS);
    this.retryPending();
    this.onStatus?.(this.status);
  }
  private switchTo(epoch: Epoch) {
    if (this.disposed || !this.epochs.has(epoch.id)) return;
    this.sendEpoch = epoch.id;
    this.worker.postMessage({
      type: 'send',
      epoch: epoch.id,
      index: epoch.members.indexOf(this.identity.id) + 1,
    });
    // Who is reachable follows the epoch messages are sent with.
    for (const [id, peer] of this.peers) {
      const reachable = epoch.members.includes(id) && !this.revoked.has(id);
      const opened = reachable && !peer.reachable;
      peer.reachable = reachable;
      if (opened) {
        this.sendMediaState(id);
        this.onControlReady?.(id);
      }
    }
    this.onStatus?.(this.status);
    this.publish();
  }

  // --- Messages --------------------------------------------------------------------
  // Messages to everybody use the epoch key, messages to one participant that
  // participant's own key. Sending is ordered; the return values count recipients.
  private relay(body: object, to?: Peer) {
    const epoch = this.sendEpoch !== undefined ? this.epochs.get(this.sendEpoch) : undefined;
    this.outgoing = this.outgoing
      .then(async () => {
        if (this.disposed) return;
        if (to) {
          if (!to.key) return;
          const data = await sealRelay(this.identity, this.invite.roomId, body, {
            peer: to.admission.peer,
            session: to.admission.session,
            key: to.key,
          });
          this.send({ type: 'relay', to: to.admission.peer, data });
        } else if (epoch) {
          const data = await sealRelay(this.identity, this.invite.roomId, body, {
            epoch: epoch.epoch.id,
            key: epoch.relay,
          });
          this.send({ type: 'relay', data });
        }
      })
      .catch(() => this.onError?.('Eine Nachricht konnte nicht verschlüsselt werden.'));
  }
  private open(): [string, Peer][] {
    return [...this.peers].filter(([id, p]) => p.reachable && !this.revoked.has(id));
  }
  reachable(): number {
    return this.open().length;
  }
  openPeers(): ChatSender[] {
    return this.open().map(([id, p]) => ({
      peer: id,
      name: p.admission.name,
      role: p.admission.role,
    }));
  }
  session(id: string): string | undefined {
    return this.peers.get(id)?.admission.session;
  }
  sendTo(id: string, message: object): boolean {
    const peer = this.peers.get(id);
    if (!peer || !peer.reachable || !peer.key || this.revoked.has(id)) return false;
    this.relay(message, peer);
    return true;
  }
  broadcast(message: object, except?: string): number {
    const recipients = this.open().filter(([id]) => id !== except).length;
    if (recipients) this.relay(message);
    return recipients;
  }
  // Host commands may carry the new invitation secret: always to each participant on its
  // own key, never to a removed one.
  sendControl(token: string, secret?: string, only?: string, except?: string) {
    for (const [id, peer] of this.open())
      if ((!only || id === only) && id !== except)
        this.relay({ type: 'admin', token, secret }, peer);
  }
  announceDeparture(): boolean {
    if (!this.reachable()) return false;
    this.relay({ type: 'leave' });
    return true;
  }
  private sendMediaState(only?: string) {
    const streams = this.localInfos();
    if (only) {
      const peer = this.peers.get(only);
      if (peer) this.relay({ type: 'media', streams }, peer);
    } else if (this.reachable()) this.relay({ type: 'media', streams });
  }
  private retryPending() {
    const now = Date.now();
    const pending = this.pending.filter((p) => now - p.at < PENDING_MS);
    this.pending = [];
    for (const p of pending) void this.receiveRelay(p.from, p.data, p.at);
  }
  private async receiveRelay(from: string, data: string, at = Date.now()) {
    const peer = this.peers.get(from);
    if (!peer || this.revoked.has(from) || !this.keys) return;
    let epoch: number | undefined;
    try {
      epoch = relayEpoch(data);
    } catch {
      return;
    }
    if (epoch !== undefined && !this.epochs.has(epoch)) {
      // Possibly encrypted for an epoch that is still on its way.
      if (this.pending.length < MAX_PENDING) this.pending.push({ from, data, at });
      return;
    }
    let opened: Awaited<ReturnType<typeof openRelay>>;
    try {
      opened = await openRelay(data, {
        room: this.invite.roomId,
        me: {
          id: this.identity.id,
          session: this.identity.session,
          privateKey: this.keys.privateKey,
        },
        sender: peer.admission,
        groupKey: (e) => this.epochs.get(e)?.relay,
      });
    } catch {
      return;
    }
    // Each message counts once; tokens expire after 45 seconds.
    const now = Date.now();
    for (const [id, seen] of peer.seen) if (now - seen > 60_000) peer.seen.delete(id);
    if (peer.seen.has(opened.id)) return;
    peer.seen.set(opened.id, now);
    this.dispatch(peer, opened.body, opened.single);
  }
  // The same rules as for the data channels of the P2P mode (mesh.ts): the sender is the
  // participant whose signature the message carries, never a field of the message.
  private dispatch(peer: Peer, m: Record<string, unknown>, single: boolean) {
    const id = peer.admission.peer;
    if (this.revoked.has(id)) return;
    const sender: ChatSender = { peer: id, name: peer.admission.name, role: peer.admission.role };
    if (
      m.type === 'media' &&
      Array.isArray(m.streams) &&
      m.streams.length <= 6 &&
      m.streams.every(
        (s: StreamInfo & { mid?: unknown }) =>
          s &&
          typeof s.id === 'string' &&
          s.id.length < 200 &&
          ['camera', 'audio', 'screen'].includes(s.kind) &&
          typeof s.label === 'string' &&
          typeof s.muted === 'boolean' &&
          (s.mid === undefined ||
            (typeof s.mid === 'string' && /^[A-Za-z0-9_-]{1,16}$/.test(s.mid))),
      )
    ) {
      peer.infos = (m.streams as (StreamInfo & { mid?: string })[]).map((s) => ({
        id: s.id,
        kind: s.kind,
        label: cleanName(s.label, 'Freigabe'),
        muted: s.muted,
        ...(s.mid ? { mid: s.mid } : {}),
      }));
      this.publish();
    } else if (m.type === 'admin' && typeof m.token === 'string' && single)
      this.onControl?.(m.token, typeof m.secret === 'string' ? m.secret : undefined);
    else if (m.type === 'chat') this.onChat?.(sender, m);
    else if (m.type === 'chat-delete' && typeof m.token === 'string' && m.token.length < 8000)
      this.onChatDelete?.(m.token, id);
    else if (typeof m.type === 'string' && m.type.startsWith('wb-')) this.onWhiteboard?.(sender, m);
    else if (
      m.type === 'mute' &&
      Object.keys(m).sort().join() === 'token,type' &&
      typeof m.token === 'string' &&
      m.token.length < 4000
    )
      this.onMute?.(sender, m.token);
    else if (m.type === 'leave') {
      this.departed.add(`${id}:${peer.admission.session}`);
      this.remove(id);
    }
  }

  // --- Server messages -------------------------------------------------------------
  async handle(message: ServerMessage) {
    if (this.disposed) return;
    if (message.type === 'relay') await this.receiveRelay(message.from, message.data);
    else if (message.type === 'e2ee-epoch')
      await this.receiveEpoch(message.token).catch(() =>
        this.onError?.('Ein ungültiger Medienschlüssel wurde abgewiesen.'),
      );
    else if (message.type === 'sfu-answer')
      this.negotiate(async (pc) => {
        await pc.setRemoteDescription({ type: 'answer', sdp: message.sdp });
      });
    else if (message.type === 'sfu-offer')
      this.negotiate(async (pc) => {
        await pc.setRemoteDescription({ type: 'offer', sdp: message.sdp });
        await pc.setLocalDescription(await pc.createAnswer());
        this.send({ type: 'sfu-answer', sdp: pc.localDescription!.sdp });
        this.dropStoppedStreams(pc);
      });
    else if (message.type === 'sfu-connected') {
      this.retries = 0;
      this.setState('connected');
      this.refreshQuality();
    } else if (message.type === 'sfu-closed') this.closed(message.reason);
  }
  private negotiate(step: (pc: RTCPeerConnection) => Promise<void>) {
    const pc = this.pc;
    if (!pc) return;
    this.negotiation = this.negotiation
      .then(() => (this.pc === pc ? step(pc) : undefined))
      .catch(() => {
        this.onError?.('Die Verbindung zum Server konnte nicht ausgehandelt werden.');
        this.rejoinLater();
      });
  }
  private closed(reason: string) {
    this.joined = false;
    this.closePc();
    // Removal and the end of the room reach the conference as signed host commands.
    if (reason === 'kicked' || reason === 'room-closed' || reason === 'left') {
      this.setState('stopped');
      return;
    }
    this.setState(reason === 'room-full' || reason === 'server-full' ? 'full' : 'reconnecting');
    this.rejoinLater(reason === 'room-full' || reason === 'server-full' ? 15_000 : undefined);
  }
  private rejoinLater(delay?: number) {
    clearTimeout(this.retryTimer);
    this.joined = false;
    if (this.disposed) return;
    this.retryTimer = setTimeout(
      () => void this.join(),
      delay ?? Math.min(15_000, 1000 * 2 ** Math.min(this.retries++, 4)),
    );
  }
  // The signaling connection is ready (again): join the SFU unless already joined.
  signalReady() {
    if (!this.joined && !this.retryTimer) void this.join();
  }
  // The signaling connection is gone; with it the server has ended the SFU session.
  signalLost() {
    clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
    this.joined = false;
    this.closePc();
    if (!this.disposed) this.setState('reconnecting');
  }
  retry() {
    this.send({ type: 'sfu-leave' });
    this.closePc();
    this.joined = false;
    clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
    void this.join();
  }

  // --- The connection to the SFU ---------------------------------------------------
  private async join() {
    clearTimeout(this.retryTimer);
    this.retryTimer = undefined;
    if (this.disposed || this.joined) return;
    this.joined = true;
    this.closePc();
    if (this.state !== 'full')
      this.setState(this.state === 'connected' ? 'reconnecting' : this.state);
    const pc = new RTCPeerConnection({
      bundlePolicy: 'max-bundle',
      rtcpMuxPolicy: 'require',
      iceServers: [],
      ...(this.support === 'streams' ? { encodedInsertableStreams: true } : {}),
    } as RTCConfiguration);
    this.pc = pc;
    this.slots.clear();
    for (const p of this.peers.values()) p.layer.clear();
    const audio = pc.addTransceiver('audio', { direction: 'sendonly' });
    const camera = pc.addTransceiver('video', {
      direction: 'sendonly',
      // Two simulcast layers; the SFU gives each receiver the one it asks for.
      sendEncodings: [
        { rid: 'l', scaleResolutionDownBy: 2, maxBitrate: 150_000 },
        { rid: 'h', scaleResolutionDownBy: 1, maxBitrate: this.offer.maxKbps * 1000 },
      ],
    });
    this.slots.set('audio', audio);
    this.slots.set('camera', camera);
    this.slots.set('screen1', pc.addTransceiver('video', { direction: 'sendonly' }));
    this.slots.set('screen2', pc.addTransceiver('video', { direction: 'sendonly' }));
    // The SFU forwards Opus and VP8 only; the worker's VP8 prefix rule depends on it.
    const video = RTCRtpSender.getCapabilities('video')?.codecs.filter((c) =>
      /\/(vp8|rtx)$/i.test(c.mimeType),
    );
    const sound = RTCRtpSender.getCapabilities('audio')?.codecs.filter((c) =>
      /\/opus$/i.test(c.mimeType),
    );
    for (const [slot, t] of this.slots)
      try {
        if (slot === 'audio' && sound?.length) t.setCodecPreferences(sound);
        if (slot !== 'audio' && video?.length) t.setCodecPreferences(video);
      } catch {
        /* The SFU rejects other codecs; negotiation then reports the failure. */
      }
    for (const [slot, t] of this.slots)
      this.transform(t.sender, { op: 'encrypt', kind: slot === 'audio' ? 'audio' : 'video' });
    pc.ontrack = (event) => this.track(event);
    pc.onconnectionstatechange = () => {
      if (this.pc !== pc) return;
      if (pc.connectionState === 'connected') this.setState('connected');
      if (pc.connectionState === 'failed') {
        this.send({ type: 'sfu-leave' });
        this.closed('failed');
      } else this.publish();
    };
    try {
      await this.attachTracks();
      await pc.setLocalDescription(await pc.createOffer());
      if (this.pc !== pc) return;
      // Candidates are not needed: the SFU learns the address from the connectivity
      // checks. The offer goes to the server and the SFU only, never to participants.
      const sdp = pc
        .localDescription!.sdp.split(/\r\n/)
        .filter((line) => !line.startsWith('a=candidate:'))
        .join('\r\n');
      this.send({ type: 'sfu-join', sdp });
    } catch {
      this.onError?.('Die Verbindung zum Server konnte nicht vorbereitet werden.');
      this.rejoinLater();
    }
  }
  private transform(
    endpoint: RTCRtpSender | RTCRtpReceiver,
    options: { op: 'encrypt' | 'decrypt'; kind: string; publisher?: string },
  ) {
    if (this.support === 'script') {
      const Transform = (
        window as unknown as { RTCRtpScriptTransform: new (w: Worker, o: object) => unknown }
      ).RTCRtpScriptTransform;
      (endpoint as unknown as { transform: unknown }).transform = new Transform(
        this.worker,
        options,
      );
    } else {
      const { readable, writable } = (
        endpoint as unknown as {
          createEncodedStreams: () => { readable: ReadableStream; writable: WritableStream };
        }
      ).createEncodedStreams();
      this.worker.postMessage({ type: 'transform', readable, writable, options }, [
        readable as unknown as Transferable,
        writable as unknown as Transferable,
      ]);
    }
  }
  private track(event: RTCTrackEvent) {
    // Stream ID `<participant>.<mid>`: the SFU names each forwarded track after its
    // publisher and the publisher's own mid (native/sfu).
    const name = event.streams[0]?.id ?? '';
    const match = /^([0-9a-f-]{36})\.([A-Za-z0-9_-]{1,16})$/i.exec(name);
    const peer = match ? this.peers.get(match[1].toLowerCase()) : undefined;
    this.transform(event.receiver, {
      op: 'decrypt',
      kind: event.track.kind,
      // Unknown streams get a publisher no KID belongs to: nothing is decrypted.
      publisher: peer ? peer.admission.peer : 'unknown',
    });
    if (!peer || !match) return;
    const stream = event.streams[0];
    peer.streams.set(match[2], stream);
    event.track.onended = () => {
      if (stream.getTracks().every((t) => t.readyState === 'ended')) peer.streams.delete(match[2]);
      this.publish();
    };
    this.publish();
  }
  // Stops showing tracks whose m-lines the SFU has stopped (their publisher left).
  private dropStoppedStreams(pc: RTCPeerConnection) {
    let changed = false;
    for (const t of pc.getTransceivers()) {
      if (t.currentDirection !== 'inactive' && t.currentDirection !== 'stopped') continue;
      for (const peer of this.peers.values())
        for (const [mid, stream] of peer.streams)
          if (stream.getTracks().includes(t.receiver.track)) {
            peer.streams.delete(mid);
            changed = true;
          }
    }
    if (changed) this.publish();
  }
  private closePc() {
    const pc = this.pc;
    this.pc = undefined;
    this.slots.clear();
    if (pc) {
      pc.ontrack = null;
      pc.onconnectionstatechange = null;
      pc.close();
    }
    for (const peer of this.peers.values()) peer.streams.clear();
  }
  // Which local source goes out on which pre-negotiated transceiver: no renegotiation is
  // needed when the camera, the microphone or a screen share changes.
  private sources(): Map<Slot, { track: MediaStreamTrack; info: StreamInfo }> {
    const out = new Map<Slot, { track: MediaStreamTrack; info: StreamInfo }>();
    const screens: Slot[] = ['screen1', 'screen2'];
    const infos = this.media.infos();
    for (const source of this.media.streams.values()) {
      const track = source.stream.getTracks().find((t) => t.readyState === 'live');
      if (!track) continue;
      const info = infos.find((i) => i.id === source.info.id) ?? source.info;
      if (source.info.kind === 'camera') {
        if (!isProtectedCameraTrack(track)) throw new Error('Unbearbeitete Kamera wurde gesperrt.');
        out.set('camera', { track, info });
      } else if (source.info.kind === 'audio') out.set('audio', { track, info });
      else {
        const slot = screens.shift();
        if (slot) out.set(slot, { track, info });
      }
    }
    return out;
  }
  private localInfos(): (StreamInfo & { mid?: string })[] {
    const out: (StreamInfo & { mid?: string })[] = [];
    for (const [slot, { info }] of this.sources()) {
      const mid = this.slots.get(slot)?.mid ?? undefined;
      out.push({ ...info, ...(mid ? { mid } : {}) });
    }
    return out;
  }
  private async attachTracks() {
    const sources = this.sources();
    for (const [slot, t] of this.slots) {
      const track = sources.get(slot)?.track ?? null;
      if (t.sender.track !== track) await t.sender.replaceTrack(track);
    }
  }
  syncLocal() {
    this.media.camera.setParticipantCount(2, Number(this.media.microphoneOn));
    void this.attachTracks()
      .then(() => {
        this.sendMediaState();
        this.refreshQuality();
      })
      .catch(() => this.onError?.('Eine lokale Quelle konnte nicht gesendet werden.'));
    this.publish();
  }
  refreshQuality() {
    for (const [slot, t] of this.slots) {
      const parameters = t.sender.getParameters();
      if (!parameters.encodings?.length) continue;
      const cap = this.offer.maxKbps * 1000;
      for (const encoding of parameters.encodings) {
        if (slot === 'camera') {
          const high = Math.min(cap, Math.max(this.media.camera.bitrate, 300_000));
          encoding.maxFramerate = this.media.camera.frameRate;
          encoding.maxBitrate = encoding.rid === 'l' ? Math.min(150_000, high / 3) : high;
          encoding.scaleResolutionDownBy = encoding.rid === 'l' ? 2 : 1;
        } else if (slot === 'audio') encoding.maxBitrate = 40_000;
        else {
          encoding.maxBitrate = Math.min(cap, 1_200_000);
          encoding.maxFramerate = 10;
        }
      }
      t.sender.setParameters(parameters).catch(() => {
        /* Applied again after the next negotiation. */
      });
    }
  }

  // --- Views, statistics, layers -------------------------------------------------------
  private publish() {
    if (this.disposed) return;
    const connected = this.state === 'connected';
    this.onPeers?.(
      [...this.peers].map(([id, p]) => {
        const streams: PeerView['streams'] = [];
        for (const [mid, stream] of p.streams) {
          const info = p.infos.find((i) => i.mid === mid);
          if (info)
            streams.push({
              stream,
              info: { id: info.id, kind: info.kind, label: info.label, muted: info.muted },
            });
        }
        return {
          id,
          name: p.admission.name,
          role: p.admission.role,
          status: !p.reachable ? 'authenticating' : connected ? 'connected' : 'connecting',
          microphoneOn: p.infos.some((i) => i.kind === 'audio' && !i.muted),
          cameraOn: p.infos.some((i) => i.kind === 'camera' && !i.muted),
          route: 'sfu',
          streams,
        } satisfies PeerView;
      }),
    );
  }
  private async collectStats() {
    const pc = this.pc;
    if (!pc) return;
    const counters = (await this.workerStats()) as {
      encrypted: { audio: number; video: number };
      decrypted: { audio: number; video: number };
    };
    this.counters = {
      encrypted: counters.encrypted.audio + counters.encrypted.video,
      decrypted: counters.decrypted.audio + counters.decrypted.video,
    };
    let sent = 0;
    let received = 0;
    let rtt = 0;
    let available = 0;
    let sendWidth = 0;
    let sendHeight = 0;
    let loss = 0;
    let limited = false;
    try {
      const report = await pc.getStats();
      report.forEach((s) => {
        if (s.type === 'outbound-rtp') {
          sent += s.bytesSent || 0;
          if (s.kind === 'video' && (s.frameWidth || 0) > sendWidth) {
            sendWidth = s.frameWidth;
            sendHeight = s.frameHeight || 0;
          }
          if (s.qualityLimitationReason === 'bandwidth' || s.qualityLimitationReason === 'cpu')
            limited = true;
        }
        if (s.type === 'inbound-rtp') received += s.bytesReceived || 0;
        if (s.type === 'candidate-pair' && s.nominated && s.state === 'succeeded') {
          rtt = (s.currentRoundTripTime || 0) * 1000;
          available = s.availableOutgoingBitrate || 0;
        }
        if (s.type === 'remote-inbound-rtp') loss = Math.max(loss, s.fractionLost || 0);
      });
    } catch {
      return;
    }
    if (
      this.media.camera.observe({
        peers: this.state === 'connected' ? 1 : 0,
        available: available || undefined,
        loss,
        limited,
      })
    )
      this.refreshQuality();
    const time = performance.now();
    const seconds = Math.max(1, (time - this.previous.time) / 1000);
    this.onStats?.({
      uploadKbps: (Math.max(0, sent - this.previous.sent) * 8) / seconds / 1000,
      downloadKbps: (Math.max(0, received - this.previous.received) * 8) / seconds / 1000,
      roundTripMs: rtt,
      connected: this.state === 'connected' ? this.reachable() : 0,
      total: this.peers.size,
      sendWidth,
      sendHeight,
      availableKbps: available / 1000,
      lossPercent: loss * 100,
    });
    this.previous = { sent, received, time };
    this.onStatus?.(this.status);
  }
  // Simulcast: the large layer for tiles shown large, and for the active speaker.
  private async chooseLayers() {
    const pc = this.pc;
    if (!pc || this.state !== 'connected') return;
    let speaker: string | undefined;
    let loudest = 0.02;
    try {
      const report = await pc.getStats();
      const byTrack = new Map<string, string>();
      for (const [id, p] of this.peers)
        for (const stream of p.streams.values())
          for (const t of stream.getAudioTracks()) byTrack.set(t.id, id);
      report.forEach((s) => {
        if (s.type === 'inbound-rtp' && s.kind === 'audio' && (s.audioLevel || 0) > loudest) {
          const id = byTrack.get(s.trackIdentifier);
          if (id) {
            loudest = s.audioLevel;
            speaker = id;
          }
        }
      });
    } catch {
      /* Without levels only the tile sizes count. */
    }
    const videos = [...document.querySelectorAll('video')];
    const ratio = window.devicePixelRatio || 1;
    for (const [id, p] of this.peers) {
      const camera = p.infos.find((i) => i.kind === 'camera' && i.mid);
      const stream = camera?.mid ? p.streams.get(camera.mid) : undefined;
      if (!stream) continue;
      const width = Math.max(
        0,
        ...videos
          .filter(
            (v) => v.srcObject === stream || (v.srcObject as MediaStream | null)?.id === stream.id,
          )
          .map((v) => v.clientWidth * ratio),
      );
      const rid: 'l' | 'h' =
        width >= LARGE_LAYER_WIDTH || (id === speaker && width >= SPEAKER_LAYER_WIDTH) ? 'h' : 'l';
      if (p.layer.get(camera!.mid!) === rid) continue;
      p.layer.set(camera!.mid!, rid);
      this.send({ type: 'sfu-layer', publisher: id, rid });
    }
  }
  dispose() {
    this.disposed = true;
    clearInterval(this.statsTimer);
    clearInterval(this.layerTimer);
    clearTimeout(this.retryTimer);
    clearTimeout(this.switchTimer);
    clearTimeout(this.rekeyTimer);
    this.send({ type: 'sfu-leave' });
    this.closePc();
    this.worker.terminate();
    this.peers.clear();
    this.epochs.clear();
    this.state = 'stopped';
    this.onPeers?.([]);
  }
}
