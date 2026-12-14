// Connection diagnosis of one P2P peer: plain data the mesh collects while a call runs,
// a verdict in plain German and the text a participant copies and sends to the
// organiser. Pure logic without DOM or WebRTC access, so it can be tested in Node.
//
// Privacy: the collected data holds counters, enum values, times and the operator's
// STUN/TURN URLs only. Addresses, mDNS names, SDP and display names are never stored
// here; free text from the browser (ICE error texts) is scrubbed before it is kept.

export const SIGNAL_KINDS = ['offer', 'answer', 'candidate', 'end-of-candidates', 'other'] as const;
export type SignalKind = (typeof SIGNAL_KINDS)[number];
export type SignalCounts = Record<SignalKind, number>;

export const CANDIDATE_TYPES = ['host', 'srflx', 'prflx', 'relay', 'unknown'] as const;
export const CANDIDATE_FAMILIES = ['ipv4', 'ipv6', 'mdns', 'unknown'] as const;
export const CANDIDATE_PROTOCOLS = ['udp', 'tcp', 'unknown'] as const;
export type CandidateType = (typeof CANDIDATE_TYPES)[number];
export type CandidateFamily = (typeof CANDIDATE_FAMILIES)[number];
export type CandidateProtocol = (typeof CANDIDATE_PROTOCOLS)[number];
// How a relay candidate reaches the TURN server (udp, tcp or tls).
export type RelayProtocol = 'udp' | 'tcp' | 'tls' | 'unknown';

export interface CandidateInfo {
  type: CandidateType;
  family: CandidateFamily;
  protocol: CandidateProtocol;
  relayProtocol?: RelayProtocol;
}
export interface CandidateCounts {
  total: number;
  type: Record<CandidateType, number>;
  family: Record<CandidateFamily, number>;
  protocol: Record<CandidateProtocol, number>;
  relayProtocol: Record<RelayProtocol, number>;
}
export type StateKind = 'gathering' | 'ice' | 'connection' | 'signaling';
export interface StateChange {
  /** Seconds since this peer's diagnosis started. */
  t: number;
  kind: StateKind;
  state: string;
}
export interface CandidateError {
  code: number;
  text: string;
  /** STUN/TURN server as scheme:host:port, without query, user or credentials. */
  server: string;
  count: number;
  /** Seconds since start of the first occurrence. */
  t: number;
}
export interface PairStats {
  selected?: {
    local: CandidateInfo;
    remote: CandidateInfo;
    rttMs?: number;
  };
  /** Candidate pairs by state (succeeded, failed, in-progress, waiting, frozen). */
  pairs: Record<string, number>;
  bytesSent: number;
  bytesReceived: number;
}
export interface ServerCounts {
  toPeer: { forwarded: number; dropped: number };
  fromPeer: { forwarded: number; dropped: number };
}
export interface PeerDiagnostics {
  id: string;
  role: 'host' | 'guest';
  status: 'authenticating' | 'connecting' | 'connected' | 'disconnected' | 'failed';
  route?: 'direct' | 'relay' | 'sfu';
  /** Seconds since the peer was first seen. */
  age: number;
  sent: SignalCounts;
  received: SignalCounts;
  /** Signals that arrived but failed signature, order or authentication checks. */
  rejected: number;
  local: CandidateCounts;
  remote: CandidateCounts;
  /** Remote candidates the browser did not accept or that belonged to an old ICE round. */
  remoteDiscarded: number;
  states: StateChange[];
  current: Partial<Record<StateKind, string>>;
  errors: CandidateError[];
  iceRestarts: number;
  /** New connections after a failure ("Verbindungen erneut versuchen"). */
  resets: number;
  stats?: PairStats;
  /** Server-side signal counts; 'unavailable' on servers without diagnostics. */
  server?: ServerCounts | 'unavailable' | 'pending';
}
export interface Environment {
  time: Date;
  userAgent: string;
  version: string;
  mediaMode: 'p2p' | 'sfu';
  role: 'host' | 'guest';
  iceServers: RTCIceServer[];
  signalOnline: boolean;
  /** Server mode: the state of the connection to the SFU. */
  sfuState?: string;
}

