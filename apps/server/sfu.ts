import WebSocket from 'ws';

// Connection to the SFU's control interface (native/sfu, `vidconfer-sfu`). It listens on
// loopback only and accepts exactly one authenticated control connection. When that
// connection ends, the SFU closes every session at once, so a revocation can never be
// missed: this side reconnects and the browsers join again.
export interface SfuEvent {
  type: 'answer' | 'offer' | 'layer' | 'connected' | 'closed';
  session: string;
  sdp?: string;
  publisher?: string;
  rid?: string;
  reason?: string;
}
export type SfuCommand =
  | { type: 'join'; session: string; room: string; peer: string; sdp: string; maxRoomSize: number }
  | { type: 'answer'; session: string; sdp: string }
  | { type: 'layer'; session: string; publisher: string; rid: 'l' | 'h' }
  | { type: 'leave'; session: string }
  | { type: 'kick'; room: string; peer: string }
  | { type: 'close-room'; room: string };

const EVENT_TYPES = ['answer', 'offer', 'layer', 'connected', 'closed'];

export class SfuControl {
  private socket?: WebSocket;
  private timer?: ReturnType<typeof setTimeout>;
  private attempts = 0;
  private stopped = false;
  onEvent?: (event: SfuEvent) => void;
  // The control connection ended; the SFU has closed every session.
  onDown?: () => void;
  constructor(
    private url: string,
    private secret: string,
  ) {
    if (!/^ws:\/\/(127\.\d+\.\d+\.\d+|\[::1\]|localhost)(:\d+)?\//.test(url))
      throw new Error('SFU_CONTROL_URL muss eine ws://-Adresse auf diesem Rechner sein.');
    if (!/^[\x21-\x7e]{32,}$/.test(secret))
      throw new Error('Das SFU-Steuergeheimnis braucht mindestens 32 Zeichen ohne Leerzeichen.');
  }
  get connected() {
    return this.socket?.readyState === WebSocket.OPEN;
  }
  start() {
    if (this.stopped || this.socket) return;
    const socket = new WebSocket(this.url, {
      headers: { Authorization: `Bearer ${this.secret}` },
      perMessageDeflate: false,
      maxPayload: 1 << 20,
      handshakeTimeout: 5000,
    });
    this.socket = socket;
    socket.on('open', () => {
      this.attempts = 0;
    });
    socket.on('message', (raw, binary) => {
      if (binary) return;
      let event: SfuEvent;
      try {
        event = JSON.parse(raw.toString());
      } catch {
        return;
      }
      if (
        !event ||
        typeof event.session !== 'string' ||
        !EVENT_TYPES.includes(event.type) ||
        (event.sdp !== undefined && typeof event.sdp !== 'string')
      )
        return;
      this.onEvent?.(event);
    });
    const down = () => {
      if (this.socket !== socket) return;
      this.socket = undefined;
      socket.removeAllListeners();
      socket.on('error', () => {});
      this.onDown?.();
      if (this.stopped) return;
      clearTimeout(this.timer);
      this.timer = setTimeout(() => this.start(), Math.min(5000, 250 * 2 ** this.attempts++));
      this.timer.unref?.();
    };
    socket.on('close', down);
    socket.on('error', () => {
      socket.terminate();
      down();
    });
  }
  send(command: SfuCommand): boolean {
    const socket = this.socket;
    if (!socket || socket.readyState !== WebSocket.OPEN) return false;
    socket.send(JSON.stringify(command));
    return true;
  }
  close() {
    this.stopped = true;
    clearTimeout(this.timer);
    const socket = this.socket;
    this.socket = undefined;
    socket?.removeAllListeners();
    socket?.on('error', () => {});
    socket?.terminate();
  }
}
