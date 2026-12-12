// @ts-check
/**
 * Test client for the SFU prototype: one RTCPeerConnection to the SFU, publishes microphone
 * (Opus) and camera (VP8, simulcast layers "l" and "h"), receives everyone else. Every encoded
 * frame passes the SFrame worker (RTCRtpScriptTransform), so the SFU forwards ciphertext only.
 *
 * URL: /?room=demo&name=anna[&e2ee=0][&debug=1][&kid=N]#key=<32 hex chars>
 * Test hooks: window.vc
 */

const qs = new URLSearchParams(location.search);
const frag = new URLSearchParams(location.hash.slice(1));
const room = qs.get('room') || 'demo';
const displayName = qs.get('name') || 'gast';
const mode = qs.get('e2ee') === '0' ? 'plain' : 'sframe';
const debug = qs.get('debug') === '1';
/** mic=0: publish camera only (participant with microphone off sends no audio stream). */
const withMic = qs.get('mic') !== '0';
const keyHex = frag.get('key') || '';
const kid = BigInt(qs.get('kid') || String(8 + (crypto.getRandomValues(new Uint32Array(1))[0] >>> 8)));

/** @param {string} id */
const $ = (id) => /** @type {HTMLElement} */ (document.getElementById(id));

/**
 * @typedef {{ publisher: string, tile: HTMLElement, video: HTMLVideoElement, audio: HTMLAudioElement,
 *   stream: MediaStream, frames: number, width: number, height: number, firstFrameAt: number,
 *   lastFrameAt: number, layer: string, label: HTMLElement }} Remote
 */
const state = {
  status: 'init',
  /** @type {number | null} */ id: null,
  room,
  name: displayName,
  mode,
  kid: kid.toString(),
  /** @type {string[]} */ errors: [],
  /** @type {Map<string, Remote>} */ remotes: new Map(),
  /** @type {Map<string, string>} mid -> publisher */ midToPublisher: new Map(),
  renegotiations: 0,
};

/** @param {string} s */
function setStatus(s) {
  state.status = s;
  $('status').textContent = s;
}

/** @param {unknown} e */
function fail(e) {
  const msg = e instanceof Error ? e.message : String(e);
  state.errors.push(msg);
  console.error('[vc]', e);
  setStatus('error: ' + msg);
}

$('room').textContent = room;
$('kid').textContent = state.kid;
$('mode').textContent = mode === 'sframe' ? 'SFrame AES_128_GCM_SHA256_128' : 'ohne E2EE (Kontrolle)';

if (mode === 'sframe' && !/^[0-9a-f]{32}$/i.test(keyHex)) {
  fail('missing #key=<32 hex> (16 byte test key)');
  throw new Error('no key');
}
if (!('RTCRtpScriptTransform' in window)) {
  fail('RTCRtpScriptTransform not supported by this browser');
  throw new Error('unsupported');
}

const worker = new Worker('./e2ee-worker.js', { type: 'module', name: 'e2ee' });
worker.postMessage({ type: 'init', keyHex: mode === 'sframe' ? keyHex : '', kid: state.kid, debug });

let rpcId = 0;
/** @type {Map<number, (v: any) => void>} */
const pending = new Map();
worker.onmessage = (/** @type {MessageEvent} */ e) => {
  const resolve = pending.get(e.data.id);
  if (resolve) {
    pending.delete(e.data.id);
    resolve(e.data);
  }
};
/** @param {string} type */
function workerCall(type) {
  const id = ++rpcId;
  return new Promise((resolve) => {
    pending.set(id, resolve);
    worker.postMessage({ type, id });
  });
}

/**
 * @param {RTCRtpSender | RTCRtpReceiver} endpoint
 * @param {Record<string, unknown>} options
 */
function setTransform(endpoint, options) {
  // @ts-ignore RTCRtpScriptTransform is not in every TypeScript DOM lib yet.
  endpoint.transform = new RTCRtpScriptTransform(worker, options);
}