export const MAX_STATES = 50;
export const MAX_ERRORS = 20;

const zero = <K extends string>(keys: readonly K[]) =>
  Object.fromEntries(keys.map((k) => [k, 0])) as Record<K, number>;
export const emptySignals = (): SignalCounts => zero(SIGNAL_KINDS);
export const emptyCandidates = (): CandidateCounts => ({
  total: 0,
  type: zero(CANDIDATE_TYPES),
  family: zero(CANDIDATE_FAMILIES),
  protocol: zero(CANDIDATE_PROTOCOLS),
  relayProtocol: zero(['udp', 'tcp', 'tls', 'unknown'] as const),
});
export function createPeerDiagnostics(
  id: string,
  role: 'host' | 'guest',
): Omit<PeerDiagnostics, 'age' | 'status'> {
  return {
    id,
    role,
    sent: emptySignals(),
    received: emptySignals(),
    rejected: 0,
    local: emptyCandidates(),
    remote: emptyCandidates(),
    remoteDiscarded: 0,
    states: [],
    current: {},
    errors: [],
    iceRestarts: 0,
    resets: 0,
  };
}

// The kind of a signed signal, from its payload.
export function signalKind(payload: {
  description?: { type?: string } | null;
  candidate?: { candidate?: string } | null;
}): SignalKind {
  if (payload.description?.type === 'offer') return 'offer';
  if (payload.description?.type === 'answer') return 'answer';
  if (payload.candidate) return payload.candidate.candidate ? 'candidate' : 'end-of-candidates';
  return 'other';
}

const IPV4 = /^\d{1,3}(\.\d{1,3}){3}$/;
function familyOf(address: string | undefined): CandidateFamily {
  if (!address) return 'unknown';
  if (/\.local\.?$/i.test(address)) return 'mdns';
  if (IPV4.test(address)) return 'ipv4';
  if (address.includes(':')) return 'ipv6';
  return 'unknown';
}
const pick = <T extends string>(value: unknown, allowed: readonly T[]): T =>
  allowed.includes(String(value).toLowerCase() as T)
    ? (String(value).toLowerCase() as T)
    : ('unknown' as T);

// Classifies an ICE candidate line ("candidate:… 1 udp 2122260223 <address> 54321 typ host …").
// Only type, family and protocol are returned, never the address itself.
export function classifyCandidate(
  line: string,
  relayProtocol?: string | null,
): CandidateInfo | undefined {
  const parts = line.replace(/^a=/, '').trim().split(/\s+/);
  if (parts.length < 8 || !/^candidate:/i.test(parts[0]!)) return undefined;
  const typ = parts.indexOf('typ');
  const type = pick(typ > 0 ? parts[typ + 1] : undefined, CANDIDATE_TYPES);
  const info: CandidateInfo = {
    type,
    family: familyOf(parts[4]),
    protocol: pick(parts[2], CANDIDATE_PROTOCOLS),
  };
  if (type === 'relay')
    info.relayProtocol = pick(relayProtocol, ['udp', 'tcp', 'tls', 'unknown'] as const);
  return info;
}
export function countCandidate(counts: CandidateCounts, info: CandidateInfo) {
  counts.total++;
  counts.type[info.type]++;
  counts.family[info.family]++;
  counts.protocol[info.protocol]++;
  if (info.relayProtocol) counts.relayProtocol[info.relayProtocol]++;
}
export function pushState(
  record: Pick<PeerDiagnostics, 'states' | 'current'>,
  t: number,
  kind: StateKind,
  state: string,
) {
  record.current[kind] = state;
  record.states.push({ t: Math.round(t * 10) / 10, kind, state });
  if (record.states.length > MAX_STATES) record.states.splice(0, record.states.length - MAX_STATES);
}

