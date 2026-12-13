// Screenshots of the real Windows app (vidconfer.exe) as HOST, with browser guests (Chromium
// via Playwright) on the repository's own Node server: the "Deine Konferenz starten" dialog,
// the host's preview with both links, the waiting room in the participant list, the host
// dialog, and an admitted guest with the host's actions.
//
//   node native/client/interop/host-gui.mjs [--port 4883] [--app PATH] [--repo PATH] [--shots DIR]
//
// The browser creates the rooms (its address bar then holds the host link) and hands the host
// link to the app, which joins with it. A visible desktop session is needed.
import { spawn } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, readFile, rm } from 'node:fs/promises';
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
const port = Number(option('port', '4883'));
if (!(port >= 4861 && port <= 4899)) throw new Error('Only ports 4861-4899 may be used.');
const origin = `http://localhost:${port}`;
const targetDir = process.env.CARGO_TARGET_DIR || resolve(workspace, 'target');
const app = option('app') || resolve(targetDir, 'release/vidconfer.exe');
if (!existsSync(app)) throw new Error('Build the app first: cargo build --release -p vidconfer-app');
const shots = resolve(option('shots', resolve(here, 'artifacts')));
const dataDir = resolve(here, `server-data-gui-${port}`);
await mkdir(shots, { recursive: true });
await rm(dataDir, { recursive: true, force: true });

const server = spawn(process.execPath, ['dist/server/apps/server/index.js'], {
  cwd: repo,
  env: { ...process.env, PORT: String(port), HOST: '127.0.0.1', ALLOWED_ORIGIN: origin, DATA_DIR: dataDir, STUN_URLS: '' },
  stdio: 'ignore',
});
process.once('exit', () => server.exitCode === null && server.kill());
for (let i = 0; i < 100; i++) {
  try {
    if ((await fetch(`${origin}/api/health`)).ok) break;
  } catch {
    /* not up yet */
  }
  await sleep(200);
}

const results = [];
async function shoot(name, args, env, seconds, during) {
  const shot = resolve(shots, `host-${name}.png`);
  await rm(shot, { force: true });
  const child = spawn(app, args, {
    env: { ...process.env, VIDCONFER_SYNTHETIC: '1', VIDCONFER_BACKGROUND: 'none', VIDCONFER_SCREENSHOT: shot, VIDCONFER_SCREENSHOT_AFTER: String(seconds), ...env },
    stdio: 'ignore',
  });
  const exited = new Promise((r) => child.once('exit', () => r(true)));
  if (during) await during().catch((e) => results.push({ name, error: String(e).split('\n')[0] }));
  const done = await Promise.race([exited, sleep((seconds + 25) * 1000).then(() => false)]);
  if (!done) child.kill();
  results.push({ name, screenshot: existsSync(shot) ? (await readFile(shot)).length : 0 });
}

const browser = await chromium.launch({
  args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'],
});
const image = `data:image/png;base64,${(await readFile(resolve(repo, 'tests/fixtures/astronaut.png'))).toString('base64')}`;
async function context() {
  const c = await browser.newContext({ permissions: ['camera', 'microphone'] });
  await c.addInitScript(({ image }) => {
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
  }, { image });
  return c;
}
// The browser creates a room; the address bar then holds the host link.
async function createRoom(waitingRoom) {
  const c = await context();
  const page = await c.newPage();
  await page.goto(`${origin}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  await page.locator('#room-title').fill(waitingRoom ? 'Teamrunde mit Warteraum' : 'Teamrunde');
  if (waitingRoom) await page.locator('#room-waiting').check();
  await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
  await page.locator('#display-name').waitFor();
  const guest = await page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
  const host = page.url();
  await c.close();
  return { guest, host };
}
async function joinAsGuest(invite, name) {
  const c = await context();
  const page = await c.newPage();
  await page.goto(invite);
  await page.locator('#display-name').fill(name);
  await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'), undefined, { timeout: 60_000 });
  await page.getByTestId('join-button').click();
  await page.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click().catch(() => {});
  return { c, page };
}

try {
  await shoot('create', [], { VIDCONFER_PANEL: 'create' }, 4);
  const waitingRoom = await createRoom(true);
  await shoot('preview', [waitingRoom.host], {}, 6);
  let guest;
  await shoot('waiting', [waitingRoom.host], { VIDCONFER_JOIN_AS: 'Gastgeberin', VIDCONFER_PANEL: 'participants' }, 18, async () => {
    await sleep(5000);
    guest = await joinAsGuest(waitingRoom.guest, 'Browser-Gast');
  });
  await guest?.c.close();
  await shoot('dialog', [waitingRoom.host], { VIDCONFER_JOIN_AS: 'Gastgeberin', VIDCONFER_PANEL: 'host' }, 14, async () => {
    await sleep(4000);
    guest = await joinAsGuest(waitingRoom.guest, 'Browser-Gast');
  });
  await guest?.c.close();
  const open = await createRoom(false);
  await shoot('call', [open.host], { VIDCONFER_JOIN_AS: 'Gastgeberin', VIDCONFER_PANEL: 'participants' }, 22, async () => {
    await sleep(4000);
    guest = await joinAsGuest(open.guest, 'Browser-Gast');
    await guest.page.locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]').first().waitFor({ timeout: 30_000 });
    results.push({ name: 'call', browserSeesHost: true });
    await guest.page.getByTestId('chat-toggle').click();
    await guest.page.locator('#chat-input').fill('Hallo aus dem Browser');
    await guest.page.locator('#chat-input').press('Enter');
  });
  await guest?.c.close();
} finally {
  await browser.close();
  server.kill();
}
console.log(JSON.stringify(results, null, 2));
process.exit(results.every((r) => r.screenshot !== 0 && !r.error) ? 0 : 1);
