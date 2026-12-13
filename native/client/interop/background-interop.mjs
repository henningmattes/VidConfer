// Background replacement of the native client against the real web app: the browser host
// (Chromium via Playwright) watches the native participant's video while vidconfer-headless
// sends its synthetic test pattern (saturated colour bars) with a picture of a person
// (tests/fixtures/astronaut.png) drawn in, replaced by the colour "Himmel" (#b9cfdf).
//
//   node native/client/interop/background-interop.mjs [--port 4867] [--repo PATH]
//        [--headless-bin PATH] [--headed]
//
// Checks, sampling the received video every 250 ms in the browser:
// - while the segmentation model is held back (--model-delay), only the neutral placeholder
//   (#183735) arrives, never the test pattern;
// - with the model ready, the background is the chosen colour, without any colour bar, and the
//   person is still there;
// - after the native side switches to "Nicht ersetzen" (background=none), the colour bars
//   arrive: the check above is able to see the raw picture;
// - the native report counts placeholder and composed frames and raw frames only after the
//   switch.
// Writes artifacts to native/client/interop/artifacts and exits non-zero if a check fails.
import { spawn } from 'node:child_process';
import { createWriteStream, existsSync } from 'node:fs';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';
import { chromium } from '@playwright/test';

const here = dirname(fileURLToPath(import.meta.url));
const workspace = resolve(here, '..');
const option = (name, fallback) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : fallback;
};
const repo = resolve(option('repo', resolve(workspace, '../..')));
const artifacts = resolve(here, 'artifacts');
const port = Number(option('port', '4867'));
if (!(port >= 4861 && port <= 4899)) throw new Error('Only ports 4861-4899 may be used.');
const dataDir = resolve(here, `server-data-${port}`);
const origin = `http://localhost:${port}`;
const targetDir = process.env.CARGO_TARGET_DIR || resolve(workspace, 'target');
const headlessBin =
  (option('headless-bin') && resolve(option('headless-bin'))) ||
  [resolve(targetDir, 'release/vidconfer-headless.exe'), resolve(targetDir, 'debug/vidconfer-headless.exe')].find((p) =>
    existsSync(p),
  );
if (!headlessBin) throw new Error('Build first: cargo build --release -p vidconfer-core --bin vidconfer-headless');
const NATIVE = 'Windows-Test';
const SKY = [0xb9, 0xcf, 0xdf];
const PLACEHOLDER = [0x18, 0x37, 0x35];
const MODEL_DELAY = 14;
const SWITCH_AFTER = 18;

const log = (...a) => console.log(`[background ${new Date().toISOString().slice(11, 23)}]`, ...a);
const checks = [];
const check = (name, ok, detail = '') => {
  checks.push({ name, ok: !!ok, detail: String(detail) });
  log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail ? ` - ${detail}` : ''}`);
};

function portInUse(p) {
  return new Promise((done) => {
    const socket = createConnection({ host: '127.0.0.1', port: p });
    socket.once('connect', () => (socket.destroy(), done(true)));
    socket.once('error', () => done(false));
  });
}

async function startServer() {
  if (await portInUse(port)) throw new Error(`Port ${port} is already in use.`);
  if (!existsSync(resolve(repo, 'dist/server/apps/server/index.js'))) throw new Error(`Build the app in ${repo} first (npm run build).`);
  await rm(dataDir, { recursive: true, force: true });
  await mkdir(dataDir, { recursive: true });
  const server = spawn(process.execPath, ['dist/server/apps/server/index.js'], {
    cwd: repo,
    env: { ...process.env, PORT: String(port), HOST: '127.0.0.1', ALLOWED_ORIGIN: origin, DATA_DIR: dataDir, STUN_URLS: '' },
    stdio: 'ignore',
  });
  process.once('exit', () => server.exitCode === null && server.kill());
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${origin}/api/health`)).ok) return server;
    } catch {
      /* not up yet */
    }
    await sleep(200);
  }
  server.kill();
  throw new Error('Server did not become healthy.');
}

// The host's camera: a plain moving picture, so the browser side needs no camera.
function instrument({ image }) {
  const getUserMedia = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
  navigator.mediaDevices.getUserMedia = async (constraints) => {
    if (!constraints?.video) return getUserMedia(constraints);
    const picture = new Image();
    picture.src = image;
    await picture.decode();
    const canvas = Object.assign(document.createElement('canvas'), { width: 1280, height: 720 });
    const c = canvas.getContext('2d');
    const start = performance.now();
    setInterval(() => {
      c.fillStyle = '#6d7f8c';
      c.fillRect(0, 0, 1280, 720);
      c.drawImage(picture, Math.sin((performance.now() - start) / 700) * 220, 0, 1280, 720);
    }, 50);
    return canvas.captureStream(20);
  };
}

