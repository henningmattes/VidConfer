// The shared whiteboard between the native client and the real web app (Chromium via
// Playwright) on the repository's own Node server.
//
//   node native/client/interop/whiteboard-interop.mjs [--rounds main,late,hostonly,clear,gui]
//        [--port 4868] [--headless-bin PATH] [--app PATH] [--repo PATH] [--shots DIR] [--headed]
//
// Round "main": vidconfer-headless draws (blue, thick); the browser host's board shows the
//   stroke where it was drawn. The host draws with the mouse (red); the native report shows
//   the stroke from "Gastgeber" with the right colour and position. The native client undoes
//   its stroke and the browser removes it; a second native stroke (green, thin) arrives.
// Round "late": the host and a browser guest draw, the guest leaves, then the native client
//   joins: it receives both strokes, the guest's only through the host's snapshot.
// Round "hostonly": the host sets "Nur Gastgeber" before the native client joins. Native
//   drawing is refused locally; a stroke the native client sends without its local checks
//   is ignored by the browser. The host's own stroke reaches the native client. Back to
//   "Alle", the native client is told and draws again.
// Round "clear": strokes from both sides, then the host clears for everybody: the native
//   board is empty, the native client announces it, and drawing continues afterwards.
// Round "gui": the real vidconfer.exe with the whiteboard open (VIDCONFER_PANEL=whiteboard),
//   strokes of the host from before it joined and its own strokes (VIDCONFER_DRAW), with
//   screenshots of the app and of the browser; and the app under "Nur Gastgeber".
//
// Uses ports 4868-4871 only (other checks run on other ports). The helpers are copied from
// screen-interop.mjs on purpose, so the other scripts stay as they are. Logs and reports go
// to native/client/interop/artifacts/whiteboard, screenshots to --shots (default the same
// folder).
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
const artifacts = resolve(here, 'artifacts/whiteboard');
const shots = resolve(option('shots', artifacts));
const port = Number(option('port', '4868'));
const rounds = option('rounds', 'main,late,hostonly,clear,gui').split(',');
const headed = process.argv.includes('--headed');
if (!(port >= 4868 && port <= 4871)) throw new Error('This check may only use ports 4868-4871.');
const dataDir = resolve(here, `server-data-whiteboard-${port}`);
const origin = `http://localhost:${port}`;
const exe = process.platform === 'win32' ? '.exe' : '';
const targetDir = process.env.CARGO_TARGET_DIR || resolve(workspace, 'target');
const headlessBin =
  (option('headless-bin') && resolve(option('headless-bin'))) || resolve(targetDir, `release/vidconfer-headless${exe}`);
const appBin = (option('app') && resolve(option('app'))) || resolve(targetDir, `release/vidconfer${exe}`);
if (!existsSync(headlessBin)) throw new Error('Build first: cargo build --release -p vidconfer-core --bin vidconfer-headless');
const NATIVE = 'Windows-Test';
const HOST = 'Gastgeber';
const CLEARED = 'Der Gastgeber hat das Whiteboard für alle gelöscht.';
const RED = [211, 47, 47];
const BLUE = [30, 99, 214];
const GREEN = [46, 125, 50];
const ORANGE = [230, 126, 0];

const log = (...a) => console.log(`[whiteboard ${new Date().toISOString().slice(11, 23)}]`, ...a);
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

