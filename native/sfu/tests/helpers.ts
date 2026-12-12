import { expect, type Browser, type BrowserContext, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import path from 'node:path';

/** Fixed 16 byte test key (key distribution is out of scope for the prototype). */
export const TEST_KEY = '000102030405060708090a0b0c0d0e0f';
/** A different key for the negative test. */
export const WRONG_KEY = 'f0e0d0c0b0a090807060504030201000';
export const SFU = 'http://127.0.0.1:4422';

const root = path.resolve(import.meta.dirname, '..');
const exe = process.platform === 'win32' ? '.exe' : '';
export const SFRAME_CHECK = path.join(root, 'target', 'release', `sframe-check${exe}`);

export interface Participant {
  name: string;
  context: BrowserContext;
  page: Page;
  id: number;
  kid: string;
}

export interface JoinOptions {
  room: string;
  name: string;
  key?: string;
  e2ee?: boolean;
  debug?: boolean;
  mic?: boolean;
}

export async function join(browser: Browser, opts: JoinOptions): Promise<Participant> {
  const context = await browser.newContext({ permissions: ['camera', 'microphone'] });
  const page = await context.newPage();
  page.on('console', (m) => {
    if (m.type() === 'error' || m.type() === 'warning') console.log(`[${opts.name}] ${m.type()}: ${m.text()}`);
  });
  page.on('pageerror', (e) => console.log(`[${opts.name}] pageerror: ${e.message}`));
  const q = new URLSearchParams({ room: opts.room, name: opts.name });
  if (opts.e2ee === false) q.set('e2ee', '0');
  if (opts.debug !== false) q.set('debug', '1');
  if (opts.mic === false) q.set('mic', '0');
  // The key goes into the fragment: browsers never send it to the server.
  await page.goto(`/?${q}#key=${opts.key ?? TEST_KEY}`);
  await expect
    .poll(() => page.evaluate(() => (window as any).vc?.state.status), { timeout: 45_000 })
    .toBe('connected');
  const id = await page.evaluate(() => (window as any).vc.state.id as number);
  const kid = await page.evaluate(() => (window as any).vc.state.kid as string);
  return { name: opts.name, context, page, id, kid };
}

export interface RemoteInfo {
  publisher: string;
  frames: number;
  width: number;
  height: number;
  layer: string;
  msSinceLastFrame: number | null;
  hasAudio: boolean;
}

export function remotes(p: Participant): Promise<RemoteInfo[]> {
  return p.page.evaluate(() => (window as any).vc.remotes());
}

export function workerStats(p: Participant): Promise<any> {
  return p.page.evaluate(() => (window as any).vc.workerStats());
}

export function rtpStats(p: Participant): Promise<{ inbound: any[]; outbound: any[] }> {
  return p.page.evaluate(() => (window as any).vc.rtpStats());
}

/** Frames of every remote, keyed by publisher id. */
export async function frameCounts(p: Participant): Promise<Record<string, number>> {
  const out: Record<string, number> = {};
  for (const r of await remotes(p)) out[r.publisher] = r.frames;
  return out;
}

export async function leaveAll(ps: Participant[]) {
  for (const p of ps) {
    await p.page.evaluate(() => (window as any).vc.leave()).catch(() => {});
    await p.context.close().catch(() => {});
  }
}

export interface DecryptResult {
  ok: boolean;
  kid?: string;
  ctr?: string;
  sha256?: string;
  plainHex?: string;
  plainLen?: number;
  error?: string;
}

/** Decrypts frames with the independent Rust `sframe` crate (never with the SFU). */
export function sframeCheckDecrypt(
  keyHex: string,
  frames: { hex: string; metaLen: number }[],
  includePlain = false,
): DecryptResult[] {
  const out = execFileSync(SFRAME_CHECK, ['decrypt'], {
    input: JSON.stringify({ keyHex, frames, includePlain }),
    maxBuffer: 256 * 1024 * 1024,
  });
  return JSON.parse(out.toString()).results;
}

export function sframeCheckVectors(): any {
  return JSON.parse(execFileSync(SFRAME_CHECK, ['vectors']).toString());
}

export async function sfuJson(pathname: string): Promise<any> {
  const res = await fetch(SFU + pathname);
  if (!res.ok) throw new Error(`${pathname}: ${res.status}`);
  return res.json();
}

export function hexToBytes(hex: string): Uint8Array {
  return Uint8Array.from(Buffer.from(hex, 'hex'));
}

/** Shannon entropy (bits/byte) and chi-square against uniform for a set of byte arrays. */
export function byteStats(chunks: Uint8Array[]) {
  const hist = new Array<number>(256).fill(0);
  let total = 0;
  for (const c of chunks) {
    for (const b of c) hist[b]++;
    total += c.length;
  }
  let entropy = 0;
  let chi = 0;
  const expected = total / 256;
  for (const n of hist) {
    if (n > 0) {
      const p = n / total;
      entropy -= p * Math.log2(p);
    }
    chi += ((n - expected) * (n - expected)) / expected;
  }
  return { bytes: total, entropy, chiSquare: chi };
}