// Removes anything that looks like an address from browser-provided text.
export function scrub(text: string): string {
  return (
    text
      .replace(/\b[\w-]+(\.[\w-]+)*\.local\b\.?/gi, '[mDNS]')
      .replace(/\b\d{1,3}(\.\d{1,3}){3}\b/g, '[IP]')
      // IPv6, also compressed ("fe80::1") and with a zone ("%eth0").
      .replace(/(?:[0-9a-f]{0,4}:){2,7}[0-9a-f]{0,4}(?:%[\w.-]+)?/gi, (m) =>
        /[0-9a-f]/i.test(m) ? '[IP]' : m,
      )
      .replace(/[\u0000-\u001f\u007f]/g, ' ')
      .slice(0, 120)
  );
}
// "turn:relay.example.de:3478?transport=udp" → scheme, host and port, plus the transport.
// User parts and credentials never appear; a literal IP address is masked.
export function cleanIceUrl(url: string): string {
  const match = /^(stuns?|turns?):(?:[^@]*@)?(\[[^\]]+\]|[^:?\s]+)(?::(\d+))?(?:\?(.*))?$/i.exec(
    url.trim(),
  );
  if (!match) return '[ungültig]';
  const [, scheme, host, port, query] = match;
  const shownHost = familyOf(host!.replace(/[[\]]/g, '')) === 'unknown' ? host : '[IP]';
  const transport = /(?:^|&)transport=(udp|tcp)\b/i.exec(query || '')?.[1];
  return `${scheme!.toLowerCase()}:${shownHost}${port ? `:${port}` : ''}${transport ? `?transport=${transport.toLowerCase()}` : ''}`;
}
export function iceServerUrls(servers: RTCIceServer[]): string[] {
  return servers.flatMap((s) => [s.urls].flat().map((u) => cleanIceUrl(String(u))));
}
export function noteCandidateError(
  record: Pick<PeerDiagnostics, 'errors'>,
  t: number,
  code: number,
  text: string,
  url: string,
) {
  const server = url ? cleanIceUrl(url) : '-';
  const existing = record.errors.find((e) => e.code === code && e.server === server);
  if (existing) existing.count++;
  else if (record.errors.length < MAX_ERRORS)
    record.errors.push({ code, text: scrub(text || ''), server, count: 1, t: Math.round(t) });
}

// Reads the selected pair, pair states and bytes from getStats entries.
export function pairStats(entries: Iterable<Record<string, any>>): PairStats {
  const all = [...entries];
  const byId = new Map(all.map((s) => [s.id as string, s]));
  const result: PairStats = { pairs: {}, bytesSent: 0, bytesReceived: 0 };
  let pair: Record<string, any> | undefined;
  for (const s of all) {
    if (s.type === 'transport') {
      if (s.selectedCandidatePairId) pair = byId.get(s.selectedCandidatePairId) || pair;
      result.bytesSent += s.bytesSent || 0;
      result.bytesReceived += s.bytesReceived || 0;
    }
    if (s.type === 'candidate-pair') {
      const state = String(s.state || 'unknown');
      result.pairs[state] = (result.pairs[state] || 0) + 1;
    }
  }
  if (!result.bytesSent && !result.bytesReceived)
    for (const s of all)
      if (s.type === 'candidate-pair') {
        result.bytesSent += s.bytesSent || 0;
        result.bytesReceived += s.bytesReceived || 0;
      }
  if (!pair)
    pair = all.find(
      (s) =>
        s.type === 'candidate-pair' && (s.selected || (s.nominated && s.state === 'succeeded')),
    );
  if (pair) {
    const info = (c: Record<string, any> | undefined): CandidateInfo => {
      const type = pick(c?.candidateType, CANDIDATE_TYPES);
      const result: CandidateInfo = {
        type,
        family: familyOf(c?.address ?? c?.ip),
        protocol: pick(c?.protocol, CANDIDATE_PROTOCOLS),
      };
      if (type === 'relay')
        result.relayProtocol = pick(c?.relayProtocol, ['udp', 'tcp', 'tls', 'unknown'] as const);
      return result;
    };
    result.selected = {
      local: info(byId.get(pair.localCandidateId)),
      remote: info(byId.get(pair.remoteCandidateId)),
      ...(typeof pair.currentRoundTripTime === 'number'
        ? { rttMs: Math.round(pair.currentRoundTripTime * 1000) }
        : {}),
    };
  }
  return result;
}

