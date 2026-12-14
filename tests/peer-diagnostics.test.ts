import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  classifyCandidate,
  cleanIceUrl,
  countCandidate,
  createPeerDiagnostics,
  environmentOf,
  formatReport,
  MAX_ERRORS,
  MAX_STATES,
  noteCandidateError,
  pairStats,
  pushState,
  scrub,
  signalKind,
  verdict,
  type Environment,
  type PeerDiagnostics,
} from '../apps/web/src/diagnostics/peer.ts';

const CHROME_WIN =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36';

function peer(overrides: Partial<PeerDiagnostics> = {}): PeerDiagnostics {
  return {
    ...createPeerDiagnostics('a1b2c3d4e5f6g7h8', 'guest'),
    status: 'connecting',
    age: 60,
    ...overrides,
  };
}
const withCandidates = (p: PeerDiagnostics, local: string[], remote: string[]) => {
  for (const c of local) countCandidate(p.local, classifyCandidate(c)!);
  for (const c of remote) countCandidate(p.remote, classifyCandidate(c)!);
  return p;
};
const HOST4 = 'candidate:1 1 udp 2122260223 192.168.1.20 54321 typ host generation 0';
const MDNS =
  'candidate:2 1 udp 2122260223 4f6a1e2b-1234-4abc-9def-0123456789ab.local 54322 typ host';
const SRFLX =
  'candidate:3 1 udp 1686052607 203.0.113.7 61000 typ srflx raddr 192.168.1.20 rport 54321';
const HOST6 = 'candidate:4 1 udp 2122262783 2001:db8::1234 54323 typ host';
const RELAY_TCP =
  'candidate:5 1 udp 41885439 198.51.100.9 50000 typ relay raddr 203.0.113.7 rport 61000';
const TCP = 'candidate:6 1 tcp 1518280447 192.168.1.20 9 typ host tcptype active';

test('signal kinds follow the signed payload', () => {
  assert.equal(signalKind({ description: { type: 'offer' } }), 'offer');
  assert.equal(signalKind({ description: { type: 'answer' } }), 'answer');
  assert.equal(signalKind({ candidate: { candidate: HOST4 } }), 'candidate');
  assert.equal(signalKind({ candidate: { candidate: '' } }), 'end-of-candidates');
  assert.equal(signalKind({}), 'other');
});

test('candidates are classified by type, family and protocol without their address', () => {
  assert.deepEqual(classifyCandidate(HOST4), { type: 'host', family: 'ipv4', protocol: 'udp' });
  assert.deepEqual(classifyCandidate(MDNS), { type: 'host', family: 'mdns', protocol: 'udp' });
  assert.deepEqual(classifyCandidate(`a=${SRFLX}`), {
    type: 'srflx',
    family: 'ipv4',
    protocol: 'udp',
  });
  assert.deepEqual(classifyCandidate(HOST6), { type: 'host', family: 'ipv6', protocol: 'udp' });
  assert.deepEqual(classifyCandidate(RELAY_TCP, 'tcp'), {
    type: 'relay',
    family: 'ipv4',
    protocol: 'udp',
    relayProtocol: 'tcp',
  });
  assert.equal(classifyCandidate(TCP)!.protocol, 'tcp');
  assert.equal(classifyCandidate('nonsense'), undefined);
  assert.equal(classifyCandidate(''), undefined);
});

test('state history and candidate errors stay small', () => {
  const p = peer();
  for (let i = 0; i < MAX_STATES + 20; i++) pushState(p, i / 3, 'ice', `s${i}`);
  assert.equal(p.states.length, MAX_STATES);
  assert.equal(p.current.ice, `s${MAX_STATES + 19}`);
  for (let i = 0; i < 3; i++)
    noteCandidateError(p, 1, 701, 'STUN binding request timed out.', 'stun:relay.example.de:3478');
  assert.equal(p.errors.length, 1);
  assert.equal(p.errors[0]!.count, 3);
  for (let i = 0; i < MAX_ERRORS + 5; i++) noteCandidateError(p, 2, 600 + i, 'x', 'turn:r:3478');
  assert.equal(p.errors.length, MAX_ERRORS);
});

