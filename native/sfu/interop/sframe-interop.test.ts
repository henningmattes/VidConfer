// The browser's SFrame code (packages/protocol/sframe.ts, Web Crypto) must agree byte for
// byte with the independent Rust `sframe` crate (RFC 9605) in both directions. Node has
// the same Web Crypto API. Needs the release build of `sframe-check`:
//   cargo build --release --locked --manifest-path native/sfu/Cargo.toml -p sframe-check
//   node --import tsx --test native/sfu/interop/sframe-interop.test.ts
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import path from 'node:path';
import * as sframe from '../../../packages/protocol/sframe.ts';

const target = process.env.CARGO_TARGET_DIR || path.join(import.meta.dirname, '..', 'target');
const check = path.join(
  target,
  'release',
  `sframe-check${process.platform === 'win32' ? '.exe' : ''}`,
);
const run = (args: string[], input?: object) =>
  JSON.parse(
    execFileSync(check, args, {
      input: input ? JSON.stringify(input) : undefined,
      maxBuffer: 64 * 1024 * 1024,
    }).toString(),
  );
const decryptWithCrate = (keyHex: string, frames: { hex: string; metaLen: number }[]) =>
  run(['decrypt'], { keyHex, frames, includePlain: false }).results as {
    ok: boolean;
    sha256?: string;
    kid?: string;
  }[];

test('sframe.ts reproduces the sframe crate vectors exactly', async () => {
  const v = run(['vectors']);
  assert.equal(v.cipherSuite, sframe.CIPHER_SUITE);
  const base = await sframe.importBaseKey(sframe.fromHex(v.keyHex));
  for (const c of v.vectors) {
    const ks = await sframe.deriveKeySalt(base, BigInt(c.kid));
    const frame = await sframe.encrypt(
      ks,
      BigInt(c.ctr),
      sframe.fromHex(c.metaHex),
      sframe.fromHex(c.plainHex),
    );
    assert.equal(sframe.toHex(frame), c.frameHex, `kid ${c.kid} ctr ${c.ctr}`);
    const metaLen = c.metaHex.length / 2;
    const header = sframe.parseHeader(sframe.fromHex(c.frameHex), metaLen);
    assert.equal(header.kid.toString(), c.kid);
    assert.equal(header.ctr.toString(), c.ctr);
    const dec = await sframe.decrypt(() => ks, sframe.fromHex(c.frameHex), metaLen);
    assert.equal(sframe.toHex(dec.data), c.metaHex + c.plainHex);
  }
});

test('the sframe crate decrypts frames of sframe.ts; wrong key and tampering fail', async () => {
  const key = '000102030405060708090a0b0c0d0e0f';
  const ks = await sframe.deriveKeySalt(await sframe.importBaseKey(sframe.fromHex(key)), 0x4242n);
  const frames: { hex: string; metaLen: number }[] = [];
  const hashes: string[] = [];
  for (let i = 0; i < 20; i++) {
    const plain = new Uint8Array(50 + i * 37).map((_, j) => (j * 31 + i) & 0xff);
    plain[0] = i % 5 === 0 ? 0x50 : 0x31; // VP8 frame tag: keyframe every 5th
    const metaLen = sframe.vp8PrefixLen(plain);
    const enc = await sframe.encrypt(
      ks,
      BigInt(1000 + i),
      plain.subarray(0, metaLen),
      plain.subarray(metaLen),
    );
    frames.push({ hex: sframe.toHex(enc), metaLen });
    hashes.push(createHash('sha256').update(plain).digest('hex'));
  }
  const ok = decryptWithCrate(key, frames);
  assert.deepEqual(
    ok.map((r) => r.ok),
    frames.map(() => true),
  );
  assert.deepEqual(
    ok.map((r) => r.sha256),
    hashes,
  );
  assert.deepEqual(
    ok.map((r) => r.kid),
    frames.map(() => String(0x4242)),
  );
  assert.ok(decryptWithCrate('f0e0d0c0b0a090807060504030201000', frames).every((r) => !r.ok));
  const tampered = frames.map((f) => {
    const b = sframe.fromHex(f.hex);
    b[0] ^= 0x02; // a bit of the readable, authenticated VP8 prefix
    return { hex: sframe.toHex(b), metaLen: f.metaLen };
  });
  assert.ok(decryptWithCrate(key, tampered).every((r) => !r.ok));
});
