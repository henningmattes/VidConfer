// Automated interop run: browser host (Chromium via Playwright, fake camera/microphone)
// and the native Rust guest (vidconfer-p2p-probe) in one real VidConfer room.
//
//   node native/p2p/interop/run-interop.mjs [--roles offerer,answerer] [--duration 20]
//        [--probe PATH] [--port 4411] [--headed]
//
// Starts the repository's own Node server on an unused port in 4410-4419 (never a server it
// did not start), with DATA_DIR inside native/p2p/interop/server-data. Writes logs, reports
// and screenshots to native/p2p/interop/artifacts and exits non-zero if any check fails.
import { spawn, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createConnection } from 'node:net';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as sleep } from 'node:timers/promises';
import { chromium } from '@playwright/test';

const here = dirname(fileURLToPath(import.meta.url));
const workspace = resolve(here, '..');
const repo = resolve(workspace, '../..');
const artifacts = resolve(here, 'artifacts');
const dataDir = resolve(here, 'server-data');

const option = (name, fallback) => {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 ? process.argv[i + 1] : fallback;
};
const port = Number(option('port', '4411'));
const roles = option('roles', 'offerer,answerer').split(',');
const duration = Number(option('duration', '20'));
const headed = process.argv.includes('--headed');
if (!(port >= 4410 && port <= 4419)) throw new Error('Only ports 4410-4419 may be used.');
const origin = `http://localhost:${port}`;
const exe = process.platform === 'win32' ? '.exe' : '';
const probe =
  (option('probe') && resolve(option('probe'))) ||
  [
    resolve(workspace, `target/release/vidconfer-p2p-probe${exe}`),
    resolve(workspace, `target/debug/vidconfer-p2p-probe${exe}`),
  ].find((p) => existsSync(p));
if (!probe) throw new Error('Build the probe first: cargo build --release -p vidconfer-p2p-probe');

