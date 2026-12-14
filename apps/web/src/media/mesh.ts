import { verifyAdmission, signSignal, verifySignal } from '../../../../packages/protocol/crypto.ts';
import {
  cleanName,
  type Admission,
  type Invite,
  type PeerIdentity,
  type StreamInfo,
} from '../../../../packages/protocol/index.ts';
import type { LocalMedia } from './local.ts';
import { isProtectedCameraTrack } from './camera.ts';
import type { Transport } from './transport.ts';
import {
  classifyCandidate,
  countCandidate,
  createPeerDiagnostics,
  noteCandidateError,
  pairStats,
  pushState,
  signalKind,
  type PeerDiagnostics,
  type StateKind,
} from '../diagnostics/peer.ts';

export interface PeerView {
  id: string;
  name: string;
  role: 'host' | 'guest';
  status: 'authenticating' | 'connecting' | 'connected' | 'disconnected' | 'failed';
  streams: { stream: MediaStream; info: StreamInfo }[];
  microphoneOn: boolean;
  cameraOn: boolean;
  // How the media path runs once connected: directly between devices or through the
  // operator's TURN relay (which only forwards DTLS-SRTP packets it cannot decrypt).
  route?: 'direct' | 'relay' | 'sfu';
}
// Only STUN, or TURN with the time-limited credentials the signaling server issues to
// authenticated members. Anything else (other schemes, credentials on STUN) is refused.
export function checkIceServers(servers: RTCIceServer[]) {
  const ok = servers.every((s) => {
    const urls = [s.urls].flat();
    if (!urls.length || urls.some((u) => typeof u !== 'string' || /\s/.test(u))) return false;
    if (urls.every((u) => /^stuns?:./.test(u))) return !s.username && !s.credential;
    return (
      urls.every((u) => /^turns?:./.test(u)) &&
      typeof s.username === 'string' &&
      !!s.username &&
      typeof s.credential === 'string' &&
      !!s.credential
    );
  });
  if (!ok) throw new Error('Nur STUN und das eigene TURN-Relay mit Zugangsdaten sind zugelassen.');
}
// Reads from getStats whether the selected candidate pair uses a relay candidate.
export function routeOf(report: RTCStatsReport): 'direct' | 'relay' | undefined {
  let pair: { localCandidateId?: string; remoteCandidateId?: string } | undefined;
  report.forEach((s) => {
    if (s.type === 'transport' && s.selectedCandidatePairId)
      pair = report.get(s.selectedCandidatePairId) || pair;
  });
  if (!pair)
    report.forEach((s) => {
      if (s.type === 'candidate-pair' && (s.selected || (s.nominated && s.state === 'succeeded')))
        pair ||= s;
    });
  if (!pair) return undefined;
  const local = pair.localCandidateId ? report.get(pair.localCandidateId) : undefined;
  const remote = pair.remoteCandidateId ? report.get(pair.remoteCandidateId) : undefined;
  return local?.candidateType === 'relay' || remote?.candidateType === 'relay' ? 'relay' : 'direct';
}
// Who sent a data channel message (chat or whiteboard), from the host-signed admission
// of that channel.
export interface ChatSender {
  peer: string;
  name: string;
  role: 'host' | 'guest';
}
export interface NetworkStats {
  uploadKbps: number;
  downloadKbps: number;
  roundTripMs: number;
  connected: number;
  total: number;
  /** Size the camera encoder actually sends (largest over the connections); 0 if none. */
  sendWidth: number;
  sendHeight: number;
  /** Lowest estimated available outgoing bitrate; 0 when the browser reports none. */
  availableKbps: number;
  /** Highest share of lost camera packets reported by a receiver, in percent. */
  lossPercent: number;
}
interface Peer {
  admission: Admission;
  certificate: string;
  pc?: RTCPeerConnection;
  channel?: RTCDataChannel;
  authenticated: boolean;
  outSequence: number;
  inSequence: number;
  sendQueue: Promise<void>;
  receiveQueue: Promise<void>;
  operationQueue: Promise<void>;
  senders: Map<string, RTCRtpSender>;
  remoteStreams: Map<string, MediaStream>;
  infos: StreamInfo[];
  candidates: RTCIceCandidateInit[];
  makingOffer: boolean;
  ignoreOffer: boolean;
  settingAnswer: boolean;
  status: PeerView['status'];
  restartAttempts: number;
  route?: PeerView['route'];
  connectionTimer?: ReturnType<typeof setTimeout>;
  // Counters for the connection diagnosis: small, capped and without addresses.
  diag: ReturnType<typeof createPeerDiagnostics>;
  diagStart: number;
}
export class Mesh implements Transport {
  readonly kind = 'p2p' as const;
  private peers = new Map<string, Peer>();
  private departed = new Set<string>();
  private statsTimer: ReturnType<typeof setInterval>;
  private previous = { sent: 0, received: 0, time: performance.now() };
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
  revoked = new Set<string>();
  constructor(
    private invite: Invite,
    readonly identity: PeerIdentity,
    private media: LocalMedia,
    private iceServers: RTCIceServer[],
    private relay: (to: string, token: string) => void,
  ) {
    checkIceServers(iceServers);
    this.statsTimer = setInterval(() => {
      void this.collectStats();
    }, 5000);
  }
  private publish() {
    const microphones =
      Number(this.media.microphoneOn) +
      [...this.peers.values()].filter((p) => p.infos.some((i) => i.kind === 'audio' && !i.muted))
        .length;
    if (this.media.camera.setParticipantCount(this.peers.size + 1, microphones))
      this.refreshQuality();
    this.onPeers?.(
      [...this.peers].map(([id, p]) => ({
        id,
        name: p.admission.name,
        role: p.admission.role,
        status: p.status,
        microphoneOn: p.infos.some((i) => i.kind === 'audio' && !i.muted),
        cameraOn: p.infos.some((i) => i.kind === 'camera' && !i.muted),
        route: p.status === 'connected' ? p.route : undefined,
        streams: [...p.remoteStreams].map(([streamId, stream]) => ({
          stream,
          info: p.infos.find((i) => i.id === streamId) || {
            id: streamId,
            kind: stream.getAudioTracks().length ? 'audio' : 'camera',
            label: 'Video',
            muted: false,
          },
        })),
      })),
    );
  }
  async register(certificate: string): Promise<Peer | undefined> {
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
      if (!peer.pc && !peer.authenticated) this.send(peer, { hello: true });
      return peer;
    }
    peer = {
      admission,
      certificate,
      authenticated: false,
      outSequence: 0,
      inSequence: 0,
      sendQueue: Promise.resolve(),
      receiveQueue: Promise.resolve(),
      operationQueue: Promise.resolve(),
      senders: new Map(),
      remoteStreams: new Map(),
      infos: [],
      candidates: [],
      makingOffer: false,
      ignoreOffer: false,
      settingAnswer: false,
      status: 'authenticating',
      restartAttempts: 0,
      diag: createPeerDiagnostics(admission.peer, admission.role),
      diagStart: performance.now(),
    };
    this.peers.set(admission.peer, peer);
    this.publish();
    this.send(peer, { hello: true });
    return peer;
  }
  private send(peer: Peer, payload: Partial<Parameters<typeof signSignal>[1]>) {
    peer.sendQueue = peer.sendQueue
      .then(async () => {
        const token = await signSignal(this.identity, {
          ...payload,
          room: this.invite.roomId,
          from: this.identity.id,
          to: peer.admission.peer,
          fromSession: this.identity.session,
          toSession: peer.admission.session,
          sequence: ++peer.outSequence,
        });
        this.relay(peer.admission.peer, token);
        peer.diag.sent[signalKind(payload)]++;
      })
      .catch(() => this.onError?.('Eine Verbindungsnachricht konnte nicht signiert werden.'));
  }
  async receive(from: string, certificate: string, token: string) {
    let peer = this.peers.get(from);
    if (!peer) peer = await this.register(certificate);
    if (!peer || peer.admission.peer !== from || this.revoked.has(from)) return;
    const p = peer;
    p.receiveQueue = p.receiveQueue
      .then(async () => {
        let message: Awaited<ReturnType<typeof verifySignal>>;
        try {
          message = await verifySignal(token, p.admission, this.identity, this.invite.roomId);
          if (message.sequence <= p.inSequence) throw new Error('Wiederholte Nachricht.');
        } catch (error) {
          p.diag.rejected++;
          throw error;
        }
        p.inSequence = message.sequence;
        const kind = signalKind(message);
        p.diag.received[kind]++;
        if (kind === 'candidate') {
          const info = classifyCandidate(message.candidate!.candidate!);
          if (info) countCandidate(p.diag.remote, info);
        }
        if (message.hello) {
          if ((!p.pc || message.reset) && p.admission.exp <= Math.floor(Date.now() / 1000))
            throw new Error('Die Teilnahmeberechtigung muss zuerst erneuert werden.');
          if (message.reset) this.closeConnection(p);
          if (!p.authenticated) {
            p.authenticated = true;
            this.send(p, { hello: true });
            this.createConnection(p);
          }
          return;
        }
        if (!p.authenticated || !p.pc)
          throw new Error('Gegenstelle hat den Schlüsselbesitz nicht nachgewiesen.');
        p.operationQueue = p.operationQueue
          .then(async () => {
            const pc = p.pc!;
            if (message.description) {
              const description = message.description;
              const readyForOffer =
                !p.makingOffer && (pc.signalingState === 'stable' || p.settingAnswer);
              const collision = description.type === 'offer' && !readyForOffer;
              p.ignoreOffer = this.identity.id < p.admission.peer && collision;
              if (p.ignoreOffer) return;
              p.settingAnswer = description.type === 'answer';
              try {
                await pc.setRemoteDescription(description);
              } finally {
                p.settingAnswer = false;
              }
              p.infos = message.streams || [];
              for (const candidate of p.candidates.splice(0)) await this.addCandidate(p, candidate);
              if (description.type === 'offer') {
                await pc.setLocalDescription();
                this.send(p, {
                  description: pc.localDescription!.toJSON(),
                  streams: this.media.infos(),
                });
              }
              this.publish();
            } else if (message.candidate) {
              if (!pc.remoteDescription) {
                if (p.candidates.length < 64) p.candidates.push(message.candidate);
                else p.diag.remoteDiscarded++;
              } else await this.addCandidate(p, message.candidate);
            }
          })
          .catch(() => {
            p.status = 'failed';
            this.publish();
            this.onError?.(
              `Die direkte Verbindung zu ${p.admission.name} konnte nicht aufgebaut werden.`,
            );
          });
        await p.operationQueue;
      })
      .catch(() =>
        this.onError?.(
          'Eine nicht authentifizierte oder wiederholte Verbindungsnachricht wurde abgewiesen.',
        ),
      );
  }
  private async addCandidate(peer: Peer, candidate: RTCIceCandidateInit) {
    const pc = peer.pc;
    if (!pc?.remoteDescription) return;
    const ufrag =
      candidate.usernameFragment || /(?:^|\s)ufrag\s+(\S+)/.exec(candidate.candidate || '')?.[1];
    const current = [...(pc.remoteDescription.sdp || '').matchAll(/^a=ice-ufrag:([^\r\n]+)/gm)].map(
      (m) => m[1],
    );
    // Glare rollback and ICE restart may leave signed candidates from a previous
    // ICE generation in flight. They must not poison the accepted SDP exchange.
    if (ufrag && !current.includes(ufrag)) {
      peer.diag.remoteDiscarded++;
      return;
    }
    try {
      await pc.addIceCandidate(candidate);
    } catch {
      peer.diag.remoteDiscarded++;
      if (!peer.ignoreOffer && pc.connectionState !== 'closed')
        this.onError?.('Ein veralteter Verbindungskandidat wurde verworfen.');
    }
  }
  private createConnection(peer: Peer) {
    if (
      !peer.authenticated ||
      this.revoked.has(peer.admission.peer) ||
      peer.admission.exp <= Math.floor(Date.now() / 1000)
    )
      throw new Error('Nicht authentifizierter Teilnehmer oder Teilnahmeberechtigung abgelaufen.');
    if (peer.pc) return;
    const pc = new RTCPeerConnection({
      iceServers: this.iceServers,
      // Direct paths are preferred; a relay candidate is used only when none works.
      iceTransportPolicy: 'all',
      bundlePolicy: 'max-bundle',
      rtcpMuxPolicy: 'require',
      iceCandidatePoolSize: 0,
    });
    peer.pc = pc;
    peer.status = 'connecting';
    this.watch(peer, pc);
    pc.onicecandidate = (event) => {
      if (event.candidate) this.send(peer, { candidate: event.candidate.toJSON() });
    };
    pc.onnegotiationneeded = () => {
      peer.operationQueue = peer.operationQueue
        .then(async () => {
          if (pc.signalingState !== 'stable' || pc.connectionState === 'closed') return;
          // Deterministic initial offerer avoids rolling back newly added camera
          // transceivers. Later simultaneous changes use perfect negotiation.
          if (!pc.remoteDescription && this.identity.id > peer.admission.peer) return;
          try {
            peer.makingOffer = true;
            await pc.setLocalDescription();
            this.send(peer, {
              description: pc.localDescription!.toJSON(),
              streams: this.media.infos(),
            });
          } finally {
            peer.makingOffer = false;
          }
        })
        .catch(() => this.onError?.('Die Medienverbindung konnte nicht neu ausgehandelt werden.'));
    };
    pc.ontrack = (event) => {
      const stream = event.streams[0] || new MediaStream([event.track]);
      peer.remoteStreams.set(stream.id, stream);
      event.track.onended = () => {
        if (stream.getTracks().every((t) => t.readyState === 'ended'))
          peer.remoteStreams.delete(stream.id);
        this.publish();
      };
      this.publish();
    };
    pc.onconnectionstatechange = () => {
      clearTimeout(peer.connectionTimer);
      const state = pc.connectionState;
      peer.status =
        state === 'connected'
          ? 'connected'
          : state === 'failed'
            ? 'failed'
            : state === 'disconnected'
              ? 'disconnected'
              : 'connecting';
      if (state === 'connected') {
        peer.restartAttempts = 0;
        void this.quality(peer);
      }
      if (state === 'failed' && peer.restartAttempts < 2) {
        peer.restartAttempts++;
        peer.connectionTimer = setTimeout(() => {
          if (pc.connectionState === 'failed') {
            peer.diag.iceRestarts++;
            pc.restartIce();
          }
        }, peer.restartAttempts * 1500);
      }
      if (state === 'disconnected')
        peer.connectionTimer = setTimeout(() => {
          if (pc.connectionState === 'disconnected') {
            peer.diag.iceRestarts++;
            pc.restartIce();
            peer.status = 'failed';
            this.publish();
          }
        }, 8000);
      this.publish();
    };
    pc.ondatachannel = (event) => this.setupChannel(peer, event.channel);
    if (this.identity.id < peer.admission.peer)
      this.setupChannel(peer, pc.createDataChannel('vidconfer-control', { ordered: true }));
    this.syncPeer(peer);
    this.publish();
  }
  // Records states, own candidates and candidate errors of a connection for the diagnosis.
  // Listeners only count; they never change the connection.
  private watch(peer: Peer, pc: RTCPeerConnection) {
    const d = peer.diag;
    if (d.current.connection !== undefined) d.resets++;
    d.current = {};
    const at = () => (performance.now() - peer.diagStart) / 1000;
    const states: [string, StateKind, () => string][] = [
      ['icegatheringstatechange', 'gathering', () => pc.iceGatheringState],
      ['iceconnectionstatechange', 'ice', () => pc.iceConnectionState],
      ['connectionstatechange', 'connection', () => pc.connectionState],
      ['signalingstatechange', 'signaling', () => pc.signalingState],
    ];
    for (const [event, kind, read] of states) {
      d.current[kind] = read();
      pc.addEventListener(event, () => {
        if (peer.pc === pc) pushState(d, at(), kind, read());
      });
    }
    pc.addEventListener('icecandidate', (event) => {
      const candidate = (event as RTCPeerConnectionIceEvent).candidate;
      if (peer.pc !== pc || !candidate?.candidate) return;
      const relay = (candidate as RTCIceCandidate & { relayProtocol?: string }).relayProtocol;
      const info = classifyCandidate(candidate.candidate, relay);
      if (info) countCandidate(d.local, info);
    });
    pc.addEventListener('icecandidateerror', (event) => {
      const e = event as RTCPeerConnectionIceErrorEvent;
      if (peer.pc === pc) noteCandidateError(d, at(), e.errorCode, e.errorText, e.url);
    });
  }
  // Snapshot of the diagnosis of one or all peers, with the current getStats values.
  // Called only while the diagnosis dialog is open or a report is copied.
  async diagnose(id?: string): Promise<PeerDiagnostics[]> {
    const result: PeerDiagnostics[] = [];
    for (const [peerId, p] of this.peers) {
      if (id && peerId !== id) continue;
      let stats: PeerDiagnostics['stats'];
      try {
        if (p.pc) {
          const report = await p.pc.getStats();
          const entries: Record<string, unknown>[] = [];
          report.forEach((s) => entries.push(s));
          stats = pairStats(entries);
        }
      } catch {
        /* A closing connection has no statistics. */
      }
      result.push({
        ...structuredClone(p.diag),
        status: p.status,
        ...(p.status === 'connected' && p.route ? { route: p.route } : {}),
        age: (performance.now() - p.diagStart) / 1000,
        ...(stats ? { stats } : {}),
      });
    }
    return result;
  }
  private setupChannel(peer: Peer, channel: RTCDataChannel) {
    if (channel.label !== 'vidconfer-control') {
      channel.close();
      return;
    }
    peer.channel = channel;
    channel.onopen = () => {
      this.sendMediaState(peer);
      this.onControlReady?.(peer.admission.peer);
    };
    channel.onmessage = (event) => {
      if (typeof event.data !== 'string' || event.data.length > 100_000) return;
      try {
        const m = JSON.parse(event.data);
        if (
          m.type === 'media' &&
          Array.isArray(m.streams) &&
          m.streams.length <= 6 &&
          m.streams.every(
            (s: StreamInfo) =>
              typeof s.id === 'string' &&
              s.id.length < 200 &&
              ['camera', 'audio', 'screen'].includes(s.kind) &&
              typeof s.label === 'string' &&
              typeof s.muted === 'boolean',
          )
        ) {
          peer.infos = m.streams.map((s: StreamInfo) => ({
            ...s,
            label: cleanName(s.label, 'Freigabe'),
          }));
          this.publish();
        }
        if (m.type === 'admin' && typeof m.token === 'string')
          this.onControl?.(m.token, typeof m.secret === 'string' ? m.secret : undefined);
        if (m.type === 'chat' && !this.revoked.has(peer.admission.peer))
          this.onChat?.(
            {
              peer: peer.admission.peer,
              name: peer.admission.name,
              role: peer.admission.role,
            },
            m,
          );
        if (m.type === 'chat-delete' && typeof m.token === 'string' && m.token.length < 8000)
          this.onChatDelete?.(m.token, peer.admission.peer);
        // Whiteboard messages; the sender is the channel's admitted peer, never a field.
        if (
          typeof m.type === 'string' &&
          m.type.startsWith('wb-') &&
          !this.revoked.has(peer.admission.peer)
        )
          this.onWhiteboard?.(
            {
              peer: peer.admission.peer,
              name: peer.admission.name,
              role: peer.admission.role,
            },
            m,
          );
        // A host's request to switch this device's microphone off. Only the exact shape
        // counts; the receiver checks the channel's role and the host signature.
        if (
          m.type === 'mute' &&
          Object.keys(m).sort().join() === 'token,type' &&
          typeof m.token === 'string' &&
          m.token.length < 4000 &&
          !this.revoked.has(peer.admission.peer)
        )
          this.onMute?.(
            {
              peer: peer.admission.peer,
              name: peer.admission.name,
              role: peer.admission.role,
            },
            m.token,
          );
        if (m.type === 'leave') {
          this.departed.add(`${peer.admission.peer}:${peer.admission.session}`);
          this.remove(peer.admission.peer);
        }
      } catch {
        /* Invalid control messages never reach WebRTC or UI state. */
      }
    };
  }
  announceDeparture(): boolean {
    let sent = false;
    for (const p of this.peers.values())
      if (p.channel?.readyState === 'open') {
        p.channel.send(JSON.stringify({ type: 'leave' }));
        sent = true;
      }
    return sent;
  }
  private sendMediaState(peer: Peer) {
    if (peer.channel?.readyState === 'open')
      peer.channel.send(JSON.stringify({ type: 'media', streams: this.media.infos() }));
  }
  sendControl(token: string, secret?: string, only?: string, except?: string) {
    for (const [id, peer] of this.peers)
      if (
        (!only || id === only) &&
        id !== except &&
        !this.revoked.has(id) &&
        peer.channel?.readyState === 'open'
      )
        peer.channel.send(JSON.stringify({ type: 'admin', token, secret }));
  }
  // Participants with an open, authenticated data channel.
  reachable(): number {
    return [...this.peers].filter(
      ([id, peer]) => !this.revoked.has(id) && peer.channel?.readyState === 'open',
    ).length;
  }
  // Participants with an open, authenticated data channel, as their admission names them.
  openPeers(): ChatSender[] {
    return [...this.peers]
      .filter(([id, peer]) => !this.revoked.has(id) && peer.channel?.readyState === 'open')
      .map(([id, peer]) => ({ peer: id, name: peer.admission.name, role: peer.admission.role }));
  }
  // The session a participant was admitted with, for messages bound to it.
  session(id: string): string | undefined {
    return this.peers.get(id)?.admission.session;
  }
  // One participant only, for example a whiteboard snapshot it asked for.
  sendTo(id: string, message: object): boolean {
    const peer = this.peers.get(id);
    if (!peer || this.revoked.has(id) || peer.channel?.readyState !== 'open') return false;
    try {
      peer.channel.send(JSON.stringify(message));
      return true;
    } catch {
      return false;
    }
  }
  // Chat, chat deletions and whiteboard strokes go directly to every connected
  // participant, never via the server.
  broadcast(message: object, except?: string): number {
    const data = JSON.stringify(message);
    let sent = 0;
    for (const [id, peer] of this.peers)
      if (id !== except && !this.revoked.has(id) && peer.channel?.readyState === 'open')
        try {
          peer.channel.send(data);
          sent++;
        } catch {
          /* A closing or overloaded channel skips this message. */
        }
    return sent;
  }
  private syncPeer(peer: Peer) {
    if (!peer.pc || !peer.authenticated) return;
    const active = new Set<string>();
    for (const source of this.media.streams.values())
      for (const track of source.stream.getTracks()) {
        if (track.readyState !== 'live') continue;
        if (source.info.kind === 'camera' && !isProtectedCameraTrack(track))
          throw new Error('Unbearbeitete Kamera wurde gesperrt.');
        active.add(track.id);
        if (!peer.senders.has(track.id))
          peer.senders.set(track.id, peer.pc.addTrack(track, source.stream));
      }
    for (const [id, sender] of peer.senders)
      if (!active.has(id)) {
        peer.pc.removeTrack(sender);
        peer.senders.delete(id);
      }
    this.sendMediaState(peer);
    void this.quality(peer);
  }
  syncLocal() {
    this.publish();
    for (const p of this.peers.values()) this.syncPeer(p);
  }
  private async quality(peer: Peer) {
    for (const sender of peer.senders.values()) {
      if (!sender.track) continue;
      const source = [...this.media.streams.values()].find((s) =>
        s.stream.getTracks().includes(sender.track!),
      );
      const parameters = sender.getParameters();
      if (!parameters.encodings?.length) continue;
      for (const encoding of parameters.encodings) {
        if (source?.info.kind === 'camera') {
          encoding.maxBitrate = this.media.camera.bitrate;
          encoding.maxFramerate = this.media.camera.frameRate;
          encoding.scaleResolutionDownBy = 1;
        } else if (source?.info.kind === 'screen') {
          encoding.maxBitrate = 1_200_000;
          encoding.maxFramerate = 10;
        } else encoding.maxBitrate = 40_000;
      }
      try {
        await sender.setParameters(parameters);
      } catch {
        /* Some browsers apply encoding controls only after negotiation; retry on connection and next media update. */
      }
    }
  }
  private closeConnection(peer: Peer) {
    clearTimeout(peer.connectionTimer);
    peer.channel?.close();
    if (peer.pc) {
      peer.pc.onconnectionstatechange = null;
      peer.pc.onnegotiationneeded = null;
      peer.pc.onicecandidate = null;
      peer.pc.close();
    }
    peer.pc = undefined;
    peer.route = undefined;
    peer.channel = undefined;
    peer.senders.clear();
    peer.remoteStreams.clear();
    peer.authenticated = false;
    peer.candidates = [];
  }
  remove(id: string) {
    const p = this.peers.get(id);
    if (p) this.closeConnection(p);
    this.peers.delete(id);
    this.publish();
  }
  applyRevocations(revoked: string[]) {
    this.revoked = new Set(revoked);
    for (const id of revoked) this.remove(id);
  }
  retry() {
    for (const p of this.peers.values()) {
      if (p.status === 'failed' || p.status === 'disconnected') {
        this.closeConnection(p);
        this.send(p, { hello: true, reset: true });
      }
    }
  }
  private async collectStats() {
    let sent = 0;
    let received = 0;
    let rtt = 0;
    let routes = false;
    let sendWidth = 0;
    let sendHeight = 0;
    let available = Number.POSITIVE_INFINITY;
    let loss = 0;
    let limited = false;
    const camera = this.media.camera.stream.getVideoTracks()[0]?.id;
    for (const p of this.peers.values()) {
      if (!p.pc) continue;
      try {
        const report = await p.pc.getStats();
        const route = routeOf(report);
        if (route !== p.route) {
          p.route = route;
          routes = true;
        }
        const sources = new Set<string>();
        const outbound = new Set<string>();
        report.forEach((s) => {
          if (s.type === 'media-source' && s.kind === 'video' && s.trackIdentifier === camera)
            sources.add(s.id);
        });
        report.forEach((s) => {
          if (s.type === 'outbound-rtp' && !s.isRemote) sent += s.bytesSent || 0;
          if (s.type === 'inbound-rtp' && !s.isRemote) received += s.bytesReceived || 0;
          if (s.type === 'candidate-pair' && s.state === 'succeeded') {
            rtt = Math.max(rtt, (s.currentRoundTripTime || 0) * 1000);
            if (s.nominated && s.availableOutgoingBitrate > 0)
              available = Math.min(available, s.availableOutgoingBitrate);
          }
          if (s.type === 'outbound-rtp' && sources.has(s.mediaSourceId)) {
            outbound.add(s.id);
            if ((s.frameWidth || 0) > sendWidth) {
              sendWidth = s.frameWidth;
              sendHeight = s.frameHeight || 0;
            }
            if (s.qualityLimitationReason === 'bandwidth' || s.qualityLimitationReason === 'cpu')
              limited = true;
          }
        });
        report.forEach((s) => {
          if (s.type === 'remote-inbound-rtp' && outbound.has(s.localId))
            loss = Math.max(loss, s.fractionLost || 0);
        });
      } catch {
        /* A peer may leave during stats collection. */
      }
    }
    const connected = [...this.peers.values()].filter((p) => p.status === 'connected').length;
    // "Auto" resolution reacts to these values; a change goes to every sender.
    if (
      this.media.camera.observe({
        peers: connected,
        available: Number.isFinite(available) ? available : undefined,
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
      connected,
      total: this.peers.size,
      sendWidth,
      sendHeight,
      availableKbps: Number.isFinite(available) ? available / 1000 : 0,
      lossPercent: loss * 100,
    });
    this.previous = { sent, received, time };
    if (routes) this.publish();
  }
  /** Applies the camera's current profile to every sender. */
  refreshQuality() {
    for (const p of this.peers.values()) void this.quality(p);
  }
  dispose() {
    clearInterval(this.statsTimer);
    for (const p of this.peers.values()) this.closeConnection(p);
    this.peers.clear();
    this.publish();
  }
}
