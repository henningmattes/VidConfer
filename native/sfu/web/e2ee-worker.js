// @ts-check
/// <reference lib="webworker" />
/**
 * Encoded-frame worker for RTCRtpScriptTransform: SFrame-encrypts outgoing frames and
 * decrypts incoming ones. Keys never leave this worker; the SFU only sees ciphertext.
 *
 * Messages from the page:
 *   { type: 'init', keyHex, kid, debug }   base key, own KID, debug bookkeeping
 *   { type: 'stats', id }                  -> { type: 'stats', id, stats }
 *   { type: 'debug-dump', id }             -> { type: 'debug-dump', id, sent }
 * Transform options: { op: 'encrypt' | 'decrypt' | 'none', kind: 'audio' | 'video', publisher? }
 */
import { decrypt, deriveKeySalt, encrypt, fromHex, importBaseKey, toHex, vp8PrefixLen } from './sframe.js';

const scope = /** @type {any} */ (self);

/** @type {(v?: unknown) => void} */
let markReady = () => {};
const ready = new Promise((resolve) => (markReady = resolve));

/** @type {CryptoKey | null} */
let baseKey = null;
/** @type {{ kid: bigint, key: CryptoKey, salt: Uint8Array } | null} */
let senderKey = null;
/** One counter for all outgoing streams of this participant: (KID, CTR) stays unique. */
let nextCtr = 0n;
let debug = false;
/** @type {Map<bigint, Promise<{ kid: bigint, key: CryptoKey, salt: Uint8Array }>>} */
const receiveKeys = new Map();

const stats = {
  encrypted: { audio: 0, video: 0 },
  encryptedKeyframes: 0,
  decrypted: { audio: 0, video: 0 },
  decryptedKeyframes: 0,
  decryptFailed: { audio: 0, video: 0 },
  passthrough: 0,
  /** @type {Record<string, { audio: number, video: number, failed: number }>} */
  perPublisher: {},
};
/** Debug: plaintext hash per CTR of the first frames this participant sent. */
const sent = /** @type {Record<string, { kind: string, len: number, keyframe: boolean, sha256: string }>} */ ({});
const MAX_DEBUG_FRAMES = 6000;

/** @param {bigint} kid */
function keyFor(kid) {
  let k = receiveKeys.get(kid);
  if (!k) {
    if (!baseKey) throw new Error('no key');
    if (receiveKeys.size > 256) receiveKeys.clear();
    k = deriveKeySalt(baseKey, kid);
    receiveKeys.set(kid, k);
  }
  return k;
}

scope.onmessage = async (/** @type {MessageEvent} */ e) => {
  const msg = e.data;
  if (msg.type === 'init') {
    debug = !!msg.debug;
    if (msg.keyHex) {
      baseKey = await importBaseKey(fromHex(msg.keyHex));
      senderKey = await deriveKeySalt(baseKey, BigInt(msg.kid));
    }
    markReady();
  } else if (msg.type === 'stats') {
    scope.postMessage({ type: 'stats', id: msg.id, stats });
  } else if (msg.type === 'debug-dump') {
    scope.postMessage({ type: 'debug-dump', id: msg.id, kid: senderKey ? senderKey.kid.toString() : null, sent });
  }
};

/** @param {RTCEncodedVideoFrame | RTCEncodedAudioFrame} frame @param {string} kind */
function isVp8(frame, kind) {
  if (kind !== 'video') return false;
  const meta = /** @type {any} */ (frame).getMetadata?.() ?? {};
  return !meta.mimeType || /vp8/i.test(meta.mimeType);
}

/**
 * @param {string} kind
 * @returns {(frame: any, controller: TransformStreamDefaultController) => Promise<void>}
 */
function encryptor(kind) {
  return async (frame, controller) => {
    await ready;
    if (!senderKey) return; // never send plaintext when E2EE was requested without a key
    const data = new Uint8Array(frame.data);
    const metaLen = isVp8(frame, kind) ? vp8PrefixLen(data) : 0;
    const ctr = nextCtr++;
    const keyframe = kind === 'video' && metaLen > 0 && (data[0] & 1) === 0;
    if (debug && ctr < BigInt(MAX_DEBUG_FRAMES)) {
      const h = new Uint8Array(await crypto.subtle.digest('SHA-256', data));
      sent[ctr.toString()] = { kind, len: data.length, keyframe, sha256: toHex(h) };
    }
    const out = await encrypt(senderKey, ctr, data.subarray(0, metaLen), data.subarray(metaLen));
    frame.data = out.buffer;
    stats.encrypted[/** @type {'audio'|'video'} */ (kind)]++;
    if (keyframe) stats.encryptedKeyframes++;
    controller.enqueue(frame);
  };
}

/**
 * @param {string} kind @param {string} publisher
 * @returns {(frame: any, controller: TransformStreamDefaultController) => Promise<void>}
 */
function decryptor(kind, publisher) {
  const p = (stats.perPublisher[publisher] ??= { audio: 0, video: 0, failed: 0 });
  return async (frame, controller) => {
    await ready;
    const data = new Uint8Array(frame.data);
    const metaLen = isVp8(frame, kind) ? vp8PrefixLen(data) : 0;
    try {
      const { data: plain } = await decrypt(keyFor, data, metaLen);
      frame.data = plain.buffer;
      stats.decrypted[/** @type {'audio'|'video'} */ (kind)]++;
      p[/** @type {'audio'|'video'} */ (kind)]++;
      if (kind === 'video' && metaLen > 0 && (data[0] & 1) === 0) stats.decryptedKeyframes++;
      controller.enqueue(frame);
    } catch {
      // Wrong key, tampered frame or not SFrame at all: drop, never pass ciphertext or
      // unauthenticated data on to the decoder.
      stats.decryptFailed[/** @type {'audio'|'video'} */ (kind)]++;
      p.failed++;
    }
  };
}

scope.onrtctransform = (/** @type {any} */ event) => {
  const t = event.transformer;
  const { op, kind, publisher } = t.options;
  /** @type {(frame: any, controller: TransformStreamDefaultController) => any} */
  let transform;
  if (op === 'encrypt') transform = encryptor(kind);
  else if (op === 'decrypt') transform = decryptor(kind, String(publisher));
  else
    // Control mode without E2EE (tests only): forward unchanged, remember plaintext hashes so
    // the test can show that the SFU inspection would notice plaintext.
    transform = async (frame, controller) => {
      const n = stats.passthrough++;
      if (debug && op === 'plain-send' && n < MAX_DEBUG_FRAMES) {
        const data = new Uint8Array(frame.data);
        const h = new Uint8Array(await crypto.subtle.digest('SHA-256', data));
        const keyframe = kind === 'video' && (data[0] & 1) === 0;
        sent[`${kind}-${n}`] = { kind, len: data.length, keyframe, sha256: toHex(h) };
      }
      controller.enqueue(frame);
    };
  t.readable
    .pipeThrough(new TransformStream({ transform }))
    .pipeTo(t.writable)
    .catch((/** @type {unknown} */ err) => console.warn('transform ended', err));
};
