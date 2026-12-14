import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  addressFamily,
  countCandidates,
  parseCandidate,
  parseTurnUrl,
  summarizeCandidates,
} from '../apps/web/src/diagnostics/candidates.ts';

test('candidate lines become type, address family and protocol, nothing else', () => {
  const host =
    'candidate:842163049 1 udp 2122260223 192.168.178.20 54321 typ host generation 0 ufrag abcd network-id 1';
  assert.deepEqual(parseCandidate(host), { type: 'host', family: 'ipv4', protocol: 'udp' });
  assert.deepEqual(parseCandidate(`a=${host}`), { type: 'host', family: 'ipv4', protocol: 'udp' });
  assert.deepEqual(
    parseCandidate(
      'candidate:1 1 udp 2122262783 3c8b1e2d-1f0e-4a5b-9c7d-0123456789ab.local 60001 typ host generation 0',
    ),
    { type: 'host', family: 'mdns', protocol: 'udp' },
  );
  assert.deepEqual(
    parseCandidate(
      'candidate:2 1 udp 1686052607 203.0.113.7 61000 typ srflx raddr 0.0.0.0 rport 0 generation 0',
    ),
    { type: 'srflx', family: 'ipv4', protocol: 'udp' },
  );
  assert.deepEqual(
    parseCandidate(
      'candidate:3 1 udp 1686052863 2001:db8::1234 61001 typ srflx raddr :: rport 0 generation 0',
    ),
    { type: 'srflx', family: 'ipv6', protocol: 'udp' },
  );
  assert.deepEqual(
    parseCandidate('candidate:4 1 TCP 1518280447 192.0.2.10 9 typ host tcptype active'),
    { type: 'host', family: 'ipv4', protocol: 'tcp' },
  );
  // Firefox: relay candidates with upper-case protocol.
  assert.deepEqual(
    parseCandidate(
      'candidate:5 1 UDP 8265727 198.51.100.4 50000 typ relay raddr 198.51.100.4 rport 50000',
    ),
    { type: 'relay', family: 'ipv4', protocol: 'udp' },
  );
  // The parsed result carries no address, port or name.
  const json = JSON.stringify(parseCandidate(host));
  assert.ok(!/192|54321|842163049|abcd/.test(json));
});

test('RTCIceCandidate-like objects, relay protocol and end-of-candidates markers', () => {
  assert.deepEqual(
    parseCandidate({
      candidate: 'candidate:6 1 udp 41885439 198.51.100.4 50000 typ relay raddr 0.0.0.0 rport 0',
      type: 'relay',
      protocol: 'udp',
      address: '198.51.100.4',
      relayProtocol: 'tls',
    }),
    { type: 'relay', family: 'ipv4', protocol: 'udp', relayProtocol: 'tls' },
  );
  // Relay protocol is ignored for anything but relay candidates.
  assert.deepEqual(
    parseCandidate({
      candidate: 'candidate:7 1 udp 1 192.0.2.1 1 typ host',
      relayProtocol: 'tcp',
    }),
    { type: 'host', family: 'ipv4', protocol: 'udp' },
  );
  // Fields only, without a candidate line.
  assert.deepEqual(parseCandidate({ type: 'srflx', protocol: 'tcp', address: '2001:db8::5' }), {
    type: 'srflx',
    family: 'ipv6',
    protocol: 'tcp',
  });
  for (const empty of ['', null, undefined, { candidate: '' }, 'a=end-of-candidates', 'garbage'])
    assert.equal(parseCandidate(empty as never), undefined, JSON.stringify(empty));
  assert.deepEqual(parseCandidate('candidate:8 1 sctp 1 192.0.2.1 1 typ weird'), {
    type: 'unknown',
    family: 'ipv4',
    protocol: 'unknown',
  });
});

test('address families', () => {
  assert.equal(addressFamily('10.0.0.1'), 'ipv4');
  assert.equal(addressFamily('[2001:db8::1]'), 'ipv6');
  assert.equal(addressFamily('fe80::1%eth0'), 'ipv6');
  assert.equal(addressFamily('abc-def.local'), 'mdns');
  assert.equal(addressFamily('relay.example.de'), 'unknown');
  assert.equal(addressFamily(''), 'unknown');
  assert.equal(addressFamily(null), 'unknown');
});

test('candidates are counted by type, family and protocol in a fixed order', () => {
  const list = [
    'candidate:1 1 udp 1 203.0.113.7 1 typ srflx',
    'candidate:2 1 udp 1 x.local 1 typ host',
    'candidate:3 1 tcp 1 x.local 9 typ host tcptype active',
    'candidate:4 1 udp 1 y.local 1 typ host',
    'candidate:5 1 udp 1 2001:db8::1 1 typ srflx',
  ].map((l) => parseCandidate(l)!);
  assert.deepEqual(countCandidates(list), [
    { type: 'host', family: 'mdns', protocol: 'udp', count: 2 },
    { type: 'host', family: 'mdns', protocol: 'tcp', count: 1 },
    { type: 'srflx', family: 'ipv4', protocol: 'udp', count: 1 },
    { type: 'srflx', family: 'ipv6', protocol: 'udp', count: 1 },
  ]);
  assert.deepEqual(summarizeCandidates(list), {
    host: 3,
    mdns: 3,
    srflxIpv4: 1,
    srflxIpv6: 1,
    relay: 0,
    udp: 4,
    tcp: 1,
  });
});

test('TURN URLs name their transport and port', () => {
  assert.deepEqual(parseTurnUrl('turn:video.example.de:3478?transport=udp'), {
    url: 'turn:video.example.de:3478?transport=udp',
    transport: 'udp',
    port: 3478,
  });
  assert.equal(parseTurnUrl('turn:video.example.de:3478?transport=tcp')?.transport, 'tcp');
  assert.deepEqual(parseTurnUrl('turn:video.example.de'), {
    url: 'turn:video.example.de',
    transport: 'udp',
    port: 3478,
  });
  assert.deepEqual(parseTurnUrl('turns:video.example.de'), {
    url: 'turns:video.example.de',
    transport: 'tls',
    port: 5349,
  });
  assert.equal(parseTurnUrl('turns:video.example.de:443?transport=tcp')?.port, 443);
  assert.equal(parseTurnUrl('turn:[2001:db8::1]:3478')?.port, 3478);
  for (const bad of [
    'stun:video.example.de:3478',
    'turn:video.example.de:99999',
    'turn:video.example.de:3478?transport=udp&x=1',
    'turn: video.example.de',
    'https://video.example.de',
    42,
  ])
    assert.equal(parseTurnUrl(bad), undefined, String(bad));
});