const tileSelector = '.camera-gallery .video-tile:not(.is-self)';

// One measurement of the native participant's picture as the browser shows it.
function measure(video) {
  if (!video.videoWidth) return null;
  const w = video.videoWidth;
  const h = video.videoHeight;
  const canvas = Object.assign(document.createElement('canvas'), { width: w, height: h });
  const c = canvas.getContext('2d', { willReadFrequently: true });
  c.drawImage(video, 0, 0);
  const data = c.getImageData(0, 0, w, h).data;
  // Top band (12 %): only background in the source; the person stands bottom centre.
  const band = Math.max(4, Math.floor(h * 0.12));
  let sum = [0, 0, 0];
  let saturatedTop = 0;
  let saturatedAll = 0;
  let n = 0;
  for (let y = 0; y < h; y += 2)
    for (let x = 0; x < w; x += 2) {
      const i = (y * w + x) * 4;
      const r = data[i];
      const g = data[i + 1];
      const b = data[i + 2];
      const saturated = Math.max(r, g, b) - Math.min(r, g, b) > 90;
      if (saturated) saturatedAll++;
      if (y < band) {
        sum[0] += r;
        sum[1] += g;
        sum[2] += b;
        n++;
        if (saturated) saturatedTop++;
      }
    }
  // Spread of the luminance in the bottom centre, where the person is.
  let lo = 255;
  let hi = 0;
  for (let y = Math.floor(h * 0.45); y < h * 0.95; y += 3)
    for (let x = Math.floor(w * 0.4); x < w * 0.6; x += 3) {
      const i = (y * w + x) * 4;
      const l = 0.299 * data[i] + 0.587 * data[i + 1] + 0.114 * data[i + 2];
      lo = Math.min(lo, l);
      hi = Math.max(hi, l);
    }
  return {
    at: Date.now(),
    width: w,
    height: h,
    top: sum.map((s) => Math.round(s / n)),
    saturatedTop: saturatedTop / n,
    saturatedAll: saturatedAll / ((Math.ceil(h / 2) * Math.ceil(w / 2)) || 1),
    personSpread: Math.round(hi - lo),
  };
}

const near = (a, b, tolerance) => a.every((v, i) => Math.abs(v - b[i]) <= tolerance);

