import { test } from 'node:test';
import assert from 'node:assert/strict';
import { parseCandidate, parseTurnUrl } from '../apps/web/src/diagnostics/candidates.ts';
import {
  assessMedia,
  assessStun,
  assessSupport,
  assessTurn,
  verdict,
  type Results,
  type ServerResult,
  type TurnProbeResult,
} from '../apps/web/src/diagnostics/assess.ts';
import {
  buildReport,
  describeBrowser,
  formatTime,
  safeVersion,
} from '../apps/web/src/diagnostics/report.ts';

const UA = {
  chrome:
    'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/158.0.8127.18 Safari/537.36',
  edge: 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.2903.70',
  firefox: 'Mozilla/5.0 (X11; Linux x86_64; rv:161.0) Gecko/20100101 Firefox/161.0',
  safari:
    'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Safari/605.1.15',
  ios: 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_2 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.2 Mobile/15E148 Safari/604.1',
  android:
    'Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36',
  samsung:
    'Mozilla/5.0 (Linux; Android 14; SM-S918B) AppleWebKit/537.36 (KHTML, like Gecko) SamsungBrowser/26.0 Chrome/122.0.0.0 Mobile Safari/537.36',
  chromeos:
    'Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36',
};

test('browser family, major version and OS family come from the user agent', () => {
  assert.deepEqual(describeBrowser(UA.chrome), { family: 'Chrome', version: '158', os: 'Windows' });
  assert.deepEqual(describeBrowser(UA.edge), { family: 'Edge', version: '131', os: 'Windows' });
  assert.deepEqual(describeBrowser(UA.firefox), { family: 'Firefox', version: '161', os: 'Linux' });
  assert.deepEqual(describeBrowser(UA.safari), { family: 'Safari', version: '18', os: 'macOS' });
  assert.deepEqual(describeBrowser(UA.ios), { family: 'Safari', version: '18', os: 'iOS/iPadOS' });
  assert.deepEqual(describeBrowser(UA.android), {
    family: 'Chrome',
    version: '131',
    os: 'Android',
  });
  assert.equal(describeBrowser(UA.samsung).family, 'Samsung Internet');
  assert.equal(describeBrowser(UA.chromeos).os, 'ChromeOS');
  assert.equal(describeBrowser(UA.chrome.replace('Chrome/', 'HeadlessChrome/')).family, 'Chrome');
  assert.deepEqual(describeBrowser(''), { family: 'Unbekannt', version: '', os: 'Unbekannt' });
});

test('helpers: version and time', () => {
  assert.equal(safeVersion('0.1.0'), '0.1.0');
  assert.equal(safeVersion('<script>'), 'unbekannt');
  assert.equal(safeVersion(undefined), 'unbekannt');
  assert.match(
    formatTime(new Date(2026, 11, 14, 9, 5)),
    /^14\.12\.2026, 09:05 \(UTC[+-]\d\d:\d\d\)$/,
  );
});

const support = {
  peerConnection: true,
  getUserMedia: true,
  webCrypto: true,
  encodedTransform: 'script' as const,
  secureContext: true,
  iceErrorEvent: true,
};
const turnUrls = [
  'turn:video.example.de:3478?transport=udp',
  'turn:video.example.de:3478?transport=tcp',
].map((u) => parseTurnUrl(u)!);
const server: ServerResult = {
  reachable: true,
  version: '0.1.0',
  stunServers: 1,
  turn: turnUrls,
  serverMode: false,
};
const lines = (...l: string[]) => l.map((x) => parseCandidate(x)!);
const mdnsHost =
  'candidate:1 1 udp 2122262783 0b1c2d3e-aaaa-bbbb-cccc-0123456789ab.local 50123 typ host';
const srflx = 'candidate:2 1 udp 1686052607 203.0.113.77 61000 typ srflx raddr 0.0.0.0 rport 0';
const probe = (
  transport: 'udp' | 'tcp' | 'tls',
  outcome: TurnProbeResult['outcome'],
  codes: number[] = [],
): TurnProbeResult => ({
  transport,
  port: transport === 'tls' ? 5349 : 3478,
  outcome,
  codes,
  timedOut: outcome === 'unreachable' && !codes.length,
});
const base: Results = {
  support,
  server,
  stun: { candidates: lines(mdnsHost, srflx), timedOut: false },
  turn: [probe('udp', 'reachable', [401]), probe('tcp', 'reachable', [401])],
  loopback: { ok: true, ms: 120 },
};