/** @param {string} publisher @returns {Remote} */
function remoteFor(publisher) {
  let r = state.remotes.get(publisher);
  if (r) return r;
  const tile = document.createElement('div');
  tile.className = 'tile';
  tile.dataset.publisher = publisher;
  const video = document.createElement('video');
  video.autoplay = true;
  video.muted = true;
  video.playsInline = true;
  const audio = document.createElement('audio');
  audio.autoplay = true;
  const meta = document.createElement('div');
  meta.className = 'meta';
  const label = document.createElement('span');
  const buttons = document.createElement('span');
  for (const rid of ['l', 'h']) {
    const b = document.createElement('button');
    b.textContent = rid === 'l' ? 'klein' : 'groß';
    b.onclick = () => requestLayer(publisher, rid);
    buttons.append(b);
  }
  meta.append(label, buttons);
  tile.append(video, audio, meta);
  $('grid').append(tile);
  const stream = new MediaStream();
  r = { publisher, tile, video, audio, stream, frames: 0, width: 0, height: 0, firstFrameAt: 0, lastFrameAt: 0, layer: 'l', label };
  state.remotes.set(publisher, r);
  const rr = r;
  /** @param {DOMHighResTimeStamp} _now @param {VideoFrameCallbackMetadata} m */
  const onFrame = (_now, m) => {
    rr.frames++;
    rr.width = m.width;
    rr.height = m.height;
    rr.lastFrameAt = performance.now();
    if (!rr.firstFrameAt) rr.firstFrameAt = rr.lastFrameAt;
    rr.label.textContent = `Teilnehmer ${publisher} · ${m.width}×${m.height} · Ebene ${rr.layer}`;
    video.requestVideoFrameCallback(onFrame);
  };
  video.requestVideoFrameCallback(onFrame);
  label.textContent = `Teilnehmer ${publisher} · wartet auf Bild`;
  return r;
}

/** @param {string} publisher */
function removeRemote(publisher) {
  const r = state.remotes.get(publisher);
  if (!r) return;
  r.tile.remove();
  state.remotes.delete(publisher);
}

/** @type {WebSocket} */
let ws;
/** @param {unknown} v */
function send(v) {
  if (ws && ws.readyState === WebSocket.OPEN) ws.send(JSON.stringify(v));
}

/** @param {string} publisher @param {string} rid */
function requestLayer(publisher, rid) {
  send({ type: 'layer', publisher: Number(publisher), rid });
}

const pc = new RTCPeerConnection({ bundlePolicy: 'max-bundle', rtcpMuxPolicy: 'require' });

pc.ontrack = (/** @type {RTCTrackEvent} */ ev) => {
  const stream = ev.streams[0];
  const publisher = stream ? stream.id.replace(/^p/, '') : 'unknown';
  if (ev.transceiver.mid) state.midToPublisher.set(ev.transceiver.mid, publisher);
  if (mode === 'sframe') setTransform(ev.receiver, { op: 'decrypt', kind: ev.track.kind, publisher });
  const r = remoteFor(publisher);
  if (ev.track.kind === 'video') {
    r.video.srcObject = new MediaStream([ev.track]);
  } else {
    r.audio.srcObject = new MediaStream([ev.track]);
  }
  ev.track.addEventListener('ended', () => {
    const others = r.stream.getTracks().filter((t) => t !== ev.track && t.readyState === 'live');
    if (others.length === 0) removeRemote(publisher);
  });
  r.stream.addTrack(ev.track);
};

pc.onconnectionstatechange = () => {
  if (pc.connectionState === 'connected') setStatus('connected');
  if (pc.connectionState === 'failed' || pc.connectionState === 'closed') setStatus(pc.connectionState);
};

let chain = Promise.resolve();
/** @param {any} msg */
async function onSignal(msg) {
  switch (msg.type) {
    case 'joined':
      state.id = msg.id;
      break;
    case 'answer':
      await pc.setRemoteDescription({ type: 'answer', sdp: msg.sdp });
      break;
    case 'offer': {
      state.renegotiations++;
      await pc.setRemoteDescription({ type: 'offer', sdp: msg.sdp });
      const answer = await pc.createAnswer();
      await pc.setLocalDescription(answer);
      send({ type: 'answer', sdp: answer.sdp });
      // The SFU deactivates the m-lines of a publisher who left: drop that tile.
      /** @type {Map<string, boolean>} publisher -> any m-line still receiving */
      const active = new Map();
      for (const t of pc.getTransceivers()) {
        const p = t.mid ? state.midToPublisher.get(t.mid) : undefined;
        if (!p) continue;
        const receiving = t.currentDirection === 'recvonly' || t.currentDirection === 'sendrecv';
        active.set(p, (active.get(p) ?? false) || receiving);
      }
      for (const [p, receiving] of active) if (!receiving) removeRemote(p);
      break;
    }
    case 'layer': {
      const r = state.remotes.get(String(msg.publisher));
      if (r) r.layer = msg.rid;
      break;
    }
    case 'closed':
      setStatus('closed by sfu');
      break;
    case 'error':
      fail('sfu: ' + msg.reason);
      break;
  }
}

