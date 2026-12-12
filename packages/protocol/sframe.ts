// SFrame (RFC 9605) with cipher suite AES_128_GCM_SHA256_128 (0x0004) on Web Crypto.
// Works in browser windows, workers and Node.js (globalThis.crypto.subtle).
//
// Frame layout, identical to the view API of the independent `sframe` crate (checked by
// native/sfu/crates/sframe-check):
//
//   | metadata (cleartext, authenticated) | SFrame header | ciphertext | 16 byte tag |
//
// AAD = header || metadata (RFC 9605 section 4.4.3). For VP8 the metadata is the codec's
// cleartext prefix that the SFU and the receiving packetizer need (keyframe bit, size).

export const CIPHER_SUITE = 0x0004;
const NK = 16; // key bytes
const NN = 12; // nonce bytes
export const TAG_LEN = 16;

const enc = new TextEncoder();
const subtle = () => globalThis.crypto.subtle;

export interface SenderKey {
  kid: bigint;
  key: CryptoKey;
  salt: Uint8Array;
}

function beBytes(v: bigint, n: number): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(n);
  for (let i = n - 1; i >= 0; i--) {
    out[i] = Number(v & 0xffn);
    v >>= 8n;
  }
  return out;
}

// Minimal big-endian length of a value, 1..8.
function minLen(v: bigint): number {
  let n = 1;
  while (n < 8 && v >= 1n << BigInt(8 * n)) n++;
  return n;
}

// Encodes the SFrame header (RFC 9605 section 4.3).
export function encodeHeader(kid: bigint, ctr: bigint): Uint8Array<ArrayBuffer> {
  if (kid < 0n || ctr < 0n || kid >= 1n << 64n || ctr >= 1n << 64n)
    throw new RangeError('KID/CTR out of range');
  const parts: Uint8Array[] = [];
  let config = 0;
  if (kid < 8n) config |= Number(kid) << 4;
  else {
    const n = minLen(kid);
    config |= 0x80 | ((n - 1) << 4);
    parts.push(beBytes(kid, n));
  }
  if (ctr < 8n) config |= Number(ctr);
  else {
    const n = minLen(ctr);
    config |= 0x08 | (n - 1);
    parts.push(beBytes(ctr, n));
  }
  const out = new Uint8Array(1 + parts.reduce((s, p) => s + p.length, 0));
  out[0] = config;
  let pos = 1;
  for (const p of parts) {
    out.set(p, pos);
    pos += p.length;
  }
  return out;
}