test('the summary names the way a conference can take', () => {
  assert.equal(verdict({ support }).status, 'running');
  assert.equal(verdict({ ...base, turn: 'running' }).title, 'Test läuft …');
  const direct = verdict(base);
  assert.equal(direct.status, 'ok');
  assert.equal(direct.title, 'Direktverbindungen sind wahrscheinlich möglich');
  assert.match(direct.advice[0]!, /Relay ein/);

  const noSrflx: Results = { ...base, stun: { candidates: lines(mdnsHost), timedOut: true } };
  assert.equal(verdict(noSrflx).title, 'Wahrscheinlich nur über das Relay (UDP) möglich');
  const tcpOnly = verdict({
    ...noSrflx,
    turn: [probe('udp', 'unreachable', [701]), probe('tcp', 'reachable', [401])],
  });
  assert.equal(tcpOnly.status, 'warn');
  assert.equal(tcpOnly.title, 'Nur über das Relay (TCP) möglich');
  const none = verdict({
    ...noSrflx,
    turn: [probe('udp', 'unreachable', [701]), probe('tcp', 'unreachable')],
  });
  assert.equal(none.status, 'fail');
  assert.equal(none.title, 'Keine Verbindung zum Relay – bitte ein anderes Netz versuchen');
  assert.equal(
    verdict({ ...noSrflx, turn: [probe('udp', 'untestable'), probe('tcp', 'untestable')] }).title,
    'Direktverbindungen sind unwahrscheinlich',
  );
  assert.match(
    verdict({ ...noSrflx, server: { ...server, turn: [] }, turn: undefined }).title,
    /kein|anderes Netz/,
  );
  assert.equal(
    verdict({ ...base, server: { ...server, reachable: false } }).title,
    'Der VidConfer-Server ist nicht erreichbar',
  );
  assert.equal(verdict({ ...base, loopback: { ok: false, ms: 10000 } }).status, 'fail');
  assert.equal(verdict({ ...base, support: { ...support, secureContext: false } }).status, 'fail');
  // A browser without encoded transforms still joins P2P rooms: a warning, not a failure.
  const old = verdict({ ...base, support: { ...support, encodedTransform: 'none' } });
  assert.equal(old.status, 'warn');
  assert.ok(old.advice.some((a) => /Servermodus/.test(a)));
});

test('single checks report clear statuses', () => {
  assert.equal(assessSupport(support).status, 'ok');
  assert.equal(assessSupport({ ...support, peerConnection: false }).status, 'fail');
  assert.equal(assessMedia(undefined).status, 'skip');
  const media = {
    cameras: 1,
    microphones: 2,
    speakers: 1,
    camera: 'ok' as const,
    microphone: 'ok' as const,
    signal: true,
  };
  assert.equal(assessMedia(media).status, 'ok');
  assert.equal(assessMedia({ ...media, signal: false }).status, 'warn');
  assert.equal(assessMedia({ ...media, camera: 'denied' }).status, 'fail');
  assert.equal(assessMedia({ ...media, camera: 'missing' }).status, 'warn');
  assert.equal(assessStun(base.stun, server).status, 'ok');
  assert.equal(assessStun({ candidates: [], timedOut: true }, server).status, 'fail');
  assert.equal(assessStun(undefined, { ...server, stunServers: 0 }).status, 'skip');
  assert.equal(assessTurn(base.turn, server).status, 'ok');
  assert.equal(assessTurn(undefined, { ...server, turn: [] }).status, 'skip');
  assert.equal(assessTurn([probe('udp', 'untestable')], server).status, 'skip');
  assert.deepEqual(
    assessTurn([probe('udp', 'unreachable', [701]), probe('tls', 'unreachable')], server).details,
    [
      'UDP (Port 3478): nicht erreichbar (Codes 701)',
      'TLS (Port 5349): nicht erreichbar (keine Codes, Zeitüberschreitung)',
    ],
  );
});

test('the copied report is compact, German and free of addresses, names and the user agent', () => {
  const results: Results = {
    ...base,
    media: {
      cameras: 1,
      microphones: 1,
      speakers: 2,
      camera: 'ok',
      microphone: 'ok',
      signal: true,
    },
    stun: {
      candidates: lines(
        mdnsHost,
        'candidate:3 1 udp 2122260223 192.168.178.20 54321 typ host',
        'candidate:4 1 udp 2122260223 2001:db8:1:2::99 54322 typ host',
        srflx,
        'candidate:5 1 tcp 1518280447 192.168.178.20 9 typ host tcptype active',
      ),
      timedOut: false,
    },
    turn: [probe('udp', 'reachable', [401]), probe('tcp', 'unreachable', [701])],
  };
  const report = buildReport({
    time: new Date(2026, 11, 14, 10, 23),
    userAgent: UA.chrome,
    results,
  });
  assert.match(report, /^VidConfer-Verbindungstest\n/);
  assert.match(report, /^Browser: Chrome 158$/m);
  assert.match(report, /^Betriebssystem: Windows$/m);
  assert.match(report, /^VidConfer: 0\.1\.0$/m);
  assert.match(report, /^Ergebnis: Direktverbindungen sind wahrscheinlich möglich$/m);
  assert.match(report, /^## Relay \(TURN\): In Ordnung$/m);
  assert.match(report, /^- UDP \(Port 3478\): erreichbar \(Codes 401\)$/m);
  assert.match(report, /^- TCP \(Port 3478\): nicht erreichbar \(Codes 701\)$/m);
  assert.match(report, /^- Öffentlich IPv4: 1$/m);
  assert.match(report, /^- Kandidaten Lokal, IPv4, UDP: 1$/m);
  assert.match(report, /^- Kandidaten Lokal, IPv4, TCP: 1$/m);
  assert.match(report, /^- Kandidaten Lokal, mDNS \(verborgen\), UDP: 1$/m);
  assert.match(report, /^- Kameras: 1$/m);
  // Nothing identifying.
  for (const secret of [
    '192.168',
    '203.0.113',
    '2001:db8',
    '.local',
    '0b1c2d3e',
    'video.example.de',
    'Mozilla',
    'AppleWebKit',
    '158.0.8127',
  ])
    assert.ok(!report.includes(secret), secret);
  assert.ok(!/\b\d{1,3}(\.\d{1,3}){3}\b/.test(report), 'no IPv4 address');
  assert.ok(report.split('\n').length < 60);
});
