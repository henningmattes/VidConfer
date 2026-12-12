import { expect, test } from '@playwright/test';
import { createHash } from 'node:crypto';
import {
  byteStats,
  frameCounts,
  hexToBytes,
  join,
  leaveAll,
  remotes,
  rtpStats,
  sframeCheckDecrypt,
  sfuJson,
  TEST_KEY,
  WRONG_KEY,
  workerStats,
  type Participant,
} from './helpers';

const unique = (prefix: string) => `${prefix}-${Date.now().toString(36)}`;

async function expectRemotesDecoding(p: Participant, count: number, minFrames = 30) {
  await expect
    .poll(async () => (await remotes(p)).filter((r) => r.frames >= minFrames).length, {
      message: `${p.name} decodes ${count} remote videos`,
      timeout: 60_000,
    })
    .toBe(count);
}

test('(a) three participants see and hear each other through the SFU, SFrame end to end', async ({ browser }) => {
  const room = unique('three');
  const ps: Participant[] = [];
  try {
    for (const name of ['anna', 'ben', 'cara']) ps.push(await join(browser, { room, name }));

    for (const p of ps) await expectRemotesDecoding(p, 2);

    // Frames keep progressing for every remote of every participant.
    const before = await Promise.all(ps.map(frameCounts));
    await ps[0].page.waitForTimeout(3000);
    const after = await Promise.all(ps.map(frameCounts));
    for (let i = 0; i < ps.length; i++) {
      const others = ps.filter((_, j) => j !== i).map((o) => String(o.id));
      expect(Object.keys(after[i]).sort()).toEqual(others.sort());
      for (const pub of others) {
        expect(after[i][pub] - before[i][pub], `${ps[i].name} <- ${pub} progressing`).toBeGreaterThan(30);
      }
    }

    for (const p of ps) {
      // Audio: decrypted Opus frames reach the decoder and carry signal energy (fake device beep).
      const { inbound } = await rtpStats(p);
      const audio = inbound.filter((s) => s.kind === 'audio');
      expect(audio.length, `${p.name} audio streams`).toBe(2);
      for (const a of audio) {
        expect(a.packetsReceived).toBeGreaterThan(100);
        expect(a.totalSamplesReceived).toBeGreaterThan(48_000);
        expect(a.totalAudioEnergy, `${p.name} audio energy from ${a.publisher}`).toBeGreaterThan(0);
      }
      const video = inbound.filter((s) => s.kind === 'video');
      expect(video.length).toBe(2);
      for (const v of video) expect(v.framesDecoded).toBeGreaterThan(60);

      const w = await workerStats(p);
      expect(w.encrypted.audio).toBeGreaterThan(100);
      expect(w.encrypted.video).toBeGreaterThan(100);
      expect(w.decrypted.audio).toBeGreaterThan(100);
      expect(w.decrypted.video).toBeGreaterThan(100);
      expect(w.decryptFailed).toEqual({ audio: 0, video: 0 });
      console.log(`${p.name}: worker ${JSON.stringify({ enc: w.encrypted, dec: w.decrypted, fail: w.decryptFailed })}`);
    }

    // Leaving: the SFU stops the m-lines of the departed publisher for the others.
    const cara = ps.pop()!;
    await leaveAll([cara]);
    for (const p of ps) {
      await expect
        .poll(async () => (await remotes(p)).map((r) => r.publisher), { timeout: 20_000 })
        .toEqual(ps.filter((o) => o !== p).map((o) => String(o.id)));
    }
    const before2 = await Promise.all(ps.map(frameCounts));
    await ps[0].page.waitForTimeout(1500);
    const after2 = await Promise.all(ps.map(frameCounts));
    for (let i = 0; i < ps.length; i++) {
      for (const pub of Object.keys(after2[i])) expect(after2[i][pub]).toBeGreaterThan(before2[i][pub]);
    }
  } finally {
    await leaveAll(ps);
  }
});