const sum = (counts: SignalCounts) => SIGNAL_KINDS.reduce((n, k) => n + counts[k], 0);
export type VerdictLevel = 'ok' | 'info' | 'warning' | 'error';
export interface Verdict {
  level: VerdictLevel;
  /** Short identifier, stable for tests and the copied text. */
  code: string;
  text: string;
}
// A peer younger than this is still allowed to be connecting.
const SETTLING_SECONDS = 15;

export function verdict(peer: PeerDiagnostics, iceServers: string[] = []): Verdict {
  const hasTurn = iceServers.some((u) => /^turns?:/.test(u));
  const relay = peer.route === 'relay' || peer.stats?.selected?.local.type === 'relay';
  if (peer.status === 'connected')
    return relay
      ? { level: 'ok', code: 'relay', text: 'Verbunden über Relay (TURN-Server des Betreibers)' }
      : { level: 'ok', code: 'direct', text: 'Direkt verbunden' };
  const settling = peer.age < SETTLING_SECONDS && peer.status !== 'failed';
  const received = sum(peer.received);
  const server = typeof peer.server === 'object' ? peer.server : undefined;
  if (received === 0) {
    if (settling)
      return { level: 'info', code: 'starting', text: 'Verbindung wird gerade aufgebaut …' };
    if (peer.rejected)
      return {
        level: 'error',
        code: 'rejected',
        text: 'Signale dieses Teilnehmers kommen an, werden aber abgewiesen – veraltete Seite oder abgelaufene Teilnahme; neu laden hilft',
      };
    if (server && server.fromPeer.forwarded > 0)
      return {
        level: 'error',
        code: 'lost',
        text: 'Der Server hat Signale dieses Teilnehmers weitergeleitet, hier ist aber keines angekommen – neu laden hilft meist',
      };
    return {
      level: 'error',
      code: 'no-signals',
      text: 'Keine Signale von diesem Teilnehmer angekommen – sein Browser sendet nichts oder der Server erreicht ihn nicht',
    };
  }
  if (peer.local.total === 0 && peer.current.gathering === 'complete' && !settling)
    return {
      level: 'error',
      code: 'no-local-candidates',
      text: 'Dein Browser hat keine Kandidaten gefunden – WebRTC/UDP ist bei dir gesperrt',
    };
  if (peer.remote.total === 0) {
    if (settling)
      return { level: 'info', code: 'starting', text: 'Verbindung wird gerade aufgebaut …' };
    const described = peer.received.offer + peer.received.answer > 0;
    return {
      level: 'error',
      code: 'no-candidates',
      text: `Signale kommen an, aber keine Kandidaten – WebRTC/UDP beim anderen gesperrt${
        described ? '' : ' (keine Antwort auf das Verbindungsangebot)'
      }`,
    };
  }
  if (settling || (peer.status === 'connecting' && peer.current.ice === 'checking'))
    return { level: 'info', code: 'checking', text: 'Kandidaten da, Verbindung wird geprüft …' };
  if (peer.local.type.relay > 0 || peer.remote.type.relay > 0)
    return {
      level: 'error',
      code: 'blocked-relay',
      text: 'Kandidaten da, aber keine Verbindung, auch nicht über das Relay – eine Firewall sperrt auch den TURN-Server',
    };
  if (hasTurn)
    return {
      level: 'error',
      code: 'blocked-turn',
      text: 'Kandidaten da, aber keine Verbindung – Firewall; TURN müsste helfen, ist aber von keiner Seite erreichbar',
    };
  return {
    level: 'error',
    code: 'blocked',
    text: 'Kandidaten da, aber keine Verbindung – Firewall; TURN müsste helfen, ist auf diesem Server aber nicht eingerichtet',
  };
}

