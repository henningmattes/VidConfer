// Starts the real Windows app (vidconfer.exe) with synthetic media against a browser host and
// a browser guest on the local server and takes screenshots of every page of the interface:
// start page, preview, the call with the chat panel and with the participant list, the device
// and the leave dialog, an own screen share and the whiteboard. The browser checks that the
// app's video arrives, and a screenshot of the web app's call page is taken for comparison.
//
//   node native/client/interop/gui-check.mjs [--port 4862] [--app PATH] [--repo PATH] [--shots DIR]
//                                            [--only start,preview,chat,participants,devices,leave,share,whiteboard]
//
// Uses the diagnostic environment variables of vidconfer.exe (see src/main.rs). Screenshots
// land in native/client/interop/artifacts/gui-*.png. A visible desktop session is needed.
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
const port = Number(option('port', '4862'));
// Other test runs on this machine use lower ports; 4861 and up are free for these checks.
if (!(port >= 4861 && port <= 4899)) throw new Error('Only ports 4861-4899 may be used.');
const origin = `http://localhost:${port}`;
const targetDir = process.env.CARGO_TARGET_DIR || resolve(workspace, 'target');
const app = option('app') || resolve(targetDir, 'release/vidconfer.exe');
if (!existsSync(app)) throw new Error('Build the app first: cargo build --release -p vidconfer-app');
// Screenshots may go outside the repository (--shots DIR).
const artifacts = resolve(option('shots', resolve(here, 'artifacts')));
const dataDir = resolve(here, `server-data-gui-${port}`);
const only = option('only')?.split(',');
await mkdir(artifacts, { recursive: true });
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

/** Runs the app until it has written its screenshot and closed itself. */
async function appShot(name, link, env, after, during) {
  if (only && !only.includes(name)) return;
  const shot = resolve(artifacts, `gui-${name}.png`);
  await rm(shot, { force: true });
  const child = spawn(app, link ? [link] : [], {
    env: { ...process.env, VIDCONFER_SYNTHETIC: '1', VIDCONFER_SCREENSHOT: shot, VIDCONFER_SCREENSHOT_AFTER: String(after), ...env },
    stdio: 'ignore',
  });
  const exit = new Promise((r) => child.once('exit', () => r(true)));
  if (during) await during().catch((e) => results.push({ name, error: String(e).split('\n')[0] }));
  const exited = await Promise.race([exit, sleep((after + 30) * 1000).then(() => false)]);
  if (!exited) child.kill();
  results.push({ name, screenshot: existsSync(shot) ? (await readFile(shot)).length : 0 });
}

const results = [];
const browser = await chromium.launch({
  args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'],
});
try {
  // A moving person (tests/fixtures/astronaut.png, public domain) as the browser cameras, so
  // the browser's background replacement leaves something to see.
  const image = `data:image/png;base64,${(await readFile(resolve(repo, 'tests/fixtures/astronaut.png'))).toString('base64')}`;
  const camera = ({ image, backdrop }) => {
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
        c.fillStyle = backdrop;
        c.fillRect(0, 0, 1280, 720);
        c.drawImage(picture, Math.sin((performance.now() - start) / 700) * 220, 0, 1280, 720);
      }, 50);
      return canvas.captureStream(20);
    };
  };
  const newPage = async (backdrop) => {
    const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 800 } });
    await context.addInitScript(camera, { image, backdrop });
    return context.newPage();
  };
  const page = await newPage('#6d7f8c');
  await page.goto(`${origin}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
  await page.locator('#display-name').waitFor();
  const invite = await page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
  const enter = async (p, name) => {
    await p.locator('#display-name').fill(name);
    await p.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
    await p.waitForFunction(() => document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'), undefined, { timeout: 60_000 });
    await p.getByTestId('join-button').click();
    await p.locator('.call-toolbar').waitFor();
    await p.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click();
  };
  await enter(page, 'Gastgeberin');

  // The start page (no link) and the preview page (link, without joining).
  await appShot('start', null, {}, 4);
  await appShot('preview', invite, {}, 6);

  // A second browser participant, so the call shows three people.
  const guest = await newPage('#8c7d6d');
  await guest.goto(invite);
  await enter(guest, 'Mira Okafor');

  const connected = async () => {
    await page.locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]').nth(1).waitFor({ timeout: 30_000 });
  };
  const appGone = async () => {
    await page
      .waitForFunction(() => document.querySelectorAll('.camera-gallery .video-tile:not(.is-self)').length <= 1, undefined, { timeout: 15_000 })
      .catch(() => {});
  };
  const runs = [
    { name: 'chat', env: { VIDCONFER_PANEL: 'chat' }, after: 16 },
    { name: 'participants', env: { VIDCONFER_PANEL: 'participants' }, after: 14 },
    { name: 'devices', env: { VIDCONFER_PANEL: 'devices' }, after: 12 },
    { name: 'leave', env: { VIDCONFER_PANEL: 'leave' }, after: 12 },
    { name: 'share', env: { VIDCONFER_SHARE: 'synthetic' }, after: 16 },
    {
      name: 'whiteboard',
      env: { VIDCONFER_PANEL: 'whiteboard', VIDCONFER_DRAW: '1200;2500;4800;3800;4;1|5500;2000;9000;2500;2;1|5500;6000;7000;8500;3;0|7000;8500;9200;5500;3;0' },
      after: 16,
    },
  ];
  for (const run of runs) {
    await appShot(run.name, invite, { VIDCONFER_JOIN_AS: 'Windows-App', ...run.env }, run.after, async () => {
      await connected();
      if (run.name === 'chat') {
        await page.getByTestId('chat-toggle').click();
        await page.locator('#chat-input').fill('Willkommen in der Windows-App!');
        await page.locator('#chat-input').press('Enter');
        await guest.getByTestId('chat-toggle').click();
        await guest.locator('#chat-input').fill('Hallo! Ich teile gleich die Folien.');
        await guest.locator('#chat-input').press('Enter');
        const ok = await page
          .waitForFunction(() => {
            const tile = [...document.querySelectorAll('.camera-gallery .video-tile:not(.is-self)')].find((t) => t.textContent.includes('Windows-App'));
            const v = tile?.querySelector('video');
            return v && v.videoWidth > 0 && v.currentTime > 1;
          }, undefined, { timeout: 20_000 })
          .then(() => true, () => false);
        results.push({ name: 'chat', browserSeesAppVideo: ok });
        await sleep(3000);
        // The web app's call page at the same size, for comparison.
        await page.screenshot({ path: resolve(artifacts, 'gui-web-call.png') });
      }
    });
    await appGone();
    if (run.name === 'chat') {
      await page.getByTestId('chat-toggle').click();
      await guest.getByTestId('chat-toggle').click();
    }
  }
} finally {
  await browser.close();
  server.kill();
}
console.log(JSON.stringify(results, null, 2));
process.exit(results.every((r) => r.browserSeesAppVideo !== false && r.screenshot !== 0 && !r.error) ? 0 : 1);