async function start() {
  setStatus('media');
  const local = await navigator.mediaDevices.getUserMedia({
    audio: withMic,
    video: { width: { ideal: 640 }, height: { ideal: 360 }, frameRate: { ideal: 30 } },
  });
  const [audioTrack] = local.getAudioTracks();
  const [videoTrack] = local.getVideoTracks();

  const preview = document.createElement('div');
  preview.className = 'tile local';
  const pv = document.createElement('video');
  pv.autoplay = true;
  pv.muted = true;
  pv.srcObject = new MediaStream([videoTrack]);
  const pl = document.createElement('div');
  pl.className = 'meta';
  pl.textContent = `Ich (${displayName})`;
  preview.append(pv, pl);
  $('grid').append(preview);

  const audioTx = audioTrack ? pc.addTransceiver(audioTrack, { direction: 'sendonly', streams: [local] }) : null;
  const videoTx = pc.addTransceiver(videoTrack, {
    direction: 'sendonly',
    streams: [local],
    // Two simulcast layers; the SFU gives subscribers "l" unless they ask for "h".
    sendEncodings: [
      { rid: 'l', scaleResolutionDownBy: 2, maxBitrate: 250_000, maxFramerate: 30 },
      { rid: 'h', scaleResolutionDownBy: 1, maxBitrate: 900_000, maxFramerate: 30 },
    ],
  });
  const caps = RTCRtpSender.getCapabilities('video');
  if (caps) {
    const vp8 = caps.codecs.filter((c) => /\/(vp8|rtx)$/i.test(c.mimeType));
    videoTx.setCodecPreferences(vp8);
  }
  if (mode === 'sframe') {
    if (audioTx) setTransform(audioTx.sender, { op: 'encrypt', kind: 'audio' });
    setTransform(videoTx.sender, { op: 'encrypt', kind: 'video' });
  } else if (debug) {
    if (audioTx) setTransform(audioTx.sender, { op: 'plain-send', kind: 'audio' });
    setTransform(videoTx.sender, { op: 'plain-send', kind: 'video' });
  }

  setStatus('signalling');
  ws = new WebSocket(`${location.protocol === 'https:' ? 'wss' : 'ws'}://${location.host}/ws`);
  ws.onmessage = (ev) => {
    const msg = JSON.parse(ev.data);
    chain = chain.then(() => onSignal(msg)).catch(fail);
  };
  ws.onclose = () => {
    if (state.status !== 'left') setStatus('signalling closed');
  };
  await new Promise((resolve, reject) => {
    ws.onopen = resolve;
    ws.onerror = reject;
  });
  const offer = await pc.createOffer();
  await pc.setLocalDescription(offer);
  send({ type: 'join', room, name: displayName, offer: { type: 'offer', sdp: offer.sdp } });
  setStatus('connecting');
}

/** Aggregated inbound/outbound RTP statistics for tests. */
async function rtpStats() {
  const report = await pc.getStats();
  /** @type {any[]} */ const inbound = [];
  /** @type {any[]} */ const outbound = [];
  report.forEach((/** @type {any} */ s) => {
    if (s.type === 'inbound-rtp') {
      inbound.push({
        kind: s.kind,
        mid: s.mid,
        publisher: s.mid ? state.midToPublisher.get(s.mid) : undefined,
        packetsReceived: s.packetsReceived,
        bytesReceived: s.bytesReceived,
        framesReceived: s.framesReceived,
        framesDecoded: s.framesDecoded,
        keyFramesDecoded: s.keyFramesDecoded,
        frameWidth: s.frameWidth,
        frameHeight: s.frameHeight,
        totalAudioEnergy: s.totalAudioEnergy,
        totalSamplesReceived: s.totalSamplesReceived,
        concealedSamples: s.concealedSamples,
        audioLevel: s.audioLevel,
        pliCount: s.pliCount,
        firCount: s.firCount,
      });
    } else if (s.type === 'outbound-rtp') {
      outbound.push({
        kind: s.kind,
        rid: s.rid,
        active: s.active,
        framesEncoded: s.framesEncoded,
        frameWidth: s.frameWidth,
        frameHeight: s.frameHeight,
        bytesSent: s.bytesSent,
        targetBitrate: s.targetBitrate,
        qualityLimitationReason: s.qualityLimitationReason,
        keyFramesEncoded: s.keyFramesEncoded,
      });
    }
  });
  return { inbound, outbound };
}

// @ts-ignore test hooks
window.vc = {
  state,
  remotes: () =>
    [...state.remotes.values()].map((r) => ({
      publisher: r.publisher,
      frames: r.frames,
      width: r.width,
      height: r.height,
      layer: r.layer,
      msSinceLastFrame: r.lastFrameAt ? performance.now() - r.lastFrameAt : null,
      hasAudio: r.audio.srcObject !== null,
    })),
  rtpStats,
  workerStats: () => workerCall('stats').then((m) => m.stats),
  debugDump: () => workerCall('debug-dump'),
  requestLayer,
  leave: () => {
    setStatus('left');
    send({ type: 'leave' });
    pc.close();
    ws?.close();
  },
};

start().catch(fail);
