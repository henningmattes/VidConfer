import { expect, test } from '@playwright/test';
import { createHash } from 'node:crypto';
import * as sframe from '../web/sframe.js';
import { hexToBytes, sframeCheckDecrypt, sframeCheckVectors } from './helpers';

// The browser code (web/sframe.js, WebCrypto) must agree byte for byte with the independent
// Rust `sframe` crate (RFC 9605) in both directions. Runs in Node, which has the same WebCrypto API.

test('web/sframe.js reproduces sframe crate vectors exactly', async () => {
  const v = sframeCheckVectors();
  expect(v.cipherSuite).toBe(sframe.CIPHER_SUITE);
  const base = await sframe.importBaseKey(hexToBytes(v.keyHex));
  for (const c of v.vectors) {
    const ks = await sframe.deriveKeySalt(base, BigInt(c.kid));
    const frame = await sframe.encrypt(ks, BigInt(c.ctr), hexToBytes(c.metaHex), hexToBytes(c.plainHex));
    expect(sframe.toHex(frame), `kid ${c.kid} ctr ${c.ctr}`).toBe(c.frameHex);

    const metaLen = c.metaHex.length / 2;
    const header = sframe.parseHeader(hexToBytes(c.frameHex), metaLen);
    expect(header.kid.toString()).toBe(c.kid);
    expect(header.ctr.toString()).toBe(c.ctr);
    const dec = await sframe.decrypt(() => Promise.resolve(ks), hexToBytes(c.frameHex), metaLen);
    expect(sframe.toHex(dec.data)).toBe(c.metaHex + c.plainHex);
  }
});

test('sframe crate decrypts frames from web/sframe.js; wrong key and tampering fail', async () => {
  const key = '000102030405060708090a0b0c0d0e0f';
  const base = await sframe.importBaseKey(hexToBytes(key));
  const ks = await sframe.deriveKeySalt(base, 0x4242n);
  const frames: { hex: string; metaLen: number }[] = [];
  const hashes: string[] = [];
  for (let i = 0; i < 20; i++) {
    const plain = new Uint8Array(50 + i * 37).map((_, j) => (j * 31 + i) & 0xff);
    plain[0] = i % 5 === 0 ? 0x50 : 0x31; // VP8 frame tag: keyframe every 5th
    const metaLen = sframe.vp8PrefixLen(plain);
    const enc = await sframe.encrypt(ks, BigInt(1000 + i), plain.subarray(0, metaLen), plain.subarray(metaLen));
    frames.push({ hex: sframe.toHex(enc), metaLen });
    hashes.push(createHash('sha256').update(plain).digest('hex'));
  }
  const ok = sframeCheckDecrypt(key, frames);
  expect(ok.map((r) => r.ok)).toEqual(frames.map(() => true));
  expect(ok.map((r) => r.sha256)).toEqual(hashes);
  expect(ok.map((r) => r.kid)).toEqual(frames.map(() => String(0x4242)));

  const wrong = sframeCheckDecrypt('f0e0d0c0b0a090807060504030201000', frames);
  expect(wrong.every((r) => !r.ok)).toBe(true);

  const tampered = frames.map((f) => {
    const b = hexToBytes(f.hex);
    b[0] ^= 0x02; // flip a bit in the cleartext (authenticated) VP8 prefix
    return { hex: sframe.toHex(b), metaLen: f.metaLen };
  });
  expect(sframeCheckDecrypt(key, tampered).every((r) => !r.ok)).toBe(true);
});