test('(a2) subscribers get the low simulcast layer by default and switch to the high layer on request', async ({
  browser,
}) => {
  const room = unique('simulcast');
  const ps: Participant[] = [];
  try {
    for (const name of ['dora', 'emil']) ps.push(await join(browser, { room, name }));
    const [dora, emil] = ps;
    await expectRemotesDecoding(dora, 1);

    // The publisher really sends two layers.
    await expect
      .poll(async () => {
        const { outbound } = await rtpStats(emil);
        return outbound
          .filter((s) => s.kind === 'video' && s.framesEncoded > 0)
          .map((s) => `${s.rid}:${s.frameWidth}`)
          .sort();
      })
      .toEqual(['h:640', 'l:320']);

    const low = (await remotes(dora))[0];
    expect(low.width).toBe(320);

    await dora.page.evaluate((pub) => (window as any).vc.requestLayer(pub, 'h'), String(emil.id));
    await expect.poll(async () => (await remotes(dora))[0].width, { timeout: 20_000 }).toBe(640);
    const f1 = (await remotes(dora))[0].frames;
    await dora.page.waitForTimeout(2000);
    expect((await remotes(dora))[0].frames - f1).toBeGreaterThan(20);

    await dora.page.evaluate((pub) => (window as any).vc.requestLayer(pub, 'l'), String(emil.id));
    await expect.poll(async () => (await remotes(dora))[0].width, { timeout: 20_000 }).toBe(320);
    expect((await workerStats(dora)).decryptFailed).toEqual({ audio: 0, video: 0 });
    // The SFU publishes its counters once per second.
    await expect.poll(async () => (await sfuJson('/debug/stats')).layerSwitches).toBeGreaterThanOrEqual(2);
  } finally {
    await leaveAll(ps);
  }
});

test('(b) a participant with the wrong key cannot decode anything, and nobody decodes it', async ({ browser }) => {
  const room = unique('wrongkey');
  const ps: Participant[] = [];
  try {
    const fiona = await join(browser, { room, name: 'fiona' });
    const gero = await join(browser, { room, name: 'gero' });
    const mallory = await join(browser, { room, name: 'mallory', key: WRONG_KEY });
    ps.push(fiona, gero, mallory);

    // The correct-key participants decode each other ...
    await expect
      .poll(async () => (await frameCounts(fiona))[String(gero.id)] ?? 0, { timeout: 60_000 })
      .toBeGreaterThan(60);
    await expect
      .poll(async () => (await frameCounts(gero))[String(fiona.id)] ?? 0, { timeout: 60_000 })
      .toBeGreaterThan(60);
    // ... while mallory receives their encrypted media for a while.
    await expect
      .poll(async () => (await workerStats(mallory)).decryptFailed.video, { timeout: 30_000 })
      .toBeGreaterThan(100);
    await mallory.page.waitForTimeout(3000);

    const m = await workerStats(mallory);
    expect(m.decrypted).toEqual({ audio: 0, video: 0 });
    expect(m.decryptFailed.audio).toBeGreaterThan(100);
    for (const r of await remotes(mallory)) expect(r.frames, `mallory <- ${r.publisher}`).toBe(0);
    const mIn = (await rtpStats(mallory)).inbound;
    expect(mIn.filter((s) => s.kind === 'video' && s.packetsReceived > 100).length).toBe(2);
    for (const s of mIn.filter((s) => s.kind === 'video')) expect(s.framesDecoded ?? 0).toBe(0);
    for (const s of mIn.filter((s) => s.kind === 'audio')) expect(s.totalAudioEnergy ?? 0).toBe(0);

    for (const p of [fiona, gero]) {
      const w = await workerStats(p);
      const fromMallory = w.perPublisher[String(mallory.id)];
      expect(fromMallory.audio + fromMallory.video, `${p.name} decrypted nothing from mallory`).toBe(0);
      expect(fromMallory.failed).toBeGreaterThan(100);
      expect((await frameCounts(p))[String(mallory.id)] ?? 0).toBe(0);
    }
    console.log(`mallory worker: ${JSON.stringify({ dec: m.decrypted, fail: m.decryptFailed })}`);
  } finally {
    await leaveAll(ps);
  }
});