// Parses an SFrame header at `offset`.
export function parseHeader(
  buf: Uint8Array,
  offset = 0,
): { kid: bigint; ctr: bigint; len: number } {
  if (offset >= buf.length) throw new Error('short frame');
  const config = buf[offset];
  let pos = offset + 1;
  const field = (extended: boolean, v: number) => {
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

export function importBaseKey(raw: Uint8Array): Promise<CryptoKey> {
  return subtle().importKey('raw', raw as BufferSource, 'HKDF', false, ['deriveBits']);
}

// RFC 9605 section 4.4.2 key schedule:
//   secret = HKDF-Extract("", base_key)
//   key    = HKDF-Expand(secret, "SFrame 1.0 Secret key "  || KID(u64) || suite(u16), Nk)
//   salt   = HKDF-Expand(secret, "SFrame 1.0 Secret salt " || KID(u64) || suite(u16), Nn)
// Web Crypto HKDF performs extract-then-expand; an empty salt equals the RFC 5869 default.
export async function deriveKeySalt(baseKey: CryptoKey, kid: bigint): Promise<SenderKey> {
  const info = (label: string) => {
    const l = enc.encode(label);
    const out = new Uint8Array(l.length + 10);
    out.set(l, 0);
    out.set(beBytes(kid, 8), l.length);
    out.set(beBytes(BigInt(CIPHER_SUITE), 2), l.length + 8);
    return out;
  };
  const expand = async (label: string, bytes: number) =>
    new Uint8Array(
      await subtle().deriveBits(
        { name: 'HKDF', hash: 'SHA-256', salt: new Uint8Array(0), info: info(label) },
        baseKey,
        bytes * 8,
      ),
    );
  const keyBytes = await expand('SFrame 1.0 Secret key ', NK);
  const salt = await expand('SFrame 1.0 Secret salt ', NN);
  const key = await subtle().importKey('raw', keyBytes, 'AES-GCM', false, ['encrypt', 'decrypt']);
  keyBytes.fill(0);
  return { kid, key, salt };
}

// nonce = salt XOR CTR (big-endian, Nn bytes).
function nonce(salt: Uint8Array, ctr: bigint) {
  const c = beBytes(ctr, NN);
  for (let i = 0; i < NN; i++) c[i] ^= salt[i];
  return c;
}

function concat(a: Uint8Array, b: Uint8Array): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(a.length + b.length);
  out.set(a, 0);
  out.set(b, a.length);
  return out;
}

// Encrypts one frame. Returns metadata || header || ciphertext || tag.
// (KID, CTR) must never repeat for the same base key.
export async function encrypt(
  ks: SenderKey,
  ctr: bigint,
  metadata: Uint8Array,
  plaintext: Uint8Array,
): Promise<Uint8Array<ArrayBuffer>> {
  const header = encodeHeader(ks.kid, ctr);
  const ct = new Uint8Array(
    await subtle().encrypt(
      {
        name: 'AES-GCM',
        iv: nonce(ks.salt, ctr),
        additionalData: concat(header, metadata),
        tagLength: 128,
      },
      ks.key,
      plaintext as BufferSource,
    ),
  );
  const out = new Uint8Array(metadata.length + header.length + ct.length);
  out.set(metadata, 0);
  out.set(header, metadata.length);
  out.set(ct, metadata.length + header.length);
  return out;
}

// Decrypts one frame whose first `metaLen` bytes are cleartext metadata. Returns
// metadata || plaintext. Throws if the key is unknown or the tag does not verify.
export async function decrypt(
  keyFor: (kid: bigint) => Promise<SenderKey> | SenderKey | undefined,
  frame: Uint8Array,
  metaLen: number,
): Promise<{ data: Uint8Array<ArrayBuffer>; kid: bigint; ctr: bigint }> {
  const metadata = frame.subarray(0, metaLen);
  const { kid, ctr, len } = parseHeader(frame, metaLen);
  const header = frame.subarray(metaLen, metaLen + len);
  const ct = frame.subarray(metaLen + len);
  if (ct.length < TAG_LEN) throw new Error('short frame');
  const ks = await keyFor(kid);
  if (!ks) throw new Error('unknown key');
  const pt = new Uint8Array(
    await subtle().decrypt(
      {
        name: 'AES-GCM',
        iv: nonce(ks.salt, ctr),
        additionalData: concat(header, metadata),
        tagLength: 128,
      },
      ks.key,
      ct as BufferSource,
    ),
  );
  return { data: concat(metadata, pt), kid, ctr };
}

// VP8 cleartext prefix, as in the WebRTC encoded-transform samples: keyframes keep the 10
// byte frame header (tag, start code, dimensions), delta frames the 3 byte frame tag
// (RFC 6386 9.1). The SFU reads the keyframe bit, the receiving packetizer type and size.
export function vp8PrefixLen(frame: Uint8Array): number {
  if (frame.length === 0) return 0;
  const want = (frame[0] & 0x01) === 0 ? 10 : 3;
  return Math.min(want, frame.length);
}

// Replay protection per KID (RFC 9605 section 9.3 leaves it to the application): a counter
// is accepted once, and only if it is not older than the window below the highest seen.
export class ReplayWindow {
  private highest = -1n;
  private seen = new Set<bigint>();
  constructor(private readonly size = 512n) {}
  check(ctr: bigint): boolean {
    if (ctr + this.size <= this.highest) return false;
    if (this.seen.has(ctr)) return false;
    return true;
  }
  // Call only after the frame was authenticated.
  accept(ctr: bigint) {
    this.seen.add(ctr);
    if (ctr > this.highest) {
      this.highest = ctr;
      for (const c of this.seen) if (c + this.size <= ctr) this.seen.delete(c);
    }
  }
}

export function fromHex(hex: string): Uint8Array<ArrayBuffer> {
  if (!/^([0-9a-f]{2})*$/i.test(hex)) throw new Error('bad hex');
  const out = new Uint8Array(hex.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(hex.slice(2 * i, 2 * i + 2), 16);
  return out;
}

export function toHex(b: Uint8Array): string {
  return Array.from(b, (x) => x.toString(16).padStart(2, '0')).join('');
}
