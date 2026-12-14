// ICE candidate parsing for the connection test (/test). Pure: no DOM, no network.
// Everything leaves this module anonymised: a candidate becomes its type, address family
// and protocol. Addresses, ports and mDNS names are read only to classify them and are
// never returned.

export type CandidateType = 'host' | 'srflx' | 'prflx' | 'relay' | 'unknown';
export type AddressFamily = 'ipv4' | 'ipv6' | 'mdns' | 'unknown';
export type CandidateProtocol = 'udp' | 'tcp' | 'unknown';
export type RelayProtocol = 'udp' | 'tcp' | 'tls';

export interface CandidateInfo {
  type: CandidateType;
  family: AddressFamily;
  protocol: CandidateProtocol;
  // Only for relay candidates: how the browser reaches the TURN server.
  relayProtocol?: RelayProtocol;
}

// The fields of RTCIceCandidate this module reads; plain objects work, too.
export interface CandidateLike {
  candidate?: string;
  type?: string | null;
  protocol?: string | null;
  address?: string | null;
  relayProtocol?: string | null;
}

const TYPES: readonly CandidateType[] = ['host', 'srflx', 'prflx', 'relay'];

export function addressFamily(address: string | null | undefined): AddressFamily {
  const a = (address || '').trim().replace(/^\[|\]$/g, '');
  if (!a) return 'unknown';
  if (/\.local\.?$/i.test(a)) return 'mdns';
  if (/^\d{1,3}(\.\d{1,3}){3}$/.test(a)) return 'ipv4';
  if (a.includes(':') && /^[0-9a-f:.%a-z]+$/i.test(a)) return 'ipv6';
  return 'unknown';
}

const typeOf = (value: string | null | undefined): CandidateType =>
  TYPES.find((t) => t === value?.toLowerCase()) || 'unknown';
const protocolOf = (value: string | null | undefined): CandidateProtocol => {
  const p = value?.toLowerCase();
  return p === 'udp' || p === 'tcp' ? p : 'unknown';
};
const relayProtocolOf = (value: string | null | undefined): RelayProtocol | undefined => {
  const p = value?.toLowerCase();
  return p === 'udp' || p === 'tcp' || p === 'tls' ? p : undefined;
};

// Parses an SDP candidate line ("candidate:… udp 2122260223 192.0.2.1 54321 typ host …",
// with or without "a=") or an RTCIceCandidate. Returns undefined for the empty
// end-of-candidates marker that Firefox sends and for anything that is not a candidate.
export function parseCandidate(input: string | CandidateLike | null | undefined) {
  if (!input) return undefined;
  const line = typeof input === 'string' ? input : input.candidate || '';
  const fields = line.trim().replace(/^a=/, '').split(/\s+/);
  let info: CandidateInfo | undefined;
  if (/^candidate:/i.test(fields[0] || '') && fields.length >= 8) {
    const typ = fields.indexOf('typ', 6);
    info = {
      type: typeOf(typ > 0 ? fields[typ + 1] : undefined),
      family: addressFamily(fields[4]),
      protocol: protocolOf(fields[2]),
    };
  } else if (typeof input !== 'string' && (input.type || input.address)) {
    info = {
      type: typeOf(input.type),
      family: addressFamily(input.address),
      protocol: protocolOf(input.protocol),
    };
  }
  if (!info) return undefined;
  if (typeof input !== 'string') {
    // Chromium fills in these fields even when the line is present; they are more precise.
    if (input.type && info.type === 'unknown') info.type = typeOf(input.type);
    if (input.protocol && info.protocol === 'unknown') info.protocol = protocolOf(input.protocol);
    const relay = relayProtocolOf(input.relayProtocol);
    if (relay && info.type === 'relay') info.relayProtocol = relay;
  }
  return info;
}

export interface CandidateCount extends CandidateInfo {
  count: number;
}

// Groups candidates by type, family, protocol (and relay protocol), in a fixed order so
// that reports from different runs look alike.
export function countCandidates(list: readonly CandidateInfo[]): CandidateCount[] {
  const groups = new Map<string, CandidateCount>();
  for (const c of list) {
    const key = [c.type, c.family, c.protocol, c.relayProtocol || ''].join('/');
    const group = groups.get(key);
    if (group) group.count++;
    else groups.set(key, { ...c, count: 1 });
  }
  const order = (c: CandidateInfo) =>
    [
      [...TYPES, 'unknown'].indexOf(c.type),
      ['ipv4', 'ipv6', 'mdns', 'unknown'].indexOf(c.family),
      ['udp', 'tcp', 'unknown'].indexOf(c.protocol),
    ].reduce((sum, n) => sum * 10 + n, 0);
  return [...groups.values()].sort((a, b) => order(a) - order(b));
}

// What the gathered candidates say about the local network.
export interface CandidateSummary {
  host: number;
  mdns: number;
  srflxIpv4: number;
  srflxIpv6: number;
  relay: number;
  udp: number;
  tcp: number;
}
export function summarizeCandidates(list: readonly CandidateInfo[]): CandidateSummary {
  const n = (f: (c: CandidateInfo) => boolean) => list.filter(f).length;
  return {
    host: n((c) => c.type === 'host'),
    mdns: n((c) => c.type === 'host' && c.family === 'mdns'),
    srflxIpv4: n((c) => c.type === 'srflx' && c.family === 'ipv4'),
    srflxIpv6: n((c) => c.type === 'srflx' && c.family === 'ipv6'),
    relay: n((c) => c.type === 'relay'),
    udp: n((c) => c.protocol === 'udp'),
    tcp: n((c) => c.protocol === 'tcp'),
  };
}

export type TurnTransport = 'udp' | 'tcp' | 'tls';
export interface TurnUrl {
  url: string;
  transport: TurnTransport;
  port: number;
}
// Reads transport and port from a TURN URL (RFC 7065). Only the forms the server accepts
// for TURN_URLS: turn:/turns: host[:port] [?transport=udp|tcp]. "turn:" without a transport
// means UDP, as browsers use it; "turns:" is TURN over TLS.
export function parseTurnUrl(url: unknown): TurnUrl | undefined {
  if (typeof url !== 'string') return undefined;
  const m =
    /^(turns?):(\[[0-9a-f:.]+\]|[^\s?:[\]]+)(?::(\d{1,5}))?(?:\?transport=(udp|tcp))?$/i.exec(url);
  if (!m) return undefined;
  const secure = m[1]!.toLowerCase() === 'turns';
  const port = m[3] ? Number(m[3]) : secure ? 5349 : 3478;
  if (port < 1 || port > 65535) return undefined;
  const transport: TurnTransport = secure ? 'tls' : m[4]?.toLowerCase() === 'tcp' ? 'tcp' : 'udp';
  return { url, transport, port };
}
