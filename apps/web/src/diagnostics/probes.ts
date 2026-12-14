// Browser-side probes of the connection test (/test). They build their own RTCPeerConnection
// configurations, deliberately apart from media/mesh.ts: that module only accepts STUN and
// the own relay with server-issued credentials, and stays that way. Here the relay gets
// dummy credentials, so nothing is ever relayed and no credentials are needed.
import { parseCandidate, parseTurnUrl, type CandidateInfo, type TurnUrl } from './candidates.ts';
import type {
  LoopbackResult,
  ServerResult,
  StunResult,
  SupportResult,
  TurnProbeResult,
} from './assess.ts';

// The same test as encodedTransformSupport() in media/sfu.ts. Not imported from there: that
// would move shared code of the main bundle into separate chunks just for this page.
function encodedTransformSupport(): 'script' | 'streams' | undefined {
  if ('RTCRtpScriptTransform' in window) return 'script';
  if (
    typeof RTCRtpSender !== 'undefined' &&
    'createEncodedStreams' in RTCRtpSender.prototype &&
    'createEncodedStreams' in RTCRtpReceiver.prototype
  )
    return 'streams';
  return undefined;
}

export function detectSupport(): SupportResult {
  const pc = typeof RTCPeerConnection === 'function';
  return {
    peerConnection: pc,
    getUserMedia: typeof navigator.mediaDevices?.getUserMedia === 'function',
    webCrypto: typeof crypto !== 'undefined' && !!crypto.subtle,
    encodedTransform: encodedTransformSupport() || 'none',
    secureContext: window.isSecureContext,
    iceErrorEvent: pc && 'onicecandidateerror' in RTCPeerConnection.prototype,
  };
}

const STUN_URL = /^stuns?:[^\s]+$/;

export async function fetchServer(): Promise<{ result: ServerResult; stun: RTCIceServer[] }> {
  try {
    const response = await fetch('/api/config', { cache: 'no-store' });
    if (!response.ok) throw new Error(String(response.status));
    const config = (await response.json()) as {
      version?: unknown;
      iceServers?: RTCIceServer[];
      turnUrls?: unknown;
      mediaModes?: unknown;
    };
    // Only plain STUN entries; anything else would not be what the conference uses.
    const stun = (Array.isArray(config.iceServers) ? config.iceServers : [])
      .map((s) => ({
        urls: [s?.urls].flat().filter((u) => typeof u === 'string' && STUN_URL.test(u)),
      }))
      .filter((s) => s.urls.length) as RTCIceServer[];
    const turn = (Array.isArray(config.turnUrls) ? config.turnUrls : [])
      .map(parseTurnUrl)
      .filter((t): t is TurnUrl => !!t);
    return {
      result: {
        reachable: true,
        version: typeof config.version === 'string' ? config.version : undefined,
        stunServers: stun.length,
        turn,
        serverMode: Array.isArray(config.mediaModes) && config.mediaModes.includes('sfu'),
      },
      stun,
    };
  } catch {
    return {
      result: { reachable: false, stunServers: 0, turn: [], serverMode: false },
      stun: [],
    };
  }
}

async function offer(pc: RTCPeerConnection) {
  pc.createDataChannel('diagnose');
  await pc.setLocalDescription(await pc.createOffer());
}

// Gathers candidates with the configured STUN servers until gathering completes. Chromium
// often keeps gathering for its full timeout (lookups for IPv6 or TCP that never answer), so
// the result also counts as complete a little while after the first public address.
export function gatherStun(
  stun: RTCIceServer[],
  timeoutMs = 10_000,
  afterPublicMs = 3_000,
): Promise<StunResult> {
  return new Promise((resolve) => {
    const candidates: CandidateInfo[] = [];
    let pc: RTCPeerConnection;
    let timer = 0;
    let done = false;
    const finish = (timedOut: boolean) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      pc?.close();
      resolve({ candidates, timedOut });
    };
    try {
      pc = new RTCPeerConnection({ iceServers: stun });
    } catch {
      resolve({ candidates, timedOut: false });
      return;
    }
    pc.addEventListener('icecandidate', (e) => {
      const info = parseCandidate(e.candidate);
      if (info) candidates.push(info);
      if (!e.candidate) finish(false);
      else if (info?.type === 'srflx' && candidates.filter((c) => c.type === 'srflx').length === 1)
        window.setTimeout(() => finish(false), afterPublicMs);
    });
    timer = window.setTimeout(() => finish(true), timeoutMs);
    offer(pc).catch(() => finish(false));
  });
}