interface Sample {
  keyframe: boolean;
  prefixLen: number;
  kid: number | null;
  ctr: number | null;
  len: number;
  hex: string;
}

test('(c) the SFU only ever sees ciphertext: its frame samples decrypt (outside the SFU) to what the senders encoded', async ({
  browser,
}) => {
  const room = unique('cipher');
  const ps: Participant[] = [];
  try {
    for (const name of ['hanna', 'ivo']) ps.push(await join(browser, { room, name }));
    for (const p of ps) await expectRemotesDecoding(p, 1, 60);
    await ps[0].page.waitForTimeout(2000);

    const report = await sfuJson('/debug/inspect');
    const ids = new Set(ps.map((p) => p.id));
    const tracks = report.tracks.filter((t: any) => ids.has(t.publisher));
    // audio + two video layers per publisher
    expect(tracks.length).toBe(6);

    const dumps = new Map<number, any>();
    for (const p of ps) dumps.set(p.id, await p.page.evaluate(() => (window as any).vc.debugDump()));

    const frames: { hex: string; metaLen: number }[] = [];
    const meta: { publisher: number; sample: Sample; kind: string }[] = [];
    for (const t of tracks) {
      const p = ps.find((x) => x.id === t.publisher)!;
      // Every frame the SFU saw had a well-formed SFrame header right after the cleartext prefix,
      // carrying the sender's KID.
      expect(t.sframeHeaderBad, `${t.kind} ${t.rid}`).toBe(0);
      expect(t.sframeHeaderOk).toBe(t.frames);
      expect(t.kids).toEqual([Number(p.kid)]);
      // Remainder is statistically indistinguishable from random bytes (chi-square with 255
      // degrees of freedom: 255 +- 23 for random data; the plaintext control run gives > 5000).
      expect(t.bodyEntropyBitsPerByte).toBeGreaterThan(7.95);
      expect(t.bodyChiSquare).toBeLessThan(450);
      console.log(
        `SFU view ${p.name} ${t.kind}${t.rid ? ' ' + t.rid : ''}: ${t.frames} frames, ${t.keyframes} keyframes, ` +
          `body ${t.bodyBytes} B, entropy ${t.bodyEntropyBitsPerByte.toFixed(4)} bit/B, chi2 ${t.bodyChiSquare.toFixed(1)}`,
      );
      for (const s of t.samples as Sample[]) {
        frames.push({ hex: s.hex, metaLen: s.prefixLen });
        meta.push({ publisher: t.publisher, sample: s, kind: t.kind });
      }
    }
    for (const pub of report.publishers.filter((x: any) => ids.has(x.publisher))) {
      // No (KID, CTR) pair, i.e. no AES-GCM nonce, was ever used twice.
      expect(pub.duplicateKidCtr).toBe(0);
    }
    expect(frames.length).toBeGreaterThan(50);

    // Decrypt the SFU's samples with the independent sframe crate and the test key.
    const res = sframeCheckDecrypt(TEST_KEY, frames).map((r, i) => ({ ...r, ...meta[i] }));
    const failed = res.filter((r) => !r.ok);
    expect(failed, JSON.stringify(failed.slice(0, 3))).toEqual([]);
    let matched = 0;
    for (const r of res) {
      const sent = dumps.get(r.publisher).sent[r.ctr!];
      expect(sent, `sender recorded CTR ${r.ctr}`).toBeTruthy();
      // The decrypted frame is exactly the encoded frame the sending browser produced.
      expect(r.sha256).toBe(sent.sha256);
      expect(sent.kind).toBe(r.kind);
      // What the SFU held is not that frame.
      expect(createHash('sha256').update(hexToBytes(r.sample.hex)).digest('hex')).not.toBe(sent.sha256);
      matched++;
    }
    // With the wrong key nothing decrypts.
    expect(sframeCheckDecrypt(WRONG_KEY, frames).filter((r) => r.ok)).toEqual([]);

    // No 8-byte window of the plaintext payload (after the cleartext prefix) occurs in what the SFU saw.
    const plains = sframeCheckDecrypt(TEST_KEY, frames, true).map((r) => r.plainHex!);
    let windows = 0;
    let leaks = 0;
    const plainBodies: Uint8Array[] = [];
    const cipherBodies: Uint8Array[] = [];
    for (let i = 0; i < plains.length; i++) {
      const seenBody = hexToBytes(frames[i].hex).subarray(frames[i].metaLen);
      const body = hexToBytes(plains[i]).subarray(frames[i].metaLen);
      plainBodies.push(body);
      cipherBodies.push(seenBody);
      const seenWindows = new Set<string>();
      for (let o = 0; o + 8 <= seenBody.length; o++) seenWindows.add(Buffer.from(seenBody.subarray(o, o + 8)).toString('hex'));
      for (let o = 0; o + 8 <= body.length; o++) {
        windows++;
        if (seenWindows.has(Buffer.from(body.subarray(o, o + 8)).toString('hex'))) leaks++;
      }
    }
    expect(windows).toBeGreaterThan(1000);
    expect(leaks).toBe(0);
    const ps1 = byteStats(plainBodies);
    const cs1 = byteStats(cipherBodies);
    console.log(
      `${matched} SFU samples decrypted to sender plaintext; plaintext windows checked ${windows}, leaks ${leaks}; ` +
        `same frames: plaintext entropy ${ps1.entropy.toFixed(3)} chi2 ${ps1.chiSquare.toFixed(0)} | ` +
        `SFU view entropy ${cs1.entropy.toFixed(3)} chi2 ${cs1.chiSquare.toFixed(0)} (${cs1.bytes} B)`,
    );
  } finally {
    await leaveAll(ps);
  }
});

