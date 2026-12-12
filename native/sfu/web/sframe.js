// @ts-check
/**
 * SFrame (RFC 9605) with cipher suite AES_128_GCM_SHA256_128 (0x0004) on WebCrypto.
 *
 * Works in browser windows, workers and Node.js (globalThis.crypto.subtle).
 *
 * Frame layout, identical to the `sframe` crate's view API:
 *
 *   | metadata (cleartext, authenticated) | SFrame header | ciphertext | 16 byte tag |
 *
 * AAD = header || metadata (RFC 9605 section 4.4.3). For VP8 the metadata is the codec's
 * cleartext prefix that the SFU and the receiving packetizer need (keyframe bit, size).
 */

export const CIPHER_SUITE = 0x0004;
const NK = 16; // key bytes
const NN = 12; // nonce bytes
export const TAG_LEN = 16;

const subtle = globalThis.crypto.subtle;
const enc = new TextEncoder();

/** @param {bigint} v @param {number} n */
function beBytes(v, n) {
  const out = new Uint8Array(n);
  for (let i = n - 1; i >= 0; i--) {
    out[i] = Number(v & 0xffn);
    v >>= 8n;
  }
  return out;
}

/** Minimal big-endian length of a value, 1..8. @param {bigint} v */
function minLen(v) {
  let n = 1;
  while (n < 8 && v >= 1n << BigInt(8 * n)) n++;
  return n;
}

/**
 * Encodes the SFrame header (RFC 9605 section 4.3).
 * @param {bigint} kid @param {bigint} ctr
 */
export function encodeHeader(kid, ctr) {
  if (kid < 0n || ctr < 0n || kid >= 1n << 64n || ctr >= 1n << 64n) throw new RangeError('KID/CTR out of range');
  const parts = [];
  let config = 0;
  if (kid < 8n) {
    config |= Number(kid) << 4;
  } else {
    const n = minLen(kid);
    config |= 0x80 | ((n - 1) << 4);
    parts.push(beBytes(kid, n));
  }
  if (ctr < 8n) {
    config |= Number(ctr);
  } else {
    const n = minLen(ctr);
    config |= 0x08 | (n - 1);
    parts.push(beBytes(ctr, n));
  }
  const len = 1 + parts.reduce((s, p) => s + p.length, 0);
  const out = new Uint8Array(len);
  out[0] = config;
  let pos = 1;
  for (const p of parts) {
    out.set(p, pos);
    pos += p.length;
  }
  return out;
}

/**
 * Parses an SFrame header at `offset`.
 * @param {Uint8Array} buf @param {number} offset
 * @returns {{ kid: bigint, ctr: bigint, len: number }}
 */
export function parseHeader(buf, offset = 0) {
  if (offset >= buf.length) throw new Error('short frame');
  const config = buf[offset];
  let pos = offset + 1;
  /** @param {boolean} extended @param {number} v */
  const field = (extended, v) => {
    if (!extended) return BigInt(v);
    const n = v + 1;
    if (pos + n > buf.length) throw new Error('short header');
    let x = 0n;
    for (let i = 0; i < n; i++) x = (x << 8n) | BigInt(buf[pos + i]);
    pos += n;
    return x;
  };
  const kid = field((config & 0x80) !== 0, (config >> 4) & 0x07);
  const ctr = field((config & 0x08) !== 0, config & 0x07);
  return { kid, ctr, len: pos - offset };
}

/**
 * Imports the base key (the epoch key that the host will later wrap per participant with HPKE).
 * @param {Uint8Array<ArrayBuffer>} raw
 */
export function importBaseKey(raw) {
  return subtle.importKey('raw', raw, 'HKDF', false, ['deriveBits']);
}

/**
 * RFC 9605 section 4.4.2 key schedule:
 *   secret = HKDF-Extract("", base_key)
 *   key    = HKDF-Expand(secret, "SFrame 1.0 Secret key "  || KID(u64) || suite(u16), Nk)
 *   salt   = HKDF-Expand(secret, "SFrame 1.0 Secret salt " || KID(u64) || suite(u16), Nn)
 * WebCrypto HKDF performs extract-then-expand; an empty salt equals the RFC 5869 default.
 * @param {CryptoKey} baseKey @param {bigint} kid
 * @returns {Promise<{ kid: bigint, key: CryptoKey, salt: Uint8Array }>}
 */