// Is the relay reachable on this transport? Tested without credentials:
//
// The browser sends a TURN Allocate request with dummy credentials. A relay that answers
// rejects it with a STUN error response, usually 401 (Unauthorized), which the browser
// reports as an `icecandidateerror` with that code. Any code from 300 to 699 therefore
// proves that the relay received our request and answered on this transport. Codes
// 700–799 are the browser's own errors (no answer, lookup or connection failed); with
// nothing but those, or nothing at all until the timeout, the relay is unreachable.
//
// Checked against video.if-schule.de (coturn, `use-auth-secret`, UDP and TCP on 3478,
// no TLS) in December 2026:
// - Chromium 158 (Playwright, headless): UDP and TCP each report 401 "Unauthorized." within
//   about 200 ms. UDP also reports 701 "STUN/TURN host lookup received error." for a
//   second local socket (probably the IPv6 one; the host has no AAAA record): noise, not a
//   verdict. `turns:` on 5349 and TCP on a closed port report nothing at all and gathering
//   never completes (timeout); UDP on a closed port reports only 701.
// - Firefox 161 (headless): UDP and TCP report 701 and then 401 (empty errorText, no
//   address or port) within about 150 ms. Unreachable ports report 701 and complete
//   gathering after 11–13 s.
// So both report the 401; the timeout must exceed Firefox's 13 s. This page itself showed
// "erreichbar (Codes 401, 701)" for UDP and TCP in both browsers. Safari: not verified.
// A browser without the event cannot be tested this way: "nicht prüfbar".
export function probeTurn(turn: TurnUrl, timeoutMs = 15_000): Promise<TurnProbeResult> {
  const base = { transport: turn.transport, port: turn.port };
  if (
    typeof RTCPeerConnection !== 'function' ||
    !('onicecandidateerror' in RTCPeerConnection.prototype)
  )
    return Promise.resolve({ ...base, outcome: 'untestable', codes: [], timedOut: false });
  return new Promise((resolve) => {
    const codes = new Set<number>();
    let pc: RTCPeerConnection;
    let timer = 0;
    let done = false;
    const finish = (outcome: TurnProbeResult['outcome'], timedOut = false) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      pc?.close();
      resolve({ ...base, outcome, codes: [...codes].sort((a, b) => a - b), timedOut });
    };
    try {
      pc = new RTCPeerConnection({
        iceServers: [
          { urls: turn.url, username: 'vidconfer-test', credential: 'keine-zugangsdaten' },
        ],
        iceTransportPolicy: 'relay',
      });
    } catch {
      finish('unreachable');
      return;
    }
    pc.addEventListener('icecandidateerror', (e) => {
      const code = Number((e as RTCPeerConnectionIceErrorEvent).errorCode);
      if (!Number.isInteger(code)) return;
      codes.add(code);
      if (code >= 300 && code < 700) finish('reachable');
    });
    pc.addEventListener('icecandidate', (e) => {
      // A relay candidate would mean the relay accepted the dummy login: reachable, too.
      if (parseCandidate(e.candidate)?.type === 'relay') finish('reachable');
      // Error events can trail the end of gathering by a few milliseconds.
      else if (!e.candidate) window.setTimeout(() => finish('unreachable'), 500);
    });
    timer = window.setTimeout(() => finish('unreachable', true), timeoutMs);
    offer(pc).catch(() => finish('unreachable'));
  });
}

// Two connections inside this page exchange a message over a data channel: shows that
// WebRTC itself works here, independent of any network.
export function loopback(timeoutMs = 10_000): Promise<LoopbackResult> {
  const started = performance.now();
  return new Promise((resolve) => {
    let a: RTCPeerConnection | undefined;
    let b: RTCPeerConnection | undefined;
    let timer = 0;
    const finish = (ok: boolean) => {
      clearTimeout(timer);
      a?.close();
      b?.close();
      resolve({ ok, ms: Math.round(performance.now() - started) });
    };
    try {
      a = new RTCPeerConnection();
      b = new RTCPeerConnection();
    } catch {
      finish(false);
      return;
    }
    const [first, second] = [a, b];
    first.addEventListener('icecandidate', (e) => {
      if (e.candidate?.candidate) second.addIceCandidate(e.candidate).catch(() => {});
    });
    second.addEventListener('icecandidate', (e) => {
      if (e.candidate?.candidate) first.addIceCandidate(e.candidate).catch(() => {});
    });
    second.addEventListener('datachannel', (e) => {
      e.channel.onmessage = (m) => {
        if (m.data === 'ping') e.channel.send('pong');
      };
    });
    const channel = first.createDataChannel('loopback');
    channel.onopen = () => channel.send('ping');
    channel.onmessage = (m) => finish(m.data === 'pong');
    timer = window.setTimeout(() => finish(false), timeoutMs);
    (async () => {
      await first.setLocalDescription(await first.createOffer());
      await second.setRemoteDescription(first.localDescription!);
      await second.setLocalDescription(await second.createAnswer());
      await first.setRemoteDescription(second.localDescription!);
    })().catch(() => finish(false));
  });
}