test('(c2) control without E2EE: the same inspection does see the senders\' plaintext frames', async ({ browser }) => {
  const room = unique('plain');
  const ps: Participant[] = [];
  try {
    for (const name of ['jana', 'kai']) ps.push(await join(browser, { room, name, e2ee: false }));
    for (const p of ps) await expectRemotesDecoding(p, 1, 60);
    const report = await sfuJson('/debug/inspect');
    const ids = new Set(ps.map((p) => p.id));
    const tracks = report.tracks.filter((t: any) => ids.has(t.publisher));
    let samples = 0;
    let plainSeen = 0;
    for (const t of tracks) {
      const sent = (await ps.find((p) => p.id === t.publisher)!.page.evaluate(() => (window as any).vc.debugDump()))
        .sent;
      const hashes = new Set(Object.values(sent).map((s: any) => s.sha256));
      for (const s of t.samples as Sample[]) {
        samples++;
        if (hashes.has(createHash('sha256').update(hexToBytes(s.hex)).digest('hex'))) plainSeen++;
      }
      if (t.kind === 'video') {
        console.log(
          `control ${t.kind} ${t.rid}: entropy ${t.bodyEntropyBitsPerByte.toFixed(4)} chi2 ${t.bodyChiSquare.toFixed(1)}`,
        );
      }
    }
    expect(samples).toBeGreaterThan(50);
    // Nearly every sampled frame is byte-identical to a plaintext frame the sender encoded
    // (only the hash window of the sender's first frames limits this).
    expect(plainSeen / samples).toBeGreaterThan(0.9);
    console.log(`control: ${plainSeen}/${samples} SFU samples equal sender plaintext frames`);
  } finally {
    await leaveAll(ps);
  }
});