await mkdir(artifacts, { recursive: true });
const server = await startServer();
const browser = await chromium.launch({
  headless: !process.argv.includes('--headed'),
  args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'],
});
let native;
let report = {};
const samples = [];
try {
  const personPath = resolve(repo, 'tests/fixtures/astronaut.png');
  const image = `data:image/png;base64,${(await readFile(personPath)).toString('base64')}`;
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image });
  const page = await context.newPage();
  await page.goto(`${origin}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
  await page.locator('#display-name').waitFor();
  const invite = await page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
  await page.locator('#display-name').fill('Gastgeber');
  await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'), undefined, { timeout: 60_000 });
  await page.getByTestId('join-button').click();
  await page.locator('.call-toolbar').waitFor();

  const reportPath = resolve(artifacts, 'native-background.json');
  const child = spawn(
    headlessBin,
    [
      '--invite-stdin', '--name', NATIVE, '--report', reportPath, '--role', 'offerer',
      '--size', '960x540', '--fps', '15',
      '--background', 'color:#b9cfdf', '--model-delay', String(MODEL_DELAY), '--person', personPath,
      '--duration', String(SWITCH_AFTER + 8), '--timeout', '90', '--script', `${SWITCH_AFTER}:background=none`,
    ],
    { cwd: workspace, stdio: ['pipe', 'pipe', 'pipe'] },
  );
  native = child;
  let out = '';
  child.stdout.on('data', (d) => (out += d));
  const logFile = createWriteStream(resolve(artifacts, 'native-background.log'));
  child.stderr.on('data', (d) => logFile.write(d));
  child.stdin.end(invite);
  const exited = new Promise((done) => child.once('exit', (code) => done(code)));

  const video = page.locator(`${tileSelector} video`).first();
  await page.waitForFunction((s) => document.querySelector(`${s} video`)?.videoWidth > 0, tileSelector, { timeout: 60_000 });
  let shot = 0;
  while (child.exitCode === null) {
    const m = await video.evaluate(measure).catch(() => null);
    if (m) {
      samples.push(m);
      const phase = near(m.top, PLACEHOLDER, 24) ? 'placeholder' : near(m.top, SKY, 28) ? 'sky' : m.saturatedTop > 0.2 ? 'raw' : 'other';
      // One screenshot of the browser per phase, for the record.
      if (!samples.slice(0, -1).some((s) => s.phase === phase) && shot < 4) {
        shot++;
        await page.screenshot({ path: resolve(artifacts, `background-browser-${phase}.png`) }).catch(() => {});
      }
      m.phase = phase;
    }
    await Promise.race([exited, sleep(250)]);
  }
  const code = await exited;
  try {
    report = JSON.parse(out);
  } catch {
    /* checked below */
  }
  check('native client exited successfully', code === 0, `exit code ${code}`);
  const bg = report.background || {};
  const ready = (bg.createdEpochMs || 0) + (bg.modelReadyMs || 0);
  const switched = (report.backgroundSwitches || []).find((s) => s.spec === 'none')?.atEpochMs || Infinity;
  const margin = 1200;
  const loading = samples.filter((s) => s.at < ready);
  const replaced = samples.filter((s) => s.at > ready + margin && s.at < switched);
  const raw = samples.filter((s) => s.at > switched + margin);
  const settledReplaced = replaced.filter((s) => s.at > ready + 2500);
  check('model held back, then loaded', bg.modelReadyMs >= MODEL_DELAY * 1000, `ready after ${bg.modelReadyMs} ms, model load ${bg.modelLoadMs} ms`);
  check(
    'while the model loads the browser receives only the placeholder',
    loading.length >= 3 && loading.every((s) => near(s.top, PLACEHOLDER, 24) && s.saturatedAll < 0.002),
    `${loading.length} samples, top ${JSON.stringify(loading.map((s) => s.top).slice(0, 3))}, max saturated ${Math.max(0, ...loading.map((s) => s.saturatedAll)).toFixed(4)}`,
  );
  check(
    'before "Nicht ersetzen" no sample shows the test pattern',
    samples.filter((s) => s.at < switched).every((s) => s.saturatedTop < 0.005),
    `${samples.filter((s) => s.at < switched).length} samples, max saturated top ${Math.max(0, ...samples.filter((s) => s.at < switched).map((s) => s.saturatedTop)).toFixed(4)}`,
  );
  check(
    'with the model the background is the chosen colour',
    settledReplaced.length >= 5 && settledReplaced.every((s) => near(s.top, SKY, 28)),
    `${settledReplaced.length} samples, top ${JSON.stringify(settledReplaced.map((s) => s.top).slice(0, 3))}`,
  );
  check(
    'the person stays visible in front of it',
    settledReplaced.length > 0 && settledReplaced.every((s) => s.personSpread > 60),
    `luminance spread ${JSON.stringify(settledReplaced.map((s) => s.personSpread).slice(0, 5))}`,
  );
  check(
    'after "Nicht ersetzen" the colour bars arrive (the check sees raw pictures)',
    raw.length >= 3 && raw.every((s) => s.saturatedTop > 0.2),
    `${raw.length} samples, saturated top ${JSON.stringify(raw.map((s) => s.saturatedTop.toFixed(2)).slice(0, 3))}`,
  );
  check(
    'native report: placeholder and composed frames, raw frames only after the switch',
    bg.placeholderFrames > 10 && bg.composedFrames > 30 && bg.rawFrames > 0 && report.sent?.videoFrames >= bg.composedFrames,
    `placeholder ${bg.placeholderFrames}, composed ${bg.composedFrames}, raw ${bg.rawFrames}, model ${bg.inferenceMs} ms/run, compose ${bg.composeMs} ms/frame`,
  );
  check('no protocol errors in the native client', (report.errors || []).length === 0, (report.errors || []).join(' | '));
  await context.close();
} catch (error) {
  check('run completed', false, String(error?.stack || error));
} finally {
  if (native?.exitCode === null) native.kill();
  await browser.close();
  server.kill();
}
await writeFile(resolve(artifacts, 'background-summary.json'), JSON.stringify({ checks, samples, background: report.background }, null, 2));
const failed = checks.filter((c) => !c.ok);
log(`${checks.length - failed.length}/${checks.length} checks passed`);
process.exit(failed.length ? 1 : 0);