// Browser family, major version and OS family from a user agent, nothing more.
export function environmentOf(userAgent: string): { browser: string; os: string } {
  const ua = userAgent || '';
  const version = (pattern: RegExp) => pattern.exec(ua)?.[1] ?? '?';
  const browser = /Edg(?:A|iOS)?\//.test(ua)
    ? `Edge ${version(/Edg(?:A|iOS)?\/(\d+)/)}`
    : /OPR\//.test(ua)
      ? `Opera ${version(/OPR\/(\d+)/)}`
      : /SamsungBrowser\//.test(ua)
        ? `Samsung Internet ${version(/SamsungBrowser\/(\d+)/)}`
        : /Firefox\/|FxiOS\//.test(ua)
          ? `Firefox ${version(/(?:Firefox|FxiOS)\/(\d+)/)}`
          : /Chrome\/|CriOS\//.test(ua)
            ? `Chrome ${version(/(?:Chrome|CriOS)\/(\d+)/)}`
            : /Safari\//.test(ua)
              ? `Safari ${version(/Version\/(\d+(?:\.\d+)?)/)}`
              : 'Unbekannt';
  const os = /Windows/.test(ua)
    ? 'Windows'
    : /iPhone|iPad|iPod/.test(ua)
      ? 'iOS'
      : /Android/.test(ua)
        ? 'Android'
        : /CrOS/.test(ua)
          ? 'ChromeOS'
          : /Mac OS X|Macintosh/.test(ua)
            ? 'macOS'
            : /Linux/.test(ua)
              ? 'Linux'
              : 'Unbekannt';
  return { browser, os };
}

const STATUS_TEXT: Record<PeerDiagnostics['status'], string> = {
  authenticating: 'wird geprüft',
  connecting: 'verbindet',
  connected: 'verbunden',
  disconnected: 'unterbrochen',
  failed: 'fehlgeschlagen',
};
const SIGNAL_TEXT: Record<SignalKind, string> = {
  offer: 'Angebot',
  answer: 'Antwort',
  candidate: 'Kandidaten',
  'end-of-candidates': 'Kandidatenende',
  other: 'Sonstige',
};
export const shortId = (id: string) => id.replace(/[^\w-]/g, '').slice(0, 6);
export function signalLine(counts: SignalCounts) {
  return SIGNAL_KINDS.map((k) => `${SIGNAL_TEXT[k]} ${counts[k]}`).join(', ');
}
const nonzero = (record: Record<string, number>) =>
  Object.entries(record)
    .filter(([, n]) => n > 0)
    .map(([k, n]) => `${k} ${n}`)
    .join(', ');
export function candidateLine(counts: CandidateCounts) {
  if (!counts.total) return 'keine';
  const relay = nonzero(counts.relayProtocol);
  return [
    `${counts.total}`,
    nonzero(counts.type),
    nonzero(counts.family),
    nonzero(counts.protocol),
    relay ? `Relay über ${relay}` : '',
  ]
    .filter(Boolean)
    .join(' · ');
}
export function candidateText(c: CandidateInfo) {
  return [c.type, c.family, c.protocol, c.relayProtocol ? `Relay ${c.relayProtocol}` : '']
    .filter(Boolean)
    .join('/');
}
export function serverLine(server: PeerDiagnostics['server']) {
  if (server === 'unavailable' || server === undefined) return 'Serverzählung nicht verfügbar';
  if (server === 'pending') return 'wird abgefragt …';
  return `an ihn weitergeleitet ${server.toPeer.forwarded}, verworfen ${server.toPeer.dropped}; von ihm weitergeleitet ${server.fromPeer.forwarded}, verworfen ${server.fromPeer.dropped}`;
}
const STATE_SHORT: Record<StateKind, string> = {
  gathering: 'Sammeln',
  ice: 'ICE',
  connection: 'Verbindung',
  signaling: 'Aushandlung',
};
export function stateLine(states: StateChange[]) {
  return states.map((s) => `${s.t.toFixed(1)}s ${STATE_SHORT[s.kind]} ${s.state}`).join('; ');
}

