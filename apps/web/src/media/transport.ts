import type { Admission } from '../../../../packages/protocol/index.ts';
import type { ChatSender, NetworkStats, PeerView } from './mesh.ts';
import type { PeerDiagnostics } from '../diagnostics/peer.ts';

// What the conference needs from a media transport. Two implementations exist side by
// side: the P2P mesh (mesh.ts, direct DTLS-SRTP connections and data channels) and the
// server mode (sfu.ts, one connection to the SFU, SFrame end-to-end encryption, messages
// end-to-end encrypted over the signaling server). The room's host-signed state decides.
export interface Transport {
  readonly kind: 'p2p' | 'sfu';
  revoked: Set<string>;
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
  // A participant's certificate; in the server mode also its signed key for media keys.
  register(certificate: string, e2ee?: string): Promise<unknown>;
  remove(id: string): void;
  applyRevocations(revoked: string[]): void;
  syncLocal(): void;
  refreshQuality(): void;
  sendControl(token: string, secret?: string, only?: string, except?: string): void;
  reachable(): number;
  openPeers(): ChatSender[];
  session(id: string): string | undefined;
  sendTo(id: string, message: object): boolean;
  broadcast(message: object, except?: string): number;
  retry(): void;
  announceDeparture(): boolean;
  dispose(): void;
  // P2P only: the connection diagnosis of one or all peers (see diagnostics/peer.ts).
  diagnose?(id?: string): Promise<PeerDiagnostics[]>;
}