// Replaces the camera with a moving picture of a person (as in run-interop.mjs), so the
// native client sees remote video and starts its script.
function instrument({ image }) {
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

async function createRoom(page) {
  await page.goto(`${origin}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  // The server allows six new rooms per minute and address: wait for the next window.
  for (let attempt = 0; ; attempt++) {
    const created = page.waitForResponse((r) => r.url().endsWith('/api/rooms') && r.request().method() === 'POST');
    await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
    const response = await created;
    if (response.status() !== 429 || attempt >= 2) break;
    log('room limit reached, waiting for the next minute');
    await sleep((Number(response.headers()['retry-after']) || 60) * 1000 + 500);
  }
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

async function joinAsGuest(page, invite, name) {
  await page.goto(invite);
  await page.locator('#display-name').fill(name);
  await page.getByTestId('join-button').click();
  await page.locator('.call-toolbar').waitFor();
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

const connected = '.camera-gallery .video-tile:not(.is-self)[data-status="connected"]';
const canvas = (page) => page.getByTestId('whiteboard-canvas');
const strokes = async (page) => Number(await canvas(page).getAttribute('data-strokes'));

async function openBoard(page) {
  await page.getByTestId('whiteboard-toggle').click();
  await page.getByTestId('whiteboard').waitFor();
}

// Drags the mouse across the board; positions are fractions of its width and height.
async function draw(page, from, to) {
  const box = await canvas(page).boundingBox();
  const at = ([x, y]) => [box.x + x * box.width, box.y + y * box.height];
  await page.mouse.move(...at(from));
  await page.mouse.down();
  await page.mouse.move(...at(to), { steps: 15 });
  await page.mouse.up();
}

// Pixels of roughly the given colour on the board, optionally only in a horizontal band
// (fractions of the height).
function ink(page, [r, g, b], band = [0, 1]) {
  return canvas(page).evaluate(
    (c, [r, g, b, top, bottom]) => {
      const y0 = Math.floor(top * c.height);
      const y1 = Math.ceil(bottom * c.height);
      const data = c.getContext('2d').getImageData(0, y0, c.width, Math.max(1, y1 - y0)).data;
      let count = 0;
      for (let i = 0; i < data.length; i += 4)
        if (Math.abs(data[i] - r) < 30 && Math.abs(data[i + 1] - g) < 30 && Math.abs(data[i + 2] - b) < 30) count++;
      return count;
    },
    [r, g, b, band[0], band[1]],
  );
}

async function until(probe, timeoutMs = 20_000, interval = 200) {
  const deadline = Date.now() + timeoutMs;
  let value;
  while (Date.now() < deadline) {
    value = await probe();
    if (value) return value;
    await sleep(interval);
  }
  return value;
}

const near = (point, [x, y], tolerance = 250) =>
  Array.isArray(point) && Math.abs(point[0] - x) <= tolerance && Math.abs(point[1] - y) <= tolerance;
const byHost = (report) => (report.whiteboard?.last || []).filter((s) => s.author === HOST && s.role === 'host');

async function roundMain(browser, image) {
  const round = 'main';
  log(`=== round ${round}: strokes in both directions, undo`);
  const { context, page, pageErrors } = await newContext(browser, image);
  let native;
  try {
    const invite = await createRoom(page);
    await openBoard(page);
    native = startNative(
      round,
      [
        '--role', 'offerer', '--duration', '45', '--timeout', '90',
        '--script', '3:wb-line=1000;2000;9000;2000;2;1,24:wb-undo,28:wb-line=2000;9000;8000;9000;3;0',
      ],
      invite,
    );
    await page.locator(connected).first().waitFor({ timeout: 60_000 });
    // Native -> browser.
    const blue = await until(async () => (await strokes(page)) >= 1 && (await ink(page, BLUE, [0.15, 0.25])) > 300, 30_000);
    check(`${round}: the browser shows the native stroke`, blue, `data-strokes ${await strokes(page)}`);
    check(`${round}: the native stroke lies where it was drawn (y = 20 %)`, (await ink(page, BLUE, [0.3, 1])) === 0, `blue below: ${await ink(page, BLUE, [0.3, 1])}`);
    // About 4 px wide and 400 px long on a board of about 510 px; a thin line has less than half.
    const thick = await until(async () => (await ink(page, BLUE)) > 900, 10_000);
    check(`${round}: the native stroke is thick and long`, thick, `${await ink(page, BLUE)} blue pixels`);
    await page.locator('.whiteboard').screenshot({ path: resolve(shots, 'whiteboard-browser-sees-native.png') });
    // Browser -> native.
    await page.getByRole('radio', { name: 'Rot' }).check();
    await page.getByRole('radio', { name: 'Dick' }).check();
    await draw(page, [0.2, 0.6], [0.8, 0.7]);
    check(`${round}: the host's own stroke is on its board`, await until(async () => (await strokes(page)) === 2, 5000));
    // Undo on the native side removes its stroke in the browser.
    const undone = await until(async () => (await strokes(page)) === 1 && (await ink(page, BLUE)) === 0, 40_000);
    check(`${round}: the native undo removes the stroke in the browser`, undone, `data-strokes ${await strokes(page)}`);
    const green = await until(async () => (await strokes(page)) === 2 && (await ink(page, GREEN, [0.85, 0.95])) > 100, 20_000);
    check(`${round}: a second native stroke (green, thin) arrives`, green, `green ${await ink(page, GREEN)}`);
    check(`${round}: the host's red stroke is still there`, (await ink(page, RED)) > 300);
    const { code, report } = await native.finish(120_000);
    check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
    const wb = report.whiteboard || {};
    const red = byHost(report).filter((s) => s.color === 1);
    check(`${round}: native report shows the stroke from "Gastgeber" in red`, red.length === 1, JSON.stringify(wb.last));
    check(
      `${round}: the host's stroke arrives at the same board position`,
      red[0] && near(red[0].first, [2000, 6000]) && near(red[0].last, [8000, 7000]) && red[0].points >= 5,
      JSON.stringify(red[0]),
    );
    const own = (wb.last || []).filter((s) => s.own);
    check(`${round}: native board ends with its green stroke and the host's`, wb.strokes === 2 && own.length === 1 && own[0].color === 3 && own[0].width === 0, JSON.stringify(wb.byAuthor));
    check(`${round}: native own stroke spans the drawn line`, own[0] && near(own[0].first, [2000, 9000], 5) && near(own[0].last, [8000, 9000], 5), JSON.stringify(own[0]));
    check(`${round}: native board history saw two strokes before the undo`, wb.maxStrokes === 2, JSON.stringify(wb.history?.slice(0, 8)));
    check(`${round}: nothing refused, mode "all"`, wb.refused === 0 && wb.mode === 'all' && wb.mayDraw === true, `${wb.refused} ${wb.mode}`);
    check(`${round}: no protocol errors in the native client`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

async function roundLate(browser, image) {
  const round = 'late';
  log(`=== round ${round}: a late native joiner receives the board`);
  const { context, page, pageErrors } = await newContext(browser, image);
  const guestContext = await browser.newContext();
  let native;
  try {
    const invite = await createRoom(page);
    await openBoard(page);
    await page.getByRole('radio', { name: 'Orange' }).check();
    await page.getByRole('radio', { name: 'Dick' }).check();
    await draw(page, [0.1, 0.1], [0.4, 0.3]);
    // A guest draws and leaves: its stroke stays with the host and reaches the native client
    // only in the host's snapshot.
    const guest = await guestContext.newPage();
    await joinAsGuest(guest, invite, 'Gast Anna');
    await guest.locator(connected).first().waitFor({ timeout: 30_000 });
    await openBoard(guest);
    await guest.getByRole('radio', { name: 'Grün' }).check();
    await draw(guest, [0.5, 0.5], [0.9, 0.9]);
    check(`${round}: the host has both strokes`, await until(async () => (await strokes(page)) === 2, 10_000));
    await guestContext.close();
    await page.locator(connected).first().waitFor({ state: 'detached', timeout: 20_000 }).catch(() => {});
    native = startNative(round, ['--role', 'answerer', '--duration', '15', '--timeout', '90'], invite);
    const { code, report } = await native.finish(120_000);
    check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
    const wb = report.whiteboard || {};
    const orange = (wb.last || []).filter((s) => s.color === 4 && s.author === HOST);
    const green = (wb.last || []).filter((s) => s.color === 3);
    check(`${round}: native board has both strokes`, wb.strokes === 2, JSON.stringify(wb.byAuthor));
    check(`${round}: the host's stroke with its author`, orange.length === 1 && near(orange[0].first, [1000, 1000]) && near(orange[0].last, [4000, 3000]), JSON.stringify(orange));
    check(`${round}: the departed guest's stroke came with the snapshot`, green.length === 1 && green[0].author === '' && near(green[0].first, [5000, 5000]), JSON.stringify(green));
    check(`${round}: loading finished`, wb.loading === false && (wb.history || []).length >= 1, JSON.stringify(wb.history));
    check(`${round}: no protocol errors in the native client`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
    await guestContext.close().catch(() => {});
  }
}

async function roundHostOnly(browser, image) {
  const round = 'hostonly';
  log(`=== round ${round}: "Nur Gastgeber"`);
  const { context, page, pageErrors } = await newContext(browser, image);
  let native;
  try {
    const invite = await createRoom(page);
    await openBoard(page);
    await page.getByTestId('whiteboard').getByRole('radio', { name: 'Nur Gastgeber' }).check();
    native = startNative(
      round,
      [
        '--role', 'offerer', '--duration', '40', '--timeout', '90',
        '--script', '3:wb-line=1000;1000;9000;1000;2;1,6:wb-raw-line=1000;3000;9000;3000;3;1,30:wb-line=1000;5000;9000;5000;2;1',
      ],
      invite,
    );
    await page.locator(connected).first().waitFor({ timeout: 60_000 });
    await page.getByRole('radio', { name: 'Rot' }).check();
    await draw(page, [0.1, 0.8], [0.9, 0.8]);
    // The native attempts at 3 s and 6 s after its first remote video: nothing may appear.
    await sleep(12_000);
    check(`${round}: the browser shows only the host's stroke`, (await strokes(page)) === 1, `data-strokes ${await strokes(page)}`);
    check(`${round}: no native ink on the host's board`, (await ink(page, BLUE)) === 0 && (await ink(page, GREEN)) === 0, `blue ${await ink(page, BLUE)}, green ${await ink(page, GREEN)}`);
    // Back to "Alle": the native client may draw again.
    await page.getByTestId('whiteboard').getByRole('radio', { name: 'Alle' }).check();
    const later = await until(async () => (await strokes(page)) === 2 && (await ink(page, BLUE, [0.45, 0.55])) > 300, 40_000);
    check(`${round}: after "Alle" the native stroke arrives`, later, `data-strokes ${await strokes(page)}`);
    const { code, report } = await native.finish(120_000);
    check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
    const wb = report.whiteboard || {};
    check(`${round}: native drawing was refused locally`, wb.refused >= 1, `refused ${wb.refused}`);
    check(`${round}: the host's stroke reached the native client`, byHost(report).filter((s) => s.color === 1).length === 1, JSON.stringify(wb.last));
    check(`${round}: native announced the change to "Alle"`, (wb.announcements || []).includes('Whiteboard: Alle dürfen zeichnen.'), JSON.stringify(wb.announcements));
    check(`${round}: the mode found on joining was not announced`, !(wb.announcements || []).some((a) => a.includes('Nur der Gastgeber')), JSON.stringify(wb.announcements));
    check(`${round}: native board ends with two strokes (host, own after "Alle")`, wb.strokes === 2 && wb.own === 1 && wb.mode === 'all', JSON.stringify(wb.byAuthor));
    check(`${round}: no protocol errors in the native client`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

async function roundClear(browser, image) {
  const round = 'clear';
  log(`=== round ${round}: the host clears for everybody`);
  const { context, page, pageErrors } = await newContext(browser, image);
  let native;
  try {
    const invite = await createRoom(page);
    await openBoard(page);
    native = startNative(
      round,
      [
        '--role', 'answerer', '--duration', '35', '--timeout', '90',
        '--script', '3:wb-line=1000;2000;9000;2000;2;1,5:wb-clear,25:wb-line=1000;8000;9000;8000;3;1',
      ],
      invite,
    );
    await page.locator(connected).first().waitFor({ timeout: 60_000 });
    await page.getByRole('radio', { name: 'Rot' }).check();
    await draw(page, [0.1, 0.5], [0.9, 0.5]);
    const both = await until(async () => (await strokes(page)) === 2, 30_000);
    check(`${round}: strokes from both sides before the clear`, both, `data-strokes ${await strokes(page)}`);
    // The native wb-clear at 5 s is a guest's attempt and must change nothing.
    await sleep(4000);
    check(`${round}: a guest cannot clear`, (await strokes(page)) === 2, `data-strokes ${await strokes(page)}`);
    await page.getByRole('button', { name: 'Alles löschen' }).click();
    await page.getByTestId('confirm-clear').click();
    check(`${round}: the host's board is empty`, await until(async () => (await strokes(page)) === 0, 5000));
    const after = await until(async () => (await strokes(page)) === 1 && (await ink(page, GREEN, [0.75, 0.85])) > 300, 40_000);
    check(`${round}: drawing continues after the clear`, after, `data-strokes ${await strokes(page)}`);
    const { code, report } = await native.finish(120_000);
    check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
    const wb = report.whiteboard || {};
    const history = wb.history || [];
    const emptied = history.findIndex((h, i) => i > 0 && h.strokes === 0 && history[i - 1].strokes === 2);
    check(`${round}: the native board went from two strokes to empty`, wb.maxStrokes === 2 && emptied > 0, JSON.stringify(history));
    check(`${round}: native applied one clear and announced it`, wb.clears === 1 && (wb.announcements || []).includes(CLEARED), JSON.stringify(wb.announcements));
    check(`${round}: native showed the notice`, (report.toasts || []).includes(CLEARED), JSON.stringify(report.toasts));
    check(`${round}: the native guest's own clear was refused locally`, (report.toasts || []).some((t) => t.startsWith('Nur der Gastgeber kann')), JSON.stringify(report.toasts));
    check(`${round}: native board ends with only the stroke drawn after the clear`, wb.strokes === 1 && wb.own === 1 && wb.last?.[0]?.color === 3, JSON.stringify(wb.last));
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
    await openBoard(page);
    await page.getByRole('radio', { name: 'Orange' }).check();
    await page.getByRole('radio', { name: 'Dick' }).check();
    await draw(page, [0.08, 0.15], [0.45, 0.35]);
    await page.getByRole('radio', { name: 'Rot' }).check();
    await page.getByRole('radio', { name: 'Dünn' }).check();
    await draw(page, [0.1, 0.8], [0.4, 0.6]);

    log('=== round gui (a): the app with the whiteboard open, strokes from both sides');
    await appShot(
      invite,
      'whiteboard-app.png',
      { VIDCONFER_PANEL: 'whiteboard', VIDCONFER_DRAW: '5500;2000;9000;2500;2;1|5500;6000;7000;8500;3;0|7000;8500;9200;5500;3;0' },
      20,
      async () => {
        const ok = await until(async () => (await strokes(page)) === 5 && (await ink(page, BLUE)) > 300, 30_000);
        check('gui: the browser receives the app\'s strokes', ok, `data-strokes ${await strokes(page)}`);
        await page.getByRole('radio', { name: 'Blau' }).check();
        await draw(page, [0.15, 0.5], [0.35, 0.5]);
        await page.screenshot({ path: resolve(shots, 'whiteboard-browser-with-app.png') });
      },
    );
    await appTile.waitFor({ state: 'detached', timeout: 15_000 }).catch(() => {});

    log('=== round gui (b): the app under "Nur Gastgeber"');
    await page.getByTestId('whiteboard').getByRole('radio', { name: 'Nur Gastgeber' }).check();
    await appShot(invite, 'whiteboard-app-hostonly.png', { VIDCONFER_PANEL: 'whiteboard', VIDCONFER_DRAW: '1000;5000;9000;5000;2;1' }, 16);
    check('gui: the app could not draw under "Nur Gastgeber"', (await strokes(page)) === 6, `data-strokes ${await strokes(page)}`);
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
    try {
      if (round === 'main') await roundMain(browser, image);
      else if (round === 'late') await roundLate(browser, image);
      else if (round === 'hostonly') await roundHostOnly(browser, image);
      else if (round === 'clear') await roundClear(browser, image);
      else if (round === 'gui') await roundGui(browser, image);
      else throw new Error(`unknown round ${round}`);
    } catch (error) {
      check(`${round}: round completed`, false, String(error?.stack || error));
    }
  }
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
