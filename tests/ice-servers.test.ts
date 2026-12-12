import { test } from 'node:test';
import assert from 'node:assert/strict';
import { checkIceServers, routeOf } from '../apps/web/src/media/mesh.ts';

test('the client accepts STUN and TURN with server-issued credentials and nothing else', () => {
  const turn = {
    urls: ['turn:video.example.de:3478?transport=udp', 'turns:video.example.de:5349'],
    username: '1700000000:peer',
    credential: 'c2VjcmV0',
  };
  checkIceServers([]);
  checkIceServers([{ urls: 'stun:video.example.de:3478' }, turn]);
  checkIceServers([{ urls: 'turn:video.example.de:3478', username: 'u', credential: 'c' }]);
  for (const bad of [
    [{ urls: 'turn:video.example.de:3478' }],
    [{ urls: 'turn:video.example.de:3478', username: 'u' }],
    [{ urls: 'turn:video.example.de:3478', credential: 'c' }],
    [{ urls: 'stun:video.example.de:3478', username: 'u', credential: 'c' }],
    [{ urls: ['stun:video.example.de:3478', 'turn:x:3478'], username: 'u', credential: 'c' }],
    [{ urls: 'https://relay.example', username: 'u', credential: 'c' }],
    [{ urls: 'turn: relay.example', username: 'u', credential: 'c' }],
    [{ urls: [], username: 'u', credential: 'c' }],
  ] as RTCIceServer[][])
    assert.throws(() => checkIceServers(bad), JSON.stringify(bad));
});

test('the selected candidate pair tells whether media runs directly or over the relay', () => {
  const report = (entries: Record<string, unknown>[]) =>
    new Map(entries.map((e) => [e.id as string, e])) as unknown as RTCStatsReport;
  const candidates = (local: string, remote: string) => [
    { id: 'L', type: 'local-candidate', candidateType: local },
    { id: 'R', type: 'remote-candidate', candidateType: remote },
    { id: 'P', type: 'candidate-pair', localCandidateId: 'L', remoteCandidateId: 'R' },
  ];
  const chrome = (local: string, remote: string) =>
    report([
      ...candidates(local, remote),
      { id: 'T', type: 'transport', selectedCandidatePairId: 'P' },
    ]);
  assert.equal(routeOf(chrome('host', 'srflx')), 'direct');
  assert.equal(routeOf(chrome('relay', 'srflx')), 'relay');
  assert.equal(routeOf(chrome('srflx', 'relay')), 'relay');
  const firefox = report(
    candidates('relay', 'host').map((c) => (c.id === 'P' ? { ...c, selected: true } : c)),
  );
  assert.equal(routeOf(firefox), 'relay');
  assert.equal(routeOf(report(candidates('host', 'host'))), undefined);
});
