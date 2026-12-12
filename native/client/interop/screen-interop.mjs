// Screen sharing between the native client and the real web app (Chromium via Playwright) on
// the repository's own Node server.
//
//   node native/client/interop/screen-interop.mjs [--rounds native,monitor,window,browser,gui]
//        [--port 4863] [--headless-bin PATH] [--app PATH] [--repo PATH] [--shots DIR] [--headed]
//
// Round "native": vidconfer-headless shares its synthetic test screen; the browser shows a
//   screen tile with the right label, at least 1000 pixels wide, moving, within the browser's
//   screen limits; when the native client stops sharing, the tile disappears.
// Round "monitor": vidconfer-headless shares the primary monitor with Windows Graphics Capture;
//   the browser shows "Bildschirm 1" at the monitor's size. Only captures, never touches the
//   desktop.
// Round "window": vidconfer-headless shares the window of a running vidconfer.exe (its preview
//   page with the moving synthetic camera); the browser shows the window title and a moving
//   picture at about 10 frames/s.
// Round "browser": the browser host clicks "Bildschirm teilen" (Chromium's fake display
//   capture), the native client decodes the share with its label, the host ends the share and
//   the native client sees it go.
// Round "gui": the real vidconfer.exe (synthetic media) with screenshots of the share picker,
//   of a received browser share on the stage and of its own share (seen by the browser too).
//
// Uses ports 4863-4866 only (other checks run on other ports). The helpers are copied from
// run-interop.mjs and gui-check.mjs on purpose, so those scripts stay as they are. Logs and
// reports go to native/client/interop/artifacts/screen, screenshots to --shots (default the
// same folder).
import { spawn, spawnSync } from 'node:child_process';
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
const artifacts = resolve(here, 'artifacts/screen');
const shots = resolve(option('shots', artifacts));
const port = Number(option('port', '4863'));
const rounds = option('rounds', 'native,monitor,window,browser,gui').split(',');
const headed = process.argv.includes('--headed');
if (!(port >= 4863 && port <= 4866)) throw new Error('This check may only use ports 4863-4866.');
const dataDir = resolve(here, `server-data-screen-${port}`);
const origin = `http://localhost:${port}`;
const exe = process.platform === 'win32' ? '.exe' : '';
const targetDir = process.env.CARGO_TARGET_DIR || resolve(workspace, 'target');
const headlessBin =
  (option('headless-bin') && resolve(option('headless-bin'))) || resolve(targetDir, `release/vidconfer-headless${exe}`);
const appBin = (option('app') && resolve(option('app'))) || resolve(targetDir, `release/vidconfer${exe}`);
if (!existsSync(headlessBin)) throw new Error('Build first: cargo build --release -p vidconfer-core --bin vidconfer-headless');
const NATIVE = 'Windows-Test';
const HOST = 'Gastgeber';