test('ICE URLs keep scheme, host, port and transport only', () => {
  assert.equal(
    cleanIceUrl('turn:relay.example.de:3478?transport=udp'),
    'turn:relay.example.de:3478?transport=udp',
  );
  assert.equal(
    cleanIceUrl('turns:user:secret@relay.example.de:5349'),
    'turns:relay.example.de:5349',
  );
  assert.equal(cleanIceUrl('stun:203.0.113.5:3478'), 'stun:[IP]:3478');
  assert.equal(cleanIceUrl('stun:[2001:db8::5]:3478'), 'stun:[IP]:3478');
  assert.equal(cleanIceUrl('https://example.org'), '[ungültig]');
});

test('the verdict names where the connection failed', () => {
  assert.equal(verdict(peer({ status: 'connected', route: 'direct' })).code, 'direct');
  assert.equal(verdict(peer({ status: 'connected', route: 'relay' })).code, 'relay');
  assert.match(verdict(peer({ status: 'connected', route: 'relay' })).text, /Verbunden über Relay/);
  // Young peers are still being set up.
  assert.equal(verdict(peer({ age: 3 })).code, 'starting');
  const silent = verdict(peer());
  assert.equal(silent.code, 'no-signals');
  assert.match(silent.text, /^Keine Signale von diesem Teilnehmer angekommen/);
  assert.equal(
    verdict(
      peer({
        server: { toPeer: { forwarded: 4, dropped: 0 }, fromPeer: { forwarded: 3, dropped: 0 } },
      }),
    ).code,
    'lost',
  );
  assert.equal(verdict(peer({ rejected: 2 })).code, 'rejected');
  const talking = peer();
  talking.received.other = 1;
  talking.received.offer = 1;
  assert.equal(verdict(talking).code, 'no-candidates');
  assert.match(verdict(talking).text, /^Signale kommen an, aber keine Kandidaten/);
  const blocked = withCandidates(peer({ status: 'failed' }), [HOST4, SRFLX], [MDNS]);
  blocked.received.candidate = 1;
  assert.equal(verdict(blocked).code, 'blocked');
  assert.match(verdict(blocked).text, /^Kandidaten da, aber keine Verbindung – Firewall; TURN/);
  assert.equal(verdict(blocked, ['turn:relay.example.de:3478']).code, 'blocked-turn');
  countCandidate(blocked.local, classifyCandidate(RELAY_TCP, 'udp')!);
  assert.equal(verdict(blocked, ['turn:relay.example.de:3478']).code, 'blocked-relay');
  const lonely = peer({ status: 'failed' });
  lonely.received.offer = 1;
  lonely.current.gathering = 'complete';
  assert.equal(verdict(lonely).code, 'no-local-candidates');
});

test('selected pair, pair states and bytes come from getStats entries', () => {
  const stats = pairStats([
    {
      id: 'T',
      type: 'transport',
      selectedCandidatePairId: 'P1',
      bytesSent: 1000,
      bytesReceived: 2000,
    },
    {
      id: 'P1',
      type: 'candidate-pair',
      state: 'succeeded',
      localCandidateId: 'L',
      remoteCandidateId: 'R',
      currentRoundTripTime: 0.0234,
    },
    { id: 'P2', type: 'candidate-pair', state: 'failed' },
    { id: 'P3', type: 'candidate-pair', state: 'failed' },
    {
      id: 'L',
      type: 'local-candidate',
      candidateType: 'relay',
      address: '198.51.100.9',
      protocol: 'udp',
      relayProtocol: 'tls',
    },
    {
      id: 'R',
      type: 'remote-candidate',
      candidateType: 'srflx',
      address: '2001:db8::1',
      protocol: 'udp',
    },
  ]);
  assert.deepEqual(stats.pairs, { succeeded: 1, failed: 2 });
  assert.equal(stats.bytesSent, 1000);
  assert.equal(stats.bytesReceived, 2000);
  assert.deepEqual(stats.selected, {
    local: { type: 'relay', family: 'ipv4', protocol: 'udp', relayProtocol: 'tls' },
    remote: { type: 'srflx', family: 'ipv6', protocol: 'udp' },
    rttMs: 23,
  });
  assert.equal(pairStats([]).selected, undefined);
});

