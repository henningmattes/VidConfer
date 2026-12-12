import { chromium } from '@playwright/test';
import { mkdir, writeFile } from 'node:fs/promises';
import { buildServer } from '../apps/server/app.ts';
import { installMediaInstrumentation } from '../tests/browser/helpers.ts';

const count = Number(process.env.PARTICIPANTS || 30);
if (!Number.isInteger(count) || count < 2 || count > 30)
  throw new Error('PARTICIPANTS must be 2..30');
const profiles = (process.env.MICROPHONES || '0,2')
  .split(',')
  .map(Number)
  .filter((n) => Number.isInteger(n) && n >= 0 && n <= count);
const screens = Number(process.env.LOAD_SCREENS || 0);
const origin = 'http://localhost:4311';
const server = await buildServer({ database: ':memory:', origins: [origin] });
await server.listen({ port: 4311, host: '127.0.0.1' });
const browser = await chromium.launch({
  headless: true,
  args: [
    '--use-fake-device-for-media-stream',
    '--use-fake-ui-for-media-stream',
    '--autoplay-policy=no-user-gesture-required',
    '--disable-background-timer-throttling',
    '--disable-renderer-backgrounding',
  ],
});
const contexts = [];
const pages = [];
const results = [];
const errors = [];
const external = new Set();
const failedHttp = [];
const started = Date.now();
let cleaning = false;
async function cleanup() {
  if (cleaning) return;
  cleaning = true;
  await browser.close();
  await server.close();
}
process.once('SIGINT', () => {
  void cleanup().then(() => process.exit(130));
});
try {
  async function participant(index, link) {
    const context = await browser.newContext({
      permissions: ['camera', 'microphone'],
      viewport: { width: 960, height: 680 },
    });
    contexts.push(context);
    await installMediaInstrumentation(context);
    context.on('request', (request) => {
      if (
        !request.url().startsWith(origin) &&
        !request.url().startsWith('data:') &&
        !request.url().startsWith('blob:')
      )
        external.add(new URL(request.url()).origin);
    });
    const page = await context.newPage();
    pages[index] = page;
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('response', (response) => {
      if (response.status() >= 400)
        failedHttp.push({
          status: response.status(),
          path: new URL(response.url()).pathname.replace(/[0-9a-f]{8}-[0-9a-f-]{27,}/gi, '[room]'),
        });
    });
    await page.goto(link || origin);
    if (!link) {
      await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
      await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
      await page.locator('#display-name').waitFor();
      link = await page.locator('.preview-invite input[aria-label="Einladungslink"]').inputValue();
      if (!link || !new URL(link).pathname.startsWith('/room/'))
        throw new Error('Test setup did not obtain a room invitation');
    }
    await page.locator('#display-name').fill(`Test ${String(index + 1).padStart(2, '0')}`);
    await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
    await page.waitForFunction(
      () =>
        document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'),
      undefined,
      { timeout: 60_000 },
    );
    await page.getByTestId('join-button').click();
    return link;
  }
  const link = await participant(0);
  for (let first = 1; first < count; first += 2) {
    await Promise.all(
      Array.from({ length: Math.min(2, count - first) }, (_, i) => participant(first + i, link)),
    );
    console.log(`Beigetreten: ${Math.min(count, first + 2)}/${count}`);
  }
  if (screens === 2) {
    await pages[0].bringToFront();
    await pages[0].getByRole('button', { name: 'Bildschirm teilen', exact: true }).click();
    await pages[0].getByRole('button', { name: 'Weiteres Fenster', exact: true }).click();
  }
  const snapshot = async () =>
    Promise.all(
      pages.map((page) =>
        page.evaluate(() => {
          const tiles = [...document.querySelectorAll('.camera-gallery .video-tile:not(.is-self)')];
          const videos = tiles.map((t) => t.querySelector('video')).filter(Boolean);
          return {
            peers: tiles.length,
            connected: tiles.filter((t) => t.getAttribute('data-status') === 'connected').length,
            playing: videos.filter((v) => v.videoWidth > 0 && v.currentTime > 0.5).length,
            frames: videos.reduce(
              (n, v) => n + (v.getVideoPlaybackQuality?.().totalVideoFrames || 0),
              0,
            ),
            cameras: videos.map((v) => ({
              peer: v.closest('[data-peer-id]').getAttribute('data-peer-id'),
              frames: v.getVideoPlaybackQuality?.().totalVideoFrames || 0,
              width: v.videoWidth,
            })),
            screensPlaying: [...document.querySelectorAll('.shared-stage .is-screen video')].filter(
              (v) => v.videoWidth > 0 && v.currentTime > 0.5,
            ).length,
            minimumWidth: Math.min(...videos.map((v) => v.videoWidth)),
            rawSent: (window.__attachments || []).some(
              (t) => t.kind === 'video' && window.__rawCamera.some((r) => r.id === t.id),
            ),
            rtcProblems: window.__rtcTrace.pcs
              .map((pc, i) => ({
                index: i,
                connection: pc.connectionState,
                ice: pc.iceConnectionState,
                signaling: pc.signalingState,
                local: pc.localDescription?.type,
                remote: pc.remoteDescription?.type,
                localSections: (pc.localDescription?.sdp || '')
                  .split('\r\n')
                  .filter((l) => l.startsWith('m='))
                  .map((l) => ({ kind: l.split(' ')[0], rejected: l.split(' ')[1] === '0' })),
                transceivers: pc.getTransceivers().map((t) => ({
                  direction: t.direction,
                  current: t.currentDirection,
                  stopped: t.stopped,
                  send: t.sender.track?.kind,
                  receive: t.receiver.track.kind,
                })),
              }))
              .filter((pc) => pc.connection !== 'connected'),
            rtcErrors: window.__rtcTrace.errors,
            allTilesInViewport: tiles.every((t) => {
              const r = t.getBoundingClientRect();
              return r.width > 0 && r.height > 0 && r.top >= 0 && r.bottom <= innerHeight;
            }),
          };
        }),
      ),
    );
  let snapshotData = [];
  const deadline = Date.now() + Number(process.env.LOAD_WAIT_SECONDS || 180) * 1000;
  while (Date.now() < deadline) {
    snapshotData = await snapshot();
    const connected = snapshotData.reduce((n, s) => n + s.connected, 0);
    const playing = snapshotData.reduce((n, s) => n + s.playing, 0);
    console.log(
      `Medien: ${connected}/${count * (count - 1)} Verbindungen, ${playing} laufende Empfangsvideos`,
    );
    if (
      snapshotData.every(
        (s) => s.connected === count - 1 && s.playing === count - 1 && s.screensPlaying >= screens,
      )
    )
      break;
    await new Promise((resolve) => setTimeout(resolve, 2000));
  }
  for (const microphones of profiles) {
    for (let i = 0; i < pages.length; i++) {
      const button = pages[i].getByRole('button', {
        name: i < microphones ? 'Mikrofon einschalten' : 'Mikrofon ausschalten',
        exact: true,
      });
      if (await button.count()) await button.click();
    }
    const before = await snapshot();
    await new Promise((resolve) => setTimeout(resolve, 8000));
    const after = await snapshot();
    results.push({
      microphones,
      snapshots: after,
      framesAdvancedEverywhere: after.every(
        (s, i) =>
          s.cameras.length === count - 1 &&
          s.cameras.every(
            (camera) =>
              camera.frames > (before[i].cameras.find((c) => c.peer === camera.peer)?.frames ?? 0),
          ),
      ),
      allConnected: after.every(
        (s) => s.connected === count - 1 && s.playing === count - 1 && s.screensPlaying >= screens,
      ),
      allCamerasInViewport: after.every((s) => s.allTilesInViewport),
      noRawCameraAttached: after.every((s) => !s.rawSent),
    });
    console.log(
      `Profil ${microphones} Mikrofone: ${results.at(-1).allConnected ? 'alle Medienverbindungen' : 'unvollständig'}, Bildfortschritt ${results.at(-1).framesAdvancedEverywhere}`,
    );
  }
  await mkdir('artifacts', { recursive: true });
  await pages[0].screenshot({ path: `artifacts/load-${count}.png` });
  const report = {
    date: new Date().toISOString(),
    participants: count,
    screens,
    frameObservationSeconds: 8,
    elapsedSeconds: (Date.now() - started) / 1000,
    environment:
      'Single Windows host, Chromium headless, isolated browser contexts, loopback, synthetic NASA human camera and synthetic windows, real local WASM inference and native WebRTC; no WAN or real mobile devices',
    results,
    errors,
    externalOrigins: [...external],
  };
  await writeFile(`artifacts/load-${count}.json`, JSON.stringify(report, null, 2));
  console.log(
    JSON.stringify({
      participants: count,
      profiles: results.map(
        ({
          microphones,
          allConnected,
          framesAdvancedEverywhere,
          allCamerasInViewport,
          noRawCameraAttached,
        }) => ({
          microphones,
          allConnected,
          framesAdvancedEverywhere,
          allCamerasInViewport,
          noRawCameraAttached,
        }),
      ),
      errors: errors.length,
      externalOrigins: [...external],
    }),
  );
  if (
    !results.every(
      (r) =>
        r.allConnected &&
        r.framesAdvancedEverywhere &&
        r.allCamerasInViewport &&
        r.noRawCameraAttached,
    ) ||
    errors.length ||
    external.size
  )
    process.exitCode = 1;
} catch (error) {
  const diagnostic = {
    error: String(error).replace(/https?:\/\/[^\s]+#\S+/g, '[invitation redacted]'),
    failedHttp,
    errors,
    pages: await Promise.all(
      pages.map(async (page) => ({
        body: await page
          .locator('body')
          .innerText({ timeout: 2000 })
          .then((s) => s.slice(0, 900))
          .catch(() => 'unavailable'),
      })),
    ),
  };
  await mkdir('artifacts', { recursive: true });
  await writeFile(`artifacts/load-${count}-failure.json`, JSON.stringify(diagnostic, null, 2));
  console.error(
    JSON.stringify({
      error: diagnostic.error,
      failedHttp,
      errors,
      detailsFile: `artifacts/load-${count}-failure.json`,
    }),
  );
  process.exitCode = 1;
} finally {
  await cleanup();
}
