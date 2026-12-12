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
  signRenewal,
  verifyAdmin,
  verifyAdmission,
  verifyRenewableAdmission,
  verifyInvitationProof,
  verifyRenewal,
} from '../../../packages/protocol/crypto.ts';
import {
  TOKEN,
  isRoomState,
  type Admission,
  type AdminCommand,
  type Invite,
  type PeerIdentity,
  type RoomInfo,
  type RoomState,
  type ServerMessage,
} from '../../../packages/protocol/index.ts';
import { LocalMedia, type LocalStream } from './media/local.ts';
import { Mesh, type NetworkStats, type PeerView } from './media/mesh.ts';
import type { CameraStatus } from './media/camera.ts';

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
    background: '#d9e4d9',
    devices: [] as MediaDeviceInfo[],
    network: {
      uploadKbps: 0,
      downloadKbps: 0,
      roundTripMs: 0,
      connected: 0,
      total: 0,
    } as NetworkStats,
    leftReason: 'Du hast die Konferenz verlassen.',
  });
  private invite?: Invite;
  private identity?: PeerIdentity;
  private media?: LocalMedia;
  private mesh?: Mesh;
  private socket?: WebSocket;
  private certificate?: string;
  private stopped = true;
  private joined = false;
  private reconnectAttempts = 0;
  private reconnectTimer?: ReturnType<typeof setTimeout>;
  private admissionTimer?: ReturnType<typeof setInterval>;
  private renewalTimer?: ReturnType<typeof setInterval>;
  private messageQueue = Promise.resolve();
  private pendingPeers = new Map<string, string>();
  private issued = new Map<string, { admission: Admission; certificate: string }>();
  private roomState: RoomState = { version: 0, locked: false, ended: false, revoked: [] };
  private lastAdmin?: { token: string; secret?: string; timestamp: number };
  private toastTimer?: ReturnType<typeof setTimeout>;
  private expiryTimer?: ReturnType<typeof setTimeout>;
  private adminQueue = Promise.resolve();
  private outgoingAdminQueue = Promise.resolve();

  constructor() {
    try {
      this.state.name = localStorage.getItem('vidconfer-name') || '';
    } catch {
      /* Preferences are optional. */
    }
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
  async create(title: string, password: string, durationMinutes: number) {
    if (this.state.busy) return;
    this.state.busy = true;
    this.state.error = '';
    try {
      if (!window.isSecureContext || !crypto.subtle)
        throw new Error('VidConfer benötigt HTTPS. Für lokale Tests ist localhost geeignet.');
      const keys = await createHostKeys();
      const result = await this.json(
        await fetch('/api/rooms', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ title, password, durationMinutes, hostPublic: keys.publicKey }),
        }),
      );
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
      try {
        const saved = JSON.parse(
          sessionStorage.getItem(`vidconfer-state:${this.invite.roomId}`) || 'null',
        );
        if (saved && Number.isSafeInteger(saved.version)) this.roomState = saved;
      } catch {
        /* A new host device starts from the server's version, without restoring admissions. */
      }
      if (isRoomState(this.state.room!.state)) this.applyState(this.state.room!.state!);
      else
        throw new Error(
          'Der aktuelle Gastgeberzustand konnte nicht wiederhergestellt werden. Bitte den neuesten Gastgeberlink verwenden.',
        );
    }
    this.state.locked = this.state.room!.locked;
    this.updateInviteLink();
    this.preparePreview();
  }
  private preparePreview() {
    this.state.stage = 'preview';
    if (!this.media) {
      this.media = new LocalMedia();
      this.media.onChange = () => {
        this.state.microphoneOn = this.media!.microphoneOn;
        this.state.cameraOn = this.media!.cameraOn;
        this.state.localStreams = [...this.media!.streams.values()];
        this.mesh?.syncLocal();
      };
      this.media.onCameraStatus = (status) => {
        this.state.camera = status;
      };
      this.state.localStreams = [...this.media.streams.values()];
    }
    void this.refreshDevices();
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
    this.state.background = color;
    try {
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
    const socket = new WebSocket(
      `${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/api/rooms/${this.invite.roomId}/socket`,
    );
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
        }),
      );
    };
    socket.onmessage = (event) => {
      if (typeof event.data !== 'string' || event.data.length > 180_000) return;
      this.messageQueue = this.messageQueue
        .then(async () => {
          const message = JSON.parse(event.data) as ServerMessage;
          await this.handle(message);
        })
        .catch(() => this.notify('Eine ungültige Verbindungsnachricht wurde verworfen.'));
    };
    socket.onclose = (event) => {
      if (this.socket !== socket) return;
      this.state.signalOnline = false;
      if (this.stopped) return;
      // 1008 is a final rejection. Any other code, including 1013 for a socket the server
      // still holds open from before a network drop, leads to another attempt.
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
  private async handle(message: ServerMessage) {
    if (!this.invite || !this.identity || this.stopped) return;
    if (message.type === 'hello') {
      this.state.signalOnline = true;
      this.reconnectAttempts = 0;
      this.state.hostOnline = this.state.host || !!message.hostPeer;
      for (const peer of message.peers) this.pendingPeers.set(peer.id, peer.certificate);
      if (!this.mesh) {
        this.mesh = new Mesh(
          this.invite,
          this.identity,
          this.media!,
          message.iceServers,
          (to, token) => this.send({ type: 'signal', to, token }),
        );
        this.mesh.onPeers = (peers) => {
          this.state.peers = peers;
          this.state.hostOnline = this.state.host || peers.some((p) => p.role === 'host');
        };
        this.mesh.onStats = (network) => {
          this.state.network = network;
        };
        this.mesh.onError = (text) => this.notify(text);
        this.mesh.onState = (state) => this.applyState(state);
        this.mesh.onControl = (token, secret) => {
          void this.acceptAdmin(token, secret).catch(() =>
            this.notify('Eine ungültige Gastgebernachricht wurde abgewiesen.'),
          );
        };
        this.mesh.onControlReady = (id) => {
          if (this.lastAdmin && Date.now() - this.lastAdmin.timestamp < 40_000)
            this.mesh?.sendControl(this.lastAdmin.token, this.lastAdmin.secret, id);
        };
      }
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
      if (request.peer !== message.from || this.roomState.revoked.includes(request.peer)) return;
      const certificate = await issueAdmission(
        this.invite,
        request,
        'guest',
        this.roomState,
        this.state.room!.expiresAt,
      );
      this.issued.set(request.peer, {
        certificate,
        admission: await verifyAdmission(certificate, this.invite.hostPublic, this.invite.roomId),
      });
      this.send({ type: 'certificate', to: request.peer, certificate });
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
      this.issued.set(message.from, {
        certificate,
        admission: await verifyAdmission(certificate, this.invite.hostPublic, this.invite.roomId),
      });
      this.send({ type: 'certificate', to: message.from, certificate });
    } else if (message.type === 'certificate') await this.installCertificate(message.certificate);
    else if (message.type === 'peer') {
      this.pendingPeers.set(message.id, message.certificate);
      if (this.state.authenticated) await this.addPendingPeers();
    } else if (message.type === 'signal') {
      if (this.state.authenticated)
        await this.mesh?.receive(message.from, message.certificate, message.token);
    } else if (message.type === 'host-available') {
      this.state.hostOnline = true;
      if (!this.state.authenticated) await this.requestAdmission();
      else await this.renew();
    } else if (message.type === 'left') {
      this.pendingPeers.delete(message.id);
      const peer = this.state.peers.find((p) => p.id === message.id);
      if (peer?.status !== 'connected' && peer?.status !== 'connecting')
        this.mesh?.remove(message.id);
      this.state.hostOnline =
        this.state.host || this.state.peers.some((p) => p.role === 'host' && p.id !== message.id);
    } else if (message.type === 'admin') await this.acceptAdmin(message.token);
    else if (message.type === 'ended') this.leave('Die Konferenz ist abgelaufen.');
    else if (message.type === 'error') {
      if (message.code === 'expired')
        this.leave('Diese Konferenz wurde beendet oder ist abgelaufen.');
      // The removed device does not receive the signed removal with the new access token.
      else if (message.code === 'removed') this.leave('Der Gastgeber hat deine Teilnahme beendet.');
      else {
        this.notify(message.message);
        if (!this.state.authenticated) this.state.error = message.message;
      }
    }
  }
  private async requestAdmission() {
    if (!this.invite || !this.identity || this.state.host) return;
    this.state.status = this.state.hostOnline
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
    this.send({ type: 'ready', certificate });
    await this.addPendingPeers();
  }
  private async addPendingPeers() {
    for (const [id, certificate] of this.pendingPeers) {
      this.pendingPeers.delete(id);
      if (this.roomState.revoked.includes(id)) continue;
      try {
        await this.mesh?.register(certificate);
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
    if (state.version < this.roomState.version) return false;
    if (
      this.roomState.revoked.some((id) => !state.revoked.includes(id)) ||
      (state.version === this.roomState.version &&
        (state.revoked.length !== this.roomState.revoked.length ||
          state.locked !== this.roomState.locked ||
          state.ended !== this.roomState.ended))
    )
      throw new Error(
        'Widersprüchlicher Konferenzzustand. Bitte den aktuellen Gastgeberlink verwenden.',
      );
    return true;
  }
  private applyState(state: RoomState) {
    if (!this.validateState(state)) return;
    this.roomState = { ...state, revoked: [...state.revoked] };
    this.state.locked = state.locked;
    this.mesh?.applyRevocations(state.revoked);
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
    const task = this.outgoingAdminQueue.then(() => this.sendAdmin(action, target));
    this.outgoingAdminQueue = task.catch(() =>
      this.notify('Die Gastgeberaktion konnte nicht abgeschlossen werden.'),
    );
    return task;
  }
  private async sendAdmin(action: AdminCommand['action'], target?: string) {
    if (!this.invite || !this.state.host || this.stopped) return;
    const command: AdminCommand = {
      ...this.roomState,
      revoked: [...this.roomState.revoked],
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
      command.accessToken = randomSecret();
      newSecret = randomSecret();
      command.secretHash = await secretHash(newSecret);
    }
    const token = await signAdmin(this.invite, command);
    // Exclude the removed endpoint before sharing updated invitation material.
    if (target) {
      this.mesh?.applyRevocations(command.revoked);
      this.issued.delete(target);
    }
    this.mesh?.sendControl(token, newSecret, undefined, target);
    this.send({ type: 'admin', token });
    await this.acceptAdmin(token, newSecret);
  }
  private acceptAdmin(token: string, secret?: string): Promise<void> {
    const task = this.adminQueue.then(() => this.processAdmin(token, secret));
    this.adminQueue = task.catch(() => {});
    return task;
  }
  private async processAdmin(token: string, secret?: string) {
    if (!this.invite) return;
    const command = await verifyAdmin(token, this.invite.hostPublic, this.invite.roomId);
    if (!this.validateState(command)) return;
    const fresh = command.version > this.roomState.version;
    let secretChanged = false;
    if (command.action === 'remove' && command.accessToken) {
      this.invite.accessToken = command.accessToken;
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
    this.certificate = undefined;
    this.pendingPeers.clear();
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
    this.roomState = { version: 0, locked: false, ended: false, revoked: [] };
    this.issued.clear();
    this.joined = false;
    this.state.host = false;
    this.state.password = '';
    this.state.room = undefined;
    this.state.error = '';
    this.state.stage = 'home';
    history.pushState(null, '', '/');
  }
  dispose() {
    this.stopConnection();
    clearTimeout(this.toastTimer);
  }
}
