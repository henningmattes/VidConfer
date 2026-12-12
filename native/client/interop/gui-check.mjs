// Starts the real Windows app (vidconfer.exe) with synthetic media against a browser host on
// the local server, joins automatically and takes screenshots of the call with the chat
// panel and with the participant list. The browser checks that the app's video arrives.
//
//   node native/client/interop/gui-check.mjs [--port 4862] [--app PATH] [--repo PATH] [--shots DIR]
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
const results = [];
const browser = await chromium.launch({
  args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'],
});
try {
  const context = await browser.newContext({ permissions: ['camera', 'microphone'] });
  // A moving person (tests/fixtures/astronaut.png, public domain) as the host camera, so the
  // browser's background replacement leaves something to see.
  const image = `data:image/png;base64,${(await readFile(resolve(repo, 'tests/fixtures/astronaut.png'))).toString('base64')}`;
  await context.addInitScript(({ image }) => {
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
  const page = await context.newPage();
  await page.goto(`${origin}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
  await page.locator('#display-name').waitFor();
  const invite = await page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
  await page.locator('#display-name').fill('Gastgeberin');
  await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'), undefined, { timeout: 60_000 });
  await page.getByTestId('join-button').click();
  await page.locator('.call-toolbar').waitFor();
  await page.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click();
  {
    // The preview page, without joining.
    const shot = resolve(artifacts, 'gui-preview.png');
    await rm(shot, { force: true });
    const child = spawn(app, [invite], {
      env: { ...process.env, VIDCONFER_SYNTHETIC: '1', VIDCONFER_SCREENSHOT: shot, VIDCONFER_SCREENSHOT_AFTER: '6' },
      stdio: 'ignore',
    });
    const exited = await Promise.race([new Promise((r) => child.once('exit', () => r(true))), sleep(30_000).then(() => false)]);
    if (!exited) child.kill();
    results.push({ panel: 'preview', screenshot: existsSync(shot) ? (await readFile(shot)).length : 0 });
  }
  for (const panel of ['chat', 'participants']) {
    const shot = resolve(artifacts, `gui-${panel}.png`);
    await rm(shot, { force: true });
    const child = spawn(app, [invite], {
      env: {
        ...process.env,
        VIDCONFER_SYNTHETIC: '1',
        VIDCONFER_JOIN_AS: 'Windows-App',
        VIDCONFER_PANEL: panel,
        VIDCONFER_SCREENSHOT: shot,
        VIDCONFER_SCREENSHOT_AFTER: '14',
      },
      stdio: 'ignore',
    });
    const tile = page.locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]');
    await tile.first().waitFor({ timeout: 30_000 });
    if (panel === 'chat') {
      await page.getByTestId('chat-toggle').click();
      await page.locator('#chat-input').fill('Willkommen in der Windows-App!');
      await page.locator('#chat-input').press('Enter');
    }
    const ok = await page
      .waitForFunction(() => {
        const v = document.querySelector('.camera-gallery .video-tile:not(.is-self) video');
        return v && v.videoWidth > 0 && v.currentTime > 1;
      }, undefined, { timeout: 20_000 })
      .then(() => true, () => false);
    results.push({ panel, browserSeesAppVideo: ok });
    const exited = await Promise.race([new Promise((r) => child.once('exit', () => r(true))), sleep(40_000).then(() => false)]);
    if (!exited) child.kill();
    results.push({ panel, screenshot: existsSync(shot) ? (await readFile(shot)).length : 0 });
    await page.locator('.camera-gallery .video-tile:not(.is-self)').waitFor({ state: 'detached', timeout: 15_000 }).catch(() => {});
    if (panel === 'chat') await page.getByTestId('chat-toggle').click();
  }
} finally {
  await browser.close();
  server.kill();
}
console.log(JSON.stringify(results, null, 2));
process.exit(results.every((r) => r.browserSeesAppVideo !== false && r.screenshot !== 0) ? 0 : 1);