// The text for one peer. Only the short id, never a name.
export function formatPeer(peer: PeerDiagnostics, iceServers: string[] = []): string {
  const v = verdict(peer, iceServers);
  const lines = [
    `Teilnehmer ${shortId(peer.id)} (${peer.role === 'host' ? 'Gastgeber' : 'Gast'})`,
    `  Befund: ${v.text}`,
    `  Status: ${STATUS_TEXT[peer.status]}${peer.route ? ` (${peer.route})` : ''}, seit ${Math.round(peer.age)} s`,
    `  Signale gesendet: ${signalLine(peer.sent)}`,
    `  Signale empfangen: ${signalLine(peer.received)}; abgewiesen ${peer.rejected}`,
    `  Server: ${serverLine(peer.server)}`,
    `  Kandidaten eigene: ${candidateLine(peer.local)}`,
    `  Kandidaten Gegenstelle: ${candidateLine(peer.remote)}; verworfen ${peer.remoteDiscarded}`,
    `  Aktuell: ${(['signaling', 'gathering', 'ice', 'connection'] as const)
      .map((k) => `${STATE_SHORT[k]} ${peer.current[k] ?? '-'}`)
      .join(', ')}`,
    `  Neustarts: ICE ${peer.iceRestarts}, Verbindung ${peer.resets}`,
  ];
  if (peer.stats) {
    const s = peer.stats;
    lines.push(
      `  Gewähltes Paar: ${
        s.selected
          ? `${candidateText(s.selected.local)} ↔ ${candidateText(s.selected.remote)}${s.selected.rttMs !== undefined ? `, RTT ${s.selected.rttMs} ms` : ''}`
          : 'keines'
      }`,
      `  Kandidatenpaare: ${nonzero(s.pairs) || 'keine'}`,
      `  Bytes: gesendet ${s.bytesSent}, empfangen ${s.bytesReceived}`,
    );
  }
  for (const e of peer.errors)
    lines.push(`  ICE-Fehler: ${e.code} ${e.server} ${e.count}× ab ${e.t}s „${scrub(e.text)}“`);
  if (peer.states.length) lines.push(`  Verlauf: ${stateLine(peer.states)}`);
  return lines.join('\n');
}

export function formatEnvironment(env: Environment): string[] {
  const { browser, os } = environmentOf(env.userAgent);
  const urls = iceServerUrls(env.iceServers);
  return [
    'VidConfer-Verbindungsdiagnose',
    `Zeit: ${env.time.toISOString().replace(/\.\d+Z$/, 'Z')}`,
    `Browser: ${browser} · ${os}`,
    `VidConfer: ${scrub(env.version || 'unbekannt').slice(0, 20)}`,
    `Übertragung: ${env.mediaMode === 'sfu' ? 'über den Server (SFU)' : 'direkt (P2P)'}`,
    `Rolle: ${env.role === 'host' ? 'Gastgeber' : 'Gast'}`,
    `ICE-Server: ${urls.length ? urls.join(', ') : 'keine'}`,
    `Vermittlung: ${env.signalOnline ? 'verbunden' : 'unterbrochen'}`,
    ...(env.mediaMode === 'sfu' ? [`Server-Verbindung: ${env.sfuState || 'unbekannt'}`] : []),
  ];
}

// The whole report: own environment, then every given peer.
export function formatReport(env: Environment, peers: PeerDiagnostics[]): string {
  const urls = iceServerUrls(env.iceServers);
  const head = formatEnvironment(env);
  const body =
    env.mediaMode === 'sfu'
      ? [
          'Im Servermodus gibt es keine direkten Verbindungen; maßgeblich ist die Server-Verbindung oben.',
        ]
      : peers.length
        ? peers.map((p) => formatPeer(p, urls))
        : ['Keine anderen Teilnehmer.'];
  return [...head, '', ...body.join('\n\n').split('\n')].join('\n') + '\n';
}