export async function deriveKeySalt(baseKey, kid) {
  /** @param {string} label */
  const info = (label) => {
    const l = enc.encode(label);
    const out = new Uint8Array(l.length + 10);
    out.set(l, 0);
    out.set(beBytes(kid, 8), l.length);
    out.set(beBytes(BigInt(CIPHER_SUITE), 2), l.length + 8);
    return out;
  };
  /** @param {string} label @param {number} bytes */
  const expand = async (label, bytes) =>
    new Uint8Array(
      await subtle.deriveBits(
        { name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: info(label) },
        baseKey,
        bytes * 8,
      ),
    );
  const keyBytes = await expand('SFrame 1.0 Secret key ', NK);
  const salt = await expand('SFrame 1.0 Secret salt ', NN);
  const key = await subtle.importKey('raw', keyBytes, 'AES-GCM', false, ['encrypt', 'decrypt']);
  keyBytes.fill(0);
  return { kid, key, salt };
}

/** nonce = salt XOR CTR (big-endian, Nn bytes). @param {Uint8Array} salt @param {bigint} ctr */
function nonce(salt, ctr) {
  const c = beBytes(ctr, NN);
  for (let i = 0; i < NN; i++) c[i] ^= salt[i];
  return c;
}

/** @param {Uint8Array<ArrayBuffer>} a @param {Uint8Array<ArrayBuffer>} b */
function concat(a, b) {
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}

/**
 * Encrypts one frame. Returns metadata || header || ciphertext || tag.
 * (KID, CTR) must never repeat for the same base key.
 * @param {{ kid: bigint, key: CryptoKey, salt: Uint8Array }} ks
 * @param {bigint} ctr @param {Uint8Array<ArrayBuffer>} metadata @param {Uint8Array<ArrayBuffer>} plaintext
 */
export async function encrypt(ks, ctr, metadata, plaintext) {
  const header = encodeHeader(ks.kid, ctr);
  const ct = new Uint8Array(
    await subtle.encrypt(
      { name: 'AES-GCM', iv: nonce(ks.salt, ctr), additionalData: concat(header, metadata), tagLength: 128 },
      ks.key,
      plaintext,
    ),
  );
  const out = new Uint8Array(metadata.length + header.length + ct.length);
  out.set(metadata, 0);
  out.set(header, metadata.length);
  out.set(ct, metadata.length + header.length);
  return out;
}

/**
 * Decrypts one frame whose first `metaLen` bytes are cleartext metadata.
 * Returns metadata || plaintext. Throws if the tag does not verify.
 * @param {(kid: bigint) => Promise<{ kid: bigint, key: CryptoKey, salt: Uint8Array }>} keyFor
 * @param {Uint8Array<ArrayBuffer>} frame @param {number} metaLen
 * @returns {Promise<{ data: Uint8Array, kid: bigint, ctr: bigint }>}
 */
export async function decrypt(keyFor, frame, metaLen) {
  const metadata = frame.subarray(0, metaLen);
  const { kid, ctr, len } = parseHeader(frame, metaLen);
  const header = frame.subarray(metaLen, metaLen + len);
  const ct = frame.subarray(metaLen + len);
  if (ct.length < TAG_LEN) throw new Error('short frame');
  const ks = await keyFor(kid);
  const pt = new Uint8Array(
    await subtle.decrypt(
      { name: 'AES-GCM', iv: nonce(ks.salt, ctr), additionalData: concat(header, metadata), tagLength: 128 },
      ks.key,
      ct,
    ),
  );
  return { data: concat(metadata, pt), kid, ctr };
}

/**
 * VP8 cleartext prefix, as in the WebRTC encoded-transform samples: keyframes keep the 10 byte
 * frame header (tag, start code, dimensions), delta frames the 3 byte frame tag (RFC 6386 9.1).
 * The SFU reads the keyframe bit from it, the receiving packetizer the frame type and size.
 * @param {Uint8Array} frame
 */
export function vp8PrefixLen(frame) {
  if (frame.length === 0) return 0;
  const want = (frame[0] & 0x01) === 0 ? 10 : 3;
  return Math.min(want, frame.length);
}

/** @param {string} hex */
export function fromHex(hex) {
  if (!/^([0-9a-f]{2})*$/i.test(hex)) throw new Error('bad hex');
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(2 * i, 2 * i + 2), 16);
  return out;
}

/** @param {Uint8Array} b */
export function toHex(b) {
  return Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
}