const log = (...a) => console.log(`[screen ${new Date().toISOString().slice(11, 23)}]`, ...a);
const checks = [];
const check = (name, ok, detail = '') => {
  checks.push({ name, ok: !!ok, detail: String(detail) });
  log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail ? ` - ${detail}` : ''}`);
};
const soft = async (name, promise, detail = '') => {
  try {
    const value = await promise;
    check(name, true, typeof value === 'string' ? value : detail);
    return true;
  } catch (error) {
    check(name, false, `${detail} ${String(error?.message || error).split('\n')[0]}`);
    return false;
  }
};

function portInUse(p) {
  return new Promise((done) => {
    const socket = createConnection({ host: '127.0.0.1', port: p });
    socket.once('connect', () => {
      socket.destroy();
      done(true);
    });
    socket.once('error', () => done(false));
  });
}

async function startServer() {
  if (await portInUse(port))
    throw new Error(`Port ${port} is already in use; refusing to reuse a server this script did not start.`);
  if (!existsSync(resolve(repo, 'dist/server/apps/server/index.js'))) {
    log(`Building the app in ${repo} (npm run build) …`);
    const npm = process.platform === 'win32' ? 'npm.cmd' : 'npm';
    const r = spawnSync(npm, ['run', 'build'], { cwd: repo, stdio: 'inherit', shell: process.platform === 'win32' });
    if (r.status !== 0) throw new Error('npm run build failed');
  }
  await rm(dataDir, { recursive: true, force: true });
  await mkdir(dataDir, { recursive: true });
  const server = spawn(process.execPath, ['dist/server/apps/server/index.js'], {
    cwd: repo,
    env: { ...process.env, PORT: String(port), HOST: '127.0.0.1', ALLOWED_ORIGIN: origin, DATA_DIR: dataDir, STUN_URLS: '' },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  process.once('exit', () => server.exitCode === null && server.kill());
  let output = '';
  server.stdout.on('data', (d) => (output += d));
  server.stderr.on('data', (d) => (output += d));
  for (let i = 0; i < 100; i++) {
    if (server.exitCode !== null) throw new Error(`Server exited: ${output}`);
    try {
      if ((await fetch(`${origin}/api/health`)).ok) return { server, output: () => output };
    } catch {
      /* not up yet */
    }
    await sleep(200);
  }
  server.kill();
  throw new Error('Server did not become healthy.');
}

// Keeps every RTCPeerConnection reachable for stats and replaces the camera with a moving
// picture of a person (as in run-interop.mjs). getDisplayMedia stays Chromium's own: with
// --use-fake-ui-for-media-stream and --use-fake-device-for-media-stream it returns a fake
// 1920 x 1080 display capture ("screen:-3:0") without a picker.
function instrument({ image }) {
  const pcs = [];
  window.__pcs = pcs;
  const Native = window.RTCPeerConnection;
  window.RTCPeerConnection = class extends Native {
    constructor(config) {
      super(config);
      pcs.push(this);
    }
  };
  const getUserMedia = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
  navigator.mediaDevices.getUserMedia = async (constraints) => {
    if (!constraints?.video) return getUserMedia(constraints);
    const picture = new Image();
    picture.src = image;
    await picture.decode();
    const canvas = Object.assign(document.createElement('canvas'), { width: 1280, height: 720 });
    const context = canvas.getContext('2d');
    const stream = canvas.captureStream(20);
    const start = performance.now();
    const timer = setInterval(() => {
      context.fillStyle = '#6d7f8c';
      context.fillRect(0, 0, canvas.width, canvas.height);
      context.drawImage(picture, Math.sin((performance.now() - start) / 700) * 220, 0, canvas.width, canvas.height);
    }, 50);
    stream.getVideoTracks().forEach((track) => track.addEventListener('ended', () => clearInterval(timer)));
    return stream;
  };
}

async function inboundVideo(page) {
  return page.evaluate(async () => {
    const out = [];
    for (const pc of window.__pcs) {
      const report = await pc.getStats();
      report.forEach((s) => {
        if (s.type === 'inbound-rtp' && s.kind === 'video')
          out.push({ id: s.id, framesDecoded: s.framesDecoded, frameWidth: s.frameWidth, frameHeight: s.frameHeight, bytesReceived: s.bytesReceived, framesPerSecond: s.framesPerSecond, timestamp: s.timestamp });
      });
    }
    return out;
  });
}

async function createRoom(page) {
  await page.goto(`${origin}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
  await page.locator('#display-name').waitFor();
  const invite = await page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
  await page.locator('#display-name').fill(HOST);
  await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
  await page.waitForFunction(
    () => document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'),
    undefined,
    { timeout: 60_000 },
  );
  await page.getByTestId('join-button').click();
  await page.locator('.call-toolbar').waitFor();
  return invite;
}

async function newContext(browser, image) {
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image });
  const page = await context.newPage();
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  return { context, page, pageErrors };
}