test('browser and OS families are read from the user agent', () => {
  assert.deepEqual(environmentOf(CHROME_WIN), { browser: 'Chrome 131', os: 'Windows' });
  assert.deepEqual(
    environmentOf(
      'Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:133.0) Gecko/20100101 Firefox/133.0',
    ),
    { browser: 'Firefox 133', os: 'macOS' },
  );
  assert.deepEqual(
    environmentOf(
      'Mozilla/5.0 (iPhone; CPU iPhone OS 18_1 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.1 Mobile/15E148 Safari/604.1',
    ),
    { browser: 'Safari 18.1', os: 'iOS' },
  );
  assert.equal(environmentOf(`${CHROME_WIN} Edg/131.0.0.0`).browser, 'Edge 131');
});

test('a report built from data with addresses, mDNS names and names leaks none of them', () => {
  const secrets = [
    '192.168.1.20',
    '203.0.113.7',
    '198.51.100.9',
    '2001:db8::1234',
    'fe80::1',
    '4f6a1e2b-1234-4abc-9def-0123456789ab.local',
    'Erika Mustermann',
    'geheim-token',
    'turnuser',
    'turnpass',
    'a1b2c3d4e5f6g7h8',
  ];
  const p = withCandidates(
    peer({ status: 'failed', role: 'host' }),
    [HOST4, MDNS, SRFLX, HOST6],
    [RELAY_TCP, TCP, MDNS],
  );
  // Data a careless caller might pass along: names and addresses in odd places.
  Object.assign(p, { name: 'Erika Mustermann', address: '192.168.1.20', sdp: 'v=0 geheim-token' });
  p.received.offer = 1;
  p.received.candidate = 3;
  p.sent.answer = 1;
  pushState(p, 1.25, 'ice', 'checking');
  pushState(p, 31, 'connection', 'failed');
  noteCandidateError(
    p,
    2,
    701,
    'STUN host lookup 192.168.1.20:54321 via fe80::1%eth0 and 4f6a1e2b-1234-4abc-9def-0123456789ab.local failed',
    'turn:turnuser@203.0.113.7:3478?transport=udp&secret=geheim-token',
  );
  p.stats = pairStats([
    { id: 'P', type: 'candidate-pair', state: 'failed', localCandidateId: 'L' },
    { id: 'L', type: 'local-candidate', candidateType: 'host', address: '192.168.1.20' },
  ]);
  const env: Environment = {
    time: new Date('2026-12-14T10:00:00.123Z'),
    userAgent: CHROME_WIN,
    version: '0.1.0',
    mediaMode: 'p2p',
    role: 'guest',
    iceServers: [
      { urls: 'stun:relay.example.de:3478' },
      {
        urls: ['turn:relay.example.de:3478?transport=udp', 'turns:198.51.100.9:5349'],
        username: 'turnuser',
        credential: 'turnpass',
      },
    ],
    signalOnline: true,
  };
  const text = formatReport(env, [p]);
  for (const secret of secrets) assert.ok(!text.includes(secret), `${secret} in\n${text}`);
  assert.ok(!/\b\d{1,3}(\.\d{1,3}){3}\b/.test(text), text);
  assert.ok(!/\.local\b/.test(text), text);
  assert.ok(!text.includes('#'), 'no URL fragment');
  // What it does contain.
  assert.match(text, /Teilnehmer a1b2c3 \(Gastgeber\)/);
  assert.match(text, /Browser: Chrome 131 · Windows/);
  assert.match(
    text,
    /ICE-Server: stun:relay\.example\.de:3478, turn:relay\.example\.de:3478\?transport=udp, turns:\[IP\]:5349/,
  );
  assert.match(text, /Signale empfangen: Angebot 1, Antwort 0, Kandidaten 3/);
  assert.match(text, /Kandidaten eigene: 4 · host 3, srflx 1 · ipv4 2, ipv6 1, mdns 1 · udp 4/);
  assert.match(text, /ICE-Fehler: 701 turn:\[IP\]:3478\?transport=udp 1×/);
  assert.match(text, /Zeit: 2026-12-14T10:00:00Z/);
  assert.equal(scrub('fe80::1%eth0 und ::1 bei 10.0.0.1'), '[IP] und [IP] bei [IP]');
});

test('the server mode report explains that the per-peer view applies to P2P only', () => {
  const text = formatReport(
    {
      time: new Date(0),
      userAgent: '',
      version: '',
      mediaMode: 'sfu',
      role: 'host',
      iceServers: [],
      signalOnline: true,
      sfuState: 'connected',
    },
    [],
  );
  assert.match(text, /Server-Verbindung: connected/);
  assert.match(text, /Servermodus/);
});