const log = (...a) => console.log(`[interop ${new Date().toISOString().slice(11, 23)}]`, ...a);
const checks = [];
const check = (name, ok, detail = '') => {
  checks.push({ name, ok: !!ok, detail });
  log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail ? ` - ${detail}` : ''}`);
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
    log('Building the app (npm ci --ignore-scripts, npm run build) …');
    const npm = process.platform === 'win32' ? 'npm.cmd' : 'npm';
    for (const args of [['ci', '--ignore-scripts'], ['run', 'build']]) {
      const r = spawnSync(npm, args, { cwd: repo, stdio: 'inherit', shell: process.platform === 'win32' });
      if (r.status !== 0) throw new Error(`npm ${args.join(' ')} failed`);
    }
  }
  await rm(dataDir, { recursive: true, force: true });
  await mkdir(dataDir, { recursive: true });
  const server = spawn(process.execPath, ['dist/server/apps/server/index.js'], {
    cwd: repo,
    env: {
      ...process.env,
      PORT: String(port),
      HOST: '127.0.0.1',
      ALLOWED_ORIGIN: origin,
      DATA_DIR: dataDir,
      STUN_URLS: '',
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  // Never leave the server behind, even if this script crashes.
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

// Keeps every RTCPeerConnection of the page reachable for stats, and replaces the camera
// with a moving picture of a person (tests/fixtures/astronaut.png, public domain), so the
// local background replacement keeps a person that moves and the Rust side can verify that
// the received video changes. Chromium's own fake camera has no person: after background
// replacement its picture is nearly constant.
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
    const canvas = document.createElement('canvas');
    canvas.width = 1280;
    canvas.height = 720;
    const context = canvas.getContext('2d');
    const stream = canvas.captureStream(20);
    const start = performance.now();
    const timer = setInterval(() => {
      const t = (performance.now() - start) / 1000;
      context.fillStyle = '#6d7f8c';
      context.fillRect(0, 0, canvas.width, canvas.height);
      context.drawImage(picture, Math.sin(t * 1.5) * 220, 0, canvas.width, canvas.height);
    }, 50);
    stream.getVideoTracks().forEach((track) => track.addEventListener('ended', () => clearInterval(timer)));
    return stream;
  };
}

async function inboundStats(page) {
  return page.evaluate(async () => {
    const out = [];
    for (const pc of window.__pcs) {
      const report = await pc.getStats();
      const codecs = new Map();
      report.forEach((s) => s.type === 'codec' && codecs.set(s.id, s.mimeType));
      report.forEach((s) => {
        if (s.type === 'inbound-rtp')
          out.push({
            kind: s.kind,
            codec: codecs.get(s.codecId),
            framesDecoded: s.framesDecoded,
            frameWidth: s.frameWidth,
            frameHeight: s.frameHeight,
            framesPerSecond: s.framesPerSecond,
            totalSamplesReceived: s.totalSamplesReceived,
            audioLevel: s.audioLevel,
            bytesReceived: s.bytesReceived,
          });
      });
    }
    return out;
  });
}

async function runRole(browser, role) {
  log(`=== round: probe as ${role}`);
  const context = await browser.newContext({
    permissions: ['camera', 'microphone'],
    viewport: { width: 1280, height: 860 },
  });
  await context.addInitScript(instrument, { image: personImage });
  const page = await context.newPage();
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  const external = new Set();
  context.on('request', (r) => {
    const u = r.url();
    if (!u.startsWith(origin) && !u.startsWith('blob:') && !u.startsWith('data:')) external.add(new URL(u).origin);
  });
  let probeProcess;
  try {
    await page.goto(`${origin}/`);
    await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
    await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
    await page.locator('#display-name').waitFor();
    const invite = await page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
    check(`${role}: guest invitation link created`, /#k=.+&a=.+&p=/.test(invite) && !/[#&]s=/.test(invite));
    await page.locator('#display-name').fill('Gastgeber');
    await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
    await page.waitForFunction(
      () => document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'),
      undefined,
      { timeout: 60_000 },
    );
    await page.getByTestId('join-button').click();
    await page.locator('.call-toolbar').waitFor();
    await page.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click();
    log('host is in the call with camera and microphone');

    const reportPath = resolve(artifacts, `probe-${role}.json`);
    const logPath = resolve(artifacts, `probe-${role}.log`);
    const started = Date.now();
    probeProcess = spawn(
      probe,
      ['--invite-stdin', '--role', role, '--duration', String(duration), '--timeout', '90', '--report', reportPath],
      { cwd: workspace, stdio: ['pipe', 'pipe', 'pipe'] },
    );
    let probeOut = '';
    let probeErr = '';
    probeProcess.stdout.on('data', (d) => (probeOut += d));
    probeProcess.stderr.on('data', (d) => (probeErr += d));
    probeProcess.stdin.end(invite);
    const exited = new Promise((done) => {
      probeProcess.once('exit', (code) => done(code));
      probeProcess.once('error', (error) => done(`spawn error: ${error.message}`));
    });

    // Browser side: the Rust participant appears, connects and its video plays.
    const tile = page.locator('.camera-gallery .video-tile:not(.is-self)').first();
    await tile.waitFor({ timeout: 60_000 });
    await page
      .locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]')
      .first()
      .waitFor({ timeout: 60_000 });
    const connectedAfter = Date.now() - started;
    check(`${role}: browser shows the Rust participant as connected`, true, `${connectedAfter} ms after probe start`);
    const name = await tile.locator('.tile-name').textContent();
    check(`${role}: participant name from the host-signed admission`, name?.trim() === 'Rust-Probe', name ?? '');
    const video = tile.locator('video');
    await page.waitForFunction(
      () => {
        const v = document.querySelector('.camera-gallery .video-tile:not(.is-self) video');
        return v && v.videoWidth > 0 && v.currentTime > 0.5;
      },
      undefined,
      { timeout: 30_000 },
    );
    const sample = () =>
      video.evaluate((v) => {
        const canvas = document.createElement('canvas');
        canvas.width = v.videoWidth;
        canvas.height = v.videoHeight;
        const c = canvas.getContext('2d');
        c.drawImage(v, 0, 0);
        const data = c.getImageData(0, 0, canvas.width, canvas.height).data;
        let hash = 0;
        for (let i = 0; i < data.length; i += 97) hash = (hash * 31 + data[i]) | 0;
        return {
          width: v.videoWidth,
          height: v.videoHeight,
          currentTime: v.currentTime,
          frames: v.getVideoPlaybackQuality().totalVideoFrames,
          hash,
        };
      });
    const first = await sample();
    await sleep(3000);
    const second = await sample();
    check(
      `${role}: browser renders the Rust test pattern at 320x180`,
      first.width === 320 && first.height === 180,
      `${first.width}x${first.height}`,
    );
    check(
      `${role}: Rust video is progressing in the browser`,
      second.currentTime > first.currentTime + 2 && second.frames > first.frames + 10 && second.hash !== first.hash,
      `currentTime ${first.currentTime.toFixed(1)} -> ${second.currentTime.toFixed(1)}, frames ${first.frames} -> ${second.frames}`,
    );
    const flags = await tile.evaluate((t) => ({
      camera: t.getAttribute('data-camera-on'),
      speaking: t.classList.contains('is-speaking'),
    }));
    check(
      `${role}: media message announces camera and microphone`,
      flags.camera === 'true' && flags.speaking,
      JSON.stringify(flags),
    );
    const stats = await inboundStats(page);
    const inboundVideo = stats.find((s) => s.kind === 'video' && s.framesDecoded > 0);
    const inboundAudio = stats.find((s) => s.kind === 'audio');
    check(
      `${role}: browser decodes Rust video (inbound-rtp)`,
      inboundVideo?.framesDecoded > 20,
      inboundVideo ? `${inboundVideo.framesDecoded} frames, ${inboundVideo.codec}, ${inboundVideo.framesPerSecond ?? '?'} fps` : 'none',
    );
    check(
      `${role}: browser receives Rust audio`,
      inboundAudio?.totalSamplesReceived > 48_000 && inboundAudio.audioLevel > 0.01,
      inboundAudio
        ? `${inboundAudio.totalSamplesReceived} samples, level ${inboundAudio.audioLevel?.toFixed(3)}, ${inboundAudio.codec}`
        : 'none',
    );
    await page.screenshot({ path: resolve(artifacts, `host-${role}.png`) });

    const code = await Promise.race([exited, sleep((duration + 120) * 1000).then(() => 'timeout')]);
    await writeFile(logPath, probeErr);
    if (code === 'timeout') probeProcess.kill();
    let report = {};
    try {
      report = JSON.parse(probeOut);
    } catch {
      /* checked below */
    }
    check(`${role}: probe exited successfully`, code === 0, `exit code ${code}`);
    const remoteVideo = (report.remoteTracks || []).filter((t) => t.kind !== 'audio');
    const remoteAudio = (report.remoteTracks || []).filter((t) => t.kind === 'audio');
    const frames = remoteVideo.reduce((n, t) => n + t.frames, 0);
    const distinct = Math.max(0, ...remoteVideo.map((t) => t.distinctPictures || 0));
    check(
      `${role}: probe decoded the host's camera`,
      frames >= 50 && distinct > 10,
      `${frames} frames, ${distinct} distinct pictures, ${remoteVideo.map((t) => `${t.width}x${t.height}`).join(', ')}`,
    );
    check(
      `${role}: probe received the host's microphone`,
      remoteAudio.some((t) => t.frames > 100 && t.audioEnergy > 0),
      remoteAudio.map((t) => `${t.frames} x 10 ms, energy ${t.audioEnergy}`).join(', '),
    );
    check(`${role}: probe reported no protocol errors`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    // After the probe left, the browser removes it (signed `leave` over the data channel).
    await page
      .locator('.camera-gallery .video-tile:not(.is-self)')
      .waitFor({ state: 'detached', timeout: 15_000 })
      .then(
        () => check(`${role}: browser removed the Rust participant after it left`, true),
        () => check(`${role}: browser removed the Rust participant after it left`, false),
      );
    check(`${role}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
    check(`${role}: no external requests`, external.size === 0, [...external].join(', '));
    return { role, report, browser: { first, second, stats, connectedAfterMs: connectedAfter } };
  } finally {
    if (probeProcess && probeProcess.exitCode === null) probeProcess.kill();
    await context.close();
  }
}

await rm(artifacts, { recursive: true, force: true });
await mkdir(artifacts, { recursive: true });
const personImage = `data:image/png;base64,${(await readFile(resolve(repo, 'tests/fixtures/astronaut.png'))).toString('base64')}`;
const { server, output } = await startServer();
log(`server running on ${origin} (pid ${server.pid}), probe: ${probe}`);
let browser;
const rounds = [];
try {
  browser = await chromium.launch({
    headless: !headed,
    args: [
      '--use-fake-device-for-media-stream',
      '--use-fake-ui-for-media-stream',
      '--autoplay-policy=no-user-gesture-required',
    ],
  });
  for (const role of roles) rounds.push(await runRole(browser, role));
} catch (error) {
  check('interop run completed', false, String(error?.stack || error));
} finally {
  await browser?.close();
  server.kill();
  await writeFile(resolve(artifacts, 'server.log'), output());
}
const ok = checks.every((c) => c.ok);
const summary = {
  ok,
  passed: checks.filter((c) => c.ok).length,
  failed: checks.filter((c) => !c.ok).length,
  checks,
  rounds: rounds.map((r) => ({
    role: r.role,
    timeline: r.report.timeline,
    process: r.report.process,
    sent: r.report.sent,
    remoteTracks: r.report.remoteTracks,
    probeRtp: r.report.rtpStats,
    browserInbound: r.browser.stats,
    browserConnectedAfterMs: r.browser.connectedAfterMs,
  })),
};
await writeFile(resolve(artifacts, 'summary.json'), JSON.stringify(summary, null, 2));
log(`${summary.passed} passed, ${summary.failed} failed; details in ${resolve(artifacts, 'summary.json')}`);
process.exit(ok ? 0 : 1);