function startNative(round, args, invite, name = NATIVE) {
  const reportPath = resolve(artifacts, `native-${round}.json`);
  const child = spawn(headlessBin, ['--invite-stdin', '--name', name, '--report', reportPath, '--microphone', 'off', ...args], {
    cwd: workspace,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  let out = '';
  child.stdout.on('data', (d) => (out += d));
  const logFile = createWriteStream(resolve(artifacts, `native-${round}.log`));
  child.stderr.on('data', (d) => logFile.write(d));
  child.stdin.end(invite);
  const exited = new Promise((done) => {
    child.once('exit', (code) => done(code));
    child.once('error', (error) => done(`spawn error: ${error.message}`));
  });
  return {
    child,
    async finish(timeoutMs) {
      const code = await Promise.race([exited, sleep(timeoutMs).then(() => 'timeout')]);
      if (code === 'timeout') child.kill();
      let report = {};
      try {
        report = JSON.parse(out);
      } catch {
        /* checked by the caller */
      }
      return { code, report };
    },
  };
}

const remoteScreen = '.shared-stage .video-tile.is-screen:not(.is-self)';

/// Waits for a remote screen tile, then samples its picture twice.
async function sampleScreen(page, seconds = 3) {
  const tile = page.locator(remoteScreen).first();
  await tile.waitFor({ timeout: 60_000 });
  await page.waitForFunction(
    (selector) => {
      const v = document.querySelector(`${selector} video`);
      return v && v.videoWidth > 0 && v.currentTime > 1;
    },
    remoteScreen,
    { timeout: 30_000 },
  );
  const sample = () =>
    tile.locator('video').evaluate((v) => {
      const canvas = Object.assign(document.createElement('canvas'), { width: v.videoWidth, height: v.videoHeight });
      const c = canvas.getContext('2d');
      c.drawImage(v, 0, 0);
      const data = c.getImageData(0, 0, canvas.width, canvas.height).data;
      let hash = 0;
      for (let i = 0; i < data.length; i += 97) hash = (hash * 31 + data[i]) | 0;
      return { width: v.videoWidth, height: v.videoHeight, frames: v.getVideoPlaybackQuality().totalVideoFrames, hash };
    });
  const first = await sample();
  await sleep(seconds * 1000);
  const second = await sample();
  const name = (await tile.locator('.tile-name').textContent())?.trim();
  return { tile, name, first, second };
}

/// Received bitrate and frame rate of the largest inbound video over `seconds`.
async function screenRate(page, seconds = 6) {
  const pick = (list) => list.filter((s) => s.frameWidth >= 1000).sort((a, b) => b.frameWidth - a.frameWidth)[0];
  const a = pick(await inboundVideo(page));
  await sleep(seconds * 1000);
  const b = pick(await inboundVideo(page));
  if (!a || !b || a.id !== b.id) return null;
  const dt = (b.timestamp - a.timestamp) / 1000;
  return { kbps: Math.round(((b.bytesReceived - a.bytesReceived) * 8) / dt / 1000), fps: (b.framesDecoded - a.framesDecoded) / dt, width: b.frameWidth, height: b.frameHeight };
}

async function roundNative(browser, image) {
  const round = 'native';
  log(`=== round ${round}: the native client shares its synthetic test screen`);
  const { context, page, pageErrors } = await newContext(browser, image);
  let native;
  try {
    const invite = await createRoom(page);
    native = startNative(round, ['--role', 'offerer', '--share', 'synthetic', '--duration', '35', '--timeout', '90', '--script', '22:share-stop'], invite);
    const { name, first, second } = await sampleScreen(page);
    check(`${round}: browser shows the native screen share with its label`, name === `Testbildschirm · ${NATIVE}`, name);
    check(`${round}: screen share is at least 1000 pixels wide`, first.width >= 1000, `${first.width}x${first.height}`);
    check(`${round}: screen share is moving`, second.frames > first.frames + 15 && second.hash !== first.hash, `frames ${first.frames} -> ${second.frames}`);
    const rate = await screenRate(page);
    check(
      `${round}: screen sent within the browser's limits (1.2 Mbit/s, 10 frames/s)`,
      rate && rate.kbps <= 1300 && rate.fps <= 11.5 && rate.fps >= 6,
      rate ? `${rate.kbps} kbit/s, ${rate.fps.toFixed(1)} frames/s, ${rate.width}x${rate.height}` : 'no stats',
    );
    const camera = page.locator('.camera-gallery .video-tile:not(.is-self)');
    check(`${round}: the camera tile stays in the gallery strip`, (await camera.count()) === 1);
    await page.screenshot({ path: resolve(shots, 'screen-browser-receives-native.png') });
    await soft(`${round}: share tile disappears when the native client stops sharing`, page.locator(remoteScreen).waitFor({ state: 'detached', timeout: 40_000 }));
    check(`${round}: native camera still shown after the share ended`, (await camera.count()) === 1);
    const { code, report } = await native.finish(120_000);
    check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
    const sent = report.sent?.screens?.[0];
    check(`${round}: native client sent the screen`, sent?.frames >= 150 && sent.width === 1280 && sent.height === 720, JSON.stringify(sent));
    check(`${round}: no shares left at the end`, report.sent?.sharesAtEnd === 0);
    check(`${round}: no protocol errors in the native client`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

async function roundMonitor(browser, image) {
  const round = 'monitor';
  log(`=== round ${round}: the native client shares the primary monitor (Windows Graphics Capture)`);
  const { context, page, pageErrors } = await newContext(browser, image);
  let native;
  try {
    const invite = await createRoom(page);
    native = startNative(round, ['--role', 'offerer', '--share', 'monitor:0', '--duration', '12', '--timeout', '90'], invite);
    const { name, first } = await sampleScreen(page, 2);
    check(`${round}: browser shows "Bildschirm 1" of the native client`, name === `Bildschirm 1 · ${NATIVE}`, name);
    check(`${round}: monitor arrives at full width (fits 1920 x 1080)`, first.width >= 1000 && first.width <= 1920 && first.height <= 1080, `${first.width}x${first.height}`);
    await page.locator(remoteScreen).first().screenshot({ path: resolve(shots, 'screen-browser-receives-monitor.png') });
    const { code, report } = await native.finish(90_000);
    check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
    const sent = report.sent?.screens?.[0];
    check(`${round}: native client captured and sent frames`, sent?.frames >= 10, JSON.stringify(sent));
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

async function roundWindow(browser, image) {
  if (!existsSync(appBin)) throw new Error('Build the app first: cargo build --release -p vidconfer-app');
  const round = 'window';
  log(`=== round ${round}: the native client shares a moving window (vidconfer.exe's preview)`);
  const { context, page, pageErrors } = await newContext(browser, image);
  let native;
  try {
    const invite = await createRoom(page);
    // A window that keeps moving: the app's preview page with the synthetic camera (15
    // frames/s), not joined.
    const preview = spawn(appBin, [invite], { env: { ...process.env, VIDCONFER_SYNTHETIC: '1' }, stdio: 'ignore' });
    try {
      await sleep(6000);
      native = startNative(round, ['--role', 'offerer', '--share', 'window:VidConfer', '--duration', '12', '--timeout', '90'], invite);
      const { name, first, second } = await sampleScreen(page, 3);
      check(`${round}: browser shows the shared window with its title`, name === `VidConfer · ${NATIVE}`, name);
      check(`${round}: the window arrives at its size`, first.width >= 800, `${first.width}x${first.height}`);
      check(`${round}: the window's moving content arrives`, second.frames > first.frames + 15 && second.hash !== first.hash, `frames ${first.frames} -> ${second.frames}`);
      const rate = await screenRate(page, 5);
      check(
        `${round}: window captured at about 10 frames/s`,
        rate && rate.fps >= 7 && rate.fps <= 11.5,
        rate ? `${rate.kbps} kbit/s, ${rate.fps.toFixed(1)} frames/s, ${rate.width}x${rate.height}` : 'no stats',
      );
      await page.locator(remoteScreen).first().screenshot({ path: resolve(shots, 'screen-browser-receives-window.png') });
      const { code, report } = await native.finish(90_000);
      check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
      const sent = report.sent?.screens?.[0];
      check(`${round}: native client sent the window`, sent?.frames >= 80, JSON.stringify(sent));
      check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
    } finally {
      preview.kill();
    }
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

async function roundBrowser(browser, image) {
  const round = 'browser';
  log(`=== round ${round}: the browser host shares its screen`);
  const { context, page, pageErrors } = await newContext(browser, image);
  let native;
  try {
    const invite = await createRoom(page);
    native = startNative(round, ['--role', 'answerer', '--duration', '40', '--timeout', '90'], invite);
    await page.locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]').first().waitFor({ timeout: 60_000 });
    await page.getByRole('button', { name: 'Bildschirm teilen', exact: true }).click();
    const own = page.locator('.shared-stage .video-tile.is-screen.is-self');
    await own.waitFor({ timeout: 20_000 });
    const label = (await own.locator('.tile-name').textContent())?.trim();
    log(`browser shares: ${label}`);
    await sleep(15_000);
    await own.getByRole('button', { name: 'Beenden', exact: true }).click();
    await soft(`${round}: browser ended its share`, own.waitFor({ state: 'detached', timeout: 10_000 }));
    const { code, report } = await native.finish(120_000);
    check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
    const screen = (report.remoteScreens || [])[0];
    const expected = `${label?.replace(/ · Du$/, '')} · ${HOST}`;
    check(`${round}: native client received the share with its label and the host's name`, screen?.label === expected, `${screen?.label} (expected ${expected})`);
    check(
      `${round}: native client decoded the moving screen`,
      screen?.frames >= 60 && screen.changes >= 20 && screen.width >= 960,
      screen ? `${screen.frames} frames, ${screen.changes} changes, ${screen.width}x${screen.height}` : 'none',
    );
    check(`${round}: native client removed the share when it ended`, typeof screen?.removedMs === 'number', screen?.removedMs);
    check(`${round}: only this one share was seen`, (report.remoteScreens || []).length === 1, (report.remoteScreens || []).length);
    check(`${round}: no protocol errors in the native client`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

/// Runs vidconfer.exe once with diagnostic variables and waits for its screenshot.
async function appShot(invite, file, env, after, whileRunning = async () => {}) {
  const shot = resolve(shots, file);
  await rm(shot, { force: true });
  const child = spawn(appBin, [invite], {
    env: { ...process.env, VIDCONFER_SYNTHETIC: '1', VIDCONFER_JOIN_AS: 'Windows-App', VIDCONFER_SCREENSHOT: shot, VIDCONFER_SCREENSHOT_AFTER: String(after), ...env },
    stdio: 'ignore',
  });
  const exited = new Promise((r) => child.once('exit', () => r(true)));
  try {
    await whileRunning();
  } finally {
    const done = await Promise.race([exited, sleep((after + 30) * 1000).then(() => false)]);
    if (!done) child.kill();
  }
  const size = existsSync(shot) ? (await readFile(shot)).length : 0;
  check(`gui: screenshot ${file}`, size > 10_000, `${size} bytes`);
}

async function roundGui(browser, image) {
  if (!existsSync(appBin)) throw new Error('Build the app first: cargo build --release -p vidconfer-app');
  const { context, page, pageErrors } = await newContext(browser, image);
  const appTile = page.locator('.camera-gallery .video-tile:not(.is-self)');
  try {
    const invite = await createRoom(page);
    log('=== round gui (a): share picker');
    await appShot(invite, 'screen-picker.png', { VIDCONFER_PANEL: 'share' }, 12);
    await appTile.waitFor({ state: 'detached', timeout: 15_000 }).catch(() => {});

    log('=== round gui (b): a browser share shown large in the app');
    await page.getByRole('button', { name: 'Bildschirm teilen', exact: true }).click();
    await page.locator('.shared-stage .video-tile.is-screen.is-self').waitFor({ timeout: 20_000 });
    await appShot(invite, 'screen-received.png', {}, 16);
    await page.locator('.shared-stage .video-tile.is-screen.is-self').getByRole('button', { name: 'Beenden', exact: true }).click();
    await appTile.waitFor({ state: 'detached', timeout: 15_000 }).catch(() => {});

    log('=== round gui (c): the app shares its synthetic test screen');
    await appShot(invite, 'screen-own.png', { VIDCONFER_SHARE: 'synthetic' }, 16, async () => {
      const ok = await page
        .waitForFunction(
          (selector) => {
            const tile = document.querySelector(selector);
            const v = tile?.querySelector('video');
            return tile?.querySelector('.tile-name')?.textContent?.includes('Testbildschirm · Windows-App') && v?.videoWidth >= 1000 && v.currentTime > 1;
          },
          remoteScreen,
          { timeout: 30_000 },
        )
        .then(() => true, () => false);
      check('gui: browser receives the app\'s share', ok);
      await page.screenshot({ path: resolve(shots, 'screen-browser-receives-app.png') });
    });
    await appTile.waitFor({ state: 'detached', timeout: 15_000 }).catch(() => {});

    log('=== round gui (d): two shares at once (browser and app), switching');
    await page.getByRole('button', { name: 'Bildschirm teilen', exact: true }).click();
    await page.locator('.shared-stage .video-tile.is-screen.is-self').waitFor({ timeout: 20_000 });
    await appShot(invite, 'screen-two.png', { VIDCONFER_SHARE: 'synthetic' }, 16);
    await page.locator('.shared-stage .video-tile.is-screen.is-self').getByRole('button', { name: 'Beenden', exact: true }).click();
    check('gui: no page errors', pageErrors.length === 0, pageErrors.join(' | '));
  } finally {
    await context.close();
  }
}

await rm(artifacts, { recursive: true, force: true });
await mkdir(artifacts, { recursive: true });
await mkdir(shots, { recursive: true });
const image = `data:image/png;base64,${(await readFile(resolve(repo, 'tests/fixtures/astronaut.png'))).toString('base64')}`;
const { server, output } = await startServer();
log(`server of ${repo} on ${origin} (pid ${server.pid}), native client: ${headlessBin}`);
let browser;
try {
  browser = await chromium.launch({
    headless: !headed,
    args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'],
  });
  for (const round of rounds) {
    if (round === 'native') await roundNative(browser, image);
    else if (round === 'monitor') await roundMonitor(browser, image);
    else if (round === 'window') await roundWindow(browser, image);
    else if (round === 'browser') await roundBrowser(browser, image);
    else if (round === 'gui') await roundGui(browser, image);
    else throw new Error(`unknown round ${round}`);
  }
} catch (error) {
  check('screen interop run completed', false, String(error?.stack || error));
} finally {
  await browser?.close();
  const stopped = new Promise((done) => (server.exitCode !== null ? done() : server.once('exit', done)));
  server.kill();
  await Promise.race([stopped, sleep(5000)]);
  await writeFile(resolve(artifacts, 'server.log'), output());
  await rm(dataDir, { recursive: true, force: true }).catch(() => {});
}
const ok = checks.every((c) => c.ok);
const summary = { ok, passed: checks.filter((c) => c.ok).length, failed: checks.filter((c) => !c.ok).length, checks };
await writeFile(resolve(artifacts, 'summary.json'), JSON.stringify(summary, null, 2));
log(`${summary.passed} passed, ${summary.failed} failed; details in ${resolve(artifacts, 'summary.json')}`);
process.exit(ok ? 0 : 1);
