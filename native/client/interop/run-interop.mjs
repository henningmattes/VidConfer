// Automated interop run: a browser host (Chromium via Playwright, the real web app) and the
// native client's core (vidconfer-headless, synthetic camera and microphone) in one real
// VidConfer room on the repository's own Node server.
//
//   node native/client/interop/run-interop.mjs [--rounds main,waiting] [--port 4861]
//        [--headless-bin PATH] [--repo PATH] [--headed] [--resolution-stages 360p,720p,auto]
//
// Round "main" (native client makes the first offer, stays ~100 s so that its admission is
// renewed): video and audio in both directions, chat in both directions, a host deletion of
// the native client's message, microphone off/on seen by the browser, the host's mute request
// carried out by the native client, departure.
// Round "waiting" (browser makes the first offer): waiting room on, the host admits the native
// client, media and chat flow.
// Round "resolution" (not in the default set): the sending resolution 360p, 720p and auto.
//
// Starts the server of `--repo` (default: this repository; build it first or let the script
// run `npm ci --ignore-scripts && npm run build`) on an unused port in 4861-4899 with its own
// DATA_DIR and never reuses a server it did not start. Writes logs, reports and screenshots to
// native/client/interop/artifacts and exits non-zero if any check fails.
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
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
const port = Number(option('port', '4861'));
const dataDir = resolve(here, `server-data-${port}`);
const rounds = option('rounds', 'main,waiting,renew').split(',');
const headed = process.argv.includes('--headed');
// Other test runs on this machine use lower ports; 4861 and up are free for these checks.
if (!(port >= 4861 && port <= 4899)) throw new Error('Only ports 4861-4899 may be used.');
const origin = `http://localhost:${port}`;
const exe = process.platform === 'win32' ? '.exe' : '';
const targetDir = process.env.CARGO_TARGET_DIR || resolve(workspace, 'target');
const headlessBin =
  (option('headless-bin') && resolve(option('headless-bin'))) ||
  [
    resolve(targetDir, `release/vidconfer-headless${exe}`),
    resolve(targetDir, `debug/vidconfer-headless${exe}`),
  ].find((p) => existsSync(p));
if (!headlessBin)
  throw new Error('Build the client first: cargo build --release -p vidconfer-core --bin vidconfer-headless');
const NATIVE = 'Windows-Test';

const log = (...a) => console.log(`[interop ${new Date().toISOString().slice(11, 23)}]`, ...a);
const checks = [];
const check = (name, ok, detail = '') => {
  checks.push({ name, ok: !!ok, detail: String(detail) });
  log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail ? ` - ${detail}` : ''}`);
};
const soft = async (name, promise, detail = '') => {
  try {
    await promise;
    check(name, true, detail);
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
    log(`Building the app in ${repo} (npm ci --ignore-scripts, npm run build) …`);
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
// picture of a person (tests/fixtures/astronaut.png, public domain), so the browser's local
// background replacement keeps a moving person the native side can see change.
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
          });
      });
    }
    return out;
  });
}

const tileSelector = '.camera-gallery .video-tile:not(.is-self)';

async function createRoom(page, waitingRoom) {
  await page.goto(`${origin}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  if (waitingRoom) await page.locator('#room-waiting').check();
  await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
  await page.locator('#display-name').waitFor();
  const invite = await page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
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
  return invite;
}

function startNative(round, args, invite, name = NATIVE) {
  const reportPath = resolve(artifacts, `native-${round}.json`);
  const child = spawn(headlessBin, ['--invite-stdin', '--name', name, '--report', reportPath, ...args], {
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
    started: Date.now(),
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

async function checkBrowserMedia(page, round, native) {
  const tile = page.locator(tileSelector).first();
  await tile.waitFor({ timeout: 60_000 });
  await page.locator(`${tileSelector}[data-status="connected"]`).first().waitFor({ timeout: 60_000 });
  check(`${round}: browser shows the native participant as connected`, true, `${Date.now() - native.started} ms after start`);
  const name = (await tile.locator('.tile-name').textContent())?.trim();
  check(`${round}: name from the host-signed admission`, name === NATIVE, name);
  await page.waitForFunction(
    (selector) => {
      const v = document.querySelector(`${selector} video`);
      return v && v.videoWidth > 0 && v.currentTime > 0.5;
    },
    tileSelector,
    { timeout: 30_000 },
  );
  const sample = () =>
    tile.locator('video').evaluate((v) => {
      const canvas = document.createElement('canvas');
      canvas.width = v.videoWidth;
      canvas.height = v.videoHeight;
      const c = canvas.getContext('2d');
      c.drawImage(v, 0, 0);
      const data = c.getImageData(0, 0, canvas.width, canvas.height).data;
      let hash = 0;
      for (let i = 0; i < data.length; i += 97) hash = (hash * 31 + data[i]) | 0;
      return { width: v.videoWidth, height: v.videoHeight, currentTime: v.currentTime, frames: v.getVideoPlaybackQuality().totalVideoFrames, hash };
    });
  let first = await sample();
  await sleep(3000);
  let second = await sample();
  // Audio first: the main round's script switches the microphone off 15 s after the video.
  const stats = await inboundStats(page);
  const audio = stats.find((s) => s.kind === 'audio');
  // The encoder may start smaller while its bandwidth estimate ramps up (the "auto" profile
  // for a 640x360 pattern allows 300 kbit/s); wait up to 30 s for the full size.
  const sizes = [`${first.width}x${first.height}`];
  let waited = false;
  for (const until = Date.now() + 30_000; !(second.width === 640 && second.height === 360) && Date.now() < until; ) {
    if (sizes.at(-1) !== `${second.width}x${second.height}`) sizes.push(`${second.width}x${second.height}`);
    await sleep(500);
    second = await sample();
    waited = true;
  }
  if (sizes.at(-1) !== `${second.width}x${second.height}`) sizes.push(`${second.width}x${second.height}`);
  if (waited) {
    // Progress over another 3 s at the final size.
    first = second;
    await sleep(3000);
    second = await sample();
  }
  check(`${round}: browser renders the native test pattern at 640x360`, second.width === 640 && second.height === 360, sizes.join(' -> '));
  check(
    `${round}: native video is progressing in the browser`,
    second.currentTime > first.currentTime + 2 && second.frames > first.frames + 10 && second.hash !== first.hash,
    `frames ${first.frames} -> ${second.frames}`,
  );
  const video = (await inboundStats(page)).find((s) => s.kind === 'video' && s.framesDecoded > 0);
  check(`${round}: browser decodes native video (inbound-rtp)`, video?.framesDecoded > 20, video ? `${video.framesDecoded} frames, ${video.codec}` : 'none');
  check(
    `${round}: browser receives native audio`,
    audio?.totalSamplesReceived > 48_000 && audio.audioLevel > 0.01,
    audio ? `${audio.totalSamplesReceived} samples, level ${audio.audioLevel?.toFixed(3)}, ${audio.codec}` : 'none',
  );
  return { tile, stats };
}

function checkNativeReport(round, report, code, { minFrames = 50 } = {}) {
  check(`${round}: native client exited successfully`, code === 0, `exit code ${code}`);
  const remote = (report.remote || []).find((r) => r.name === 'Gastgeber') || {};
  check(
    `${round}: native client decoded the host's camera`,
    remote.videoFrames >= minFrames && remote.videoChanges > 10,
    `${remote.videoFrames} frames, ${remote.videoChanges} changes, ${remote.width}x${remote.height}`,
  );
  check(
    `${round}: native client received the host's microphone`,
    remote.audioFrames > 100 && remote.audioEnergy > 0,
    `${remote.audioFrames} x 10 ms, energy ${remote.audioEnergy}`,
  );
  check(`${round}: no protocol errors in the native client`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
}

async function roundMain(browser) {
  const round = 'main';
  log(`=== round ${round}: native client makes the first offer`);
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image: personImage });
  const page = await context.newPage();
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  const external = new Set();
  context.on('request', (r) => {
    const u = r.url();
    if (!u.startsWith(origin) && !u.startsWith('blob:') && !u.startsWith('data:')) external.add(new URL(u).origin);
  });
  let native;
  try {
    const invite = await createRoom(page, false);
    check(`${round}: guest invitation link created`, /#k=.+&a=.+&p=/.test(invite) && !/[#&]s=/.test(invite));
    native = startNative(round, [
      '--role', 'offerer', '--duration', '100', '--timeout', '90',
      '--script', '2:chat=Hallo aus Windows,15:mic-off,25:mic-on',
    ], invite);
    const { tile } = await checkBrowserMedia(page, round, native);

    // Chat: native -> browser, browser -> native, host deletes the native message.
    await page.getByTestId('chat-toggle').click();
    const fromNative = page.locator(`#chat-panel .chat-message:has-text("Hallo aus Windows")`);
    await soft(`${round}: browser shows the native chat message with the admitted name`, fromNative.waitFor({ timeout: 30_000 }).then(async () => {
      const meta = await fromNative.locator('.chat-meta strong').textContent();
      if (!meta?.includes(NATIVE)) throw new Error(`sender shown as ${meta}`);
    }));
    await page.locator('#chat-input').fill('Hallo aus dem Browser');
    await page.locator('#chat-input').press('Enter');
    await page.getByRole('button', { name: `Nachricht von ${NATIVE} löschen`, exact: true }).click();
    await soft(
      `${round}: host deletion shown in the browser`,
      page.locator('#chat-panel .chat-deleted').first().waitFor({ timeout: 10_000 }),
    );
    await page.getByRole('button', { name: 'Chat schließen', exact: true }).click();

    // Microphone off and on again from the native side, seen in the participant list.
    await page.getByRole('button', { name: /Teilnehmer/ }).first().click();
    const row = page.locator('.participant-row[data-peer-id]').first();
    await soft(`${round}: browser sees the native microphone switched off`, row.and(page.locator('[data-microphone-on="false"]')).waitFor({ timeout: 40_000 }));
    await soft(`${round}: browser sees the native microphone on again`, row.and(page.locator('[data-microphone-on="true"]')).waitFor({ timeout: 30_000 }));

    // The host asks the native client to switch its microphone off.
    await tile.getByTestId('mute-trigger').click();
    await page.getByTestId('mute-for-all').click();
    await soft(`${round}: native client carried out the host's mute request`, row.and(page.locator('[data-microphone-on="false"]')).waitFor({ timeout: 15_000 }));
    await page.screenshot({ path: resolve(artifacts, `host-${round}.png`) });

    const { code, report } = await native.finish(200_000);
    checkNativeReport(round, report, code);
    const chat = report.chat || [];
    const own = chat.find((e) => e.self && e.text === '' && e.deleted);
    check(`${round}: native chat message sent`, (report.chatSent || []).includes('Hallo aus Windows'));
    check(
      `${round}: native client received the host's message with host badge and admitted name`,
      chat.some((e) => !e.self && e.host && e.name === 'Gastgeber' && e.text === 'Hallo aus dem Browser'),
      JSON.stringify(chat.map((e) => ({ name: e.name, host: e.host, text: e.text, deleted: e.deleted }))),
    );
    check(`${round}: native client applied the host-signed deletion`, !!own);
    check(
      `${round}: native client shows the mute notice and keeps the microphone off`,
      (report.muteNotices || []).some((t) => t.startsWith('Der Gastgeber hat dein Mikrofon stummgeschaltet.')) &&
        report.sent?.microphoneOn === false,
      JSON.stringify(report.muteNotices),
    );
    check(`${round}: admission renewed during the call`, report.certificates >= 2, `${report.certificates} certificates`);
    check(`${round}: one relay connection (no reconnect needed)`, report.relayConnections === 1, report.relayConnections);
    await soft(
      `${round}: browser removed the native participant after it left`,
      page.locator(tileSelector).waitFor({ state: 'detached', timeout: 15_000 }),
    );
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
    check(`${round}: no external requests`, external.size === 0, [...external].join(', '));
    return report;
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

async function roundWaiting(browser) {
  const round = 'waiting';
  log(`=== round ${round}: waiting room, browser makes the first offer`);
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image: personImage });
  const page = await context.newPage();
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  let native;
  try {
    const invite = await createRoom(page, true);
    await page.getByRole('button', { name: /Teilnehmer/ }).first().click();
    native = startNative(round, ['--role', 'answerer', '--duration', '15', '--timeout', '90', '--script', '1:chat=Aus dem Warteraum zurück'], invite);
    const waiting = page.getByTestId('waiting-guest');
    await soft(`${round}: host sees the native client in the waiting room`, waiting.filter({ hasText: NATIVE }).waitFor({ timeout: 30_000 }));
    // Stay a few admission retries in the waiting room before admitting.
    await sleep(6000);
    check(`${round}: no media connection while waiting`, (await page.locator(tileSelector).count()) === 0);
    await page.getByRole('button', { name: `${NATIVE} zulassen`, exact: true }).click();
    await checkBrowserMedia(page, round, native);
    await page.getByTestId('chat-toggle').click();
    await soft(
      `${round}: chat after admission`,
      page.locator(`#chat-panel .chat-message:has-text("Aus dem Warteraum zurück")`).waitFor({ timeout: 30_000 }),
    );
    const { code, report } = await native.finish(120_000);
    checkNativeReport(round, report, code, { minFrames: 30 });
    check(`${round}: native client reported the waiting room`, report.waitingRoomSeen === true, (report.statuses || []).join(' | '));
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
    return report;
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

// The host denies a waiting guest and renews the invitation (signed `rotate`): the admitted
// native client stays connected and takes over the new link, the denied one is told so, and
// another waiting native client is turned away because its link no longer works.
async function roundRenew(browser) {
  const round = 'renew';
  log(`=== round ${round}: deny and renew the invitation`);
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image: personImage });
  const page = await context.newPage();
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  const natives = [];
  try {
    const invite = await createRoom(page, true);
    await page.getByRole('button', { name: /Teilnehmer/ }).first().click();
    const admitted = startNative('renew-admitted', ['--duration', '40', '--timeout', '90'], invite);
    natives.push(admitted);
    await page.getByRole('button', { name: `${NATIVE} zulassen`, exact: true }).click({ timeout: 30_000 });
    await checkBrowserMedia(page, round, admitted);
    const denied = startNative('renew-denied', ['--timeout', '60', '--min-frames', '0'], invite, 'Windows-Abgelehnt');
    const other = startNative('renew-other', ['--timeout', '60', '--min-frames', '0'], invite, 'Windows-Wartend');
    natives.push(denied, other);
    const waiting = page.getByTestId('waiting-guest');
    await soft(`${round}: two native clients in the waiting room`, waiting.nth(1).waitFor({ timeout: 30_000 }));
    await page.getByRole('button', { name: 'Windows-Abgelehnt ablehnen und Einladungslink erneuern', exact: true }).click();
    await page.getByTestId('confirm-deny-renew').click();
    const [d, o] = await Promise.all([denied.finish(90_000), other.finish(90_000)]);
    check(`${round}: denied native client is told so`, d.report.reason === 'Der Gastgeber hat deine Teilnahme abgelehnt.', d.report.reason);
    check(
      `${round}: waiting native client learns that the link was renewed`,
      String(o.report.reason).includes('Der Gastgeber hat den Einladungslink erneuert'),
      o.report.reason,
    );
    await page.getByRole('contentinfo').getByRole('button', { name: 'Einladen', exact: true }).click();
    const newLink = await page.locator('#invitation').inputValue();
    check(`${round}: host has a renewed link`, newLink !== invite);
    await page.keyboard.press('Escape');
    const { code, report } = await admitted.finish(120_000);
    checkNativeReport(round, report, code, { minFrames: 30 });
    check(`${round}: admitted native client took over the renewal`, report.inviteRenewals >= 1, `${report.inviteRenewals} renewals`);
    const hash = createHash('sha256').update(newLink).digest('base64url');
    check(`${round}: its invitation link equals the host's new link`, report.guestLinkHash === hash);
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
    return report;
  } finally {
    for (const n of natives) if (n.child.exitCode === null) n.child.kill();
    await context.close();
  }
}

// The sending resolution chosen like in the web app (`--resolution`): a 1280x720 test pattern
// is sent with 360p (the browser must receive 640x360), with 720p (1280x720 arrives unscaled)
// and with auto (two participants: starts at 540p, may step up to 720p with headroom).
async function roundResolution(browser) {
  const round = 'resolution';
  log(`=== round ${round}: 360p, 720p and auto from a 1280x720 test pattern`);
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image: personImage });
  const page = await context.newPage();
  const pageErrors = [];
  page.on('pageerror', (e) => pageErrors.push(e.message));
  const reports = {};
  let native;
  try {
    const invite = await createRoom(page, false);
    const only = option('resolution-stages', '360p,720p,auto').split(',');
    const stages = [
      { choice: '360p', size: [640, 360], duration: 20 },
      { choice: '720p', size: [1280, 720], duration: 80 },
      { choice: 'auto', size: [960, 540], duration: 45 },
    ].filter((s) => only.includes(s.choice));
    for (const { choice, size, duration } of stages) {
      native = startNative(`${round}-${choice}`, [
        '--role', 'offerer', '--duration', String(duration), '--timeout', '90', '--microphone', 'off',
        '--size', '1280x720', '--fps', '20', '--resolution', choice,
      ], invite);
      const tile = page.locator(tileSelector).first();
      await page.locator(`${tileSelector}[data-status="connected"]`).first().waitFor({ timeout: 60_000 });
      // The encoder may start smaller while the bandwidth estimate ramps up; wait for the size.
      const [w, h] = size;
      const seen = [];
      const deadline = Date.now() + 75_000;
      let current = { width: 0, height: 0 };
      while (Date.now() < deadline) {
        current = await tile.locator('video').evaluate((v) => ({ width: v.videoWidth, height: v.videoHeight })).catch(() => current);
        const key = `${current.width}x${current.height}`;
        if (seen.at(-1) !== key) seen.push(key);
        if (current.width === w && current.height === h) break;
        await sleep(500);
      }
      check(`${round}: ${choice}: browser receives ${w}x${h}`, current.width === w && current.height === h, `sizes seen: ${seen.join(' -> ')}`);
      const stats = await inboundStats(page);
      const video = stats.find((s) => s.kind === 'video' && s.framesDecoded > 0 && s.frameWidth);
      check(
        `${round}: ${choice}: inbound-rtp decodes ${w}x${h}`,
        video?.frameWidth === w && video?.frameHeight === h,
        video ? `${video.frameWidth}x${video.frameHeight} at ${video.framesPerSecond} fps, ${video.framesDecoded} frames` : 'none',
      );
      const { code, report } = await native.finish(150_000);
      reports[choice] = report.quality;
      check(`${round}: ${choice}: native client exited successfully`, code === 0, `exit code ${code}`);
      const q = report.quality || {};
      const changes = (q.changes || []).map((c) => `${c.width}x${c.height}@${c.frameRate} ${c.level}${c.reason ? ` (${c.reason})` : ''}`);
      if (choice === 'auto') {
        const levels = (q.changes || []).filter((c) => c.choice === 'auto').map((c) => c.level);
        check(
          `${round}: auto: starts at 540p for two participants, only 540p/720p afterwards`,
          levels[0] === '540p' && levels.every((l) => l === '540p' || l === '720p'),
          `${changes.join(' -> ')}; last sample ${JSON.stringify(q.lastSample)}`,
        );
      } else {
        check(
          `${round}: ${choice}: native report keeps the fixed level`,
          q.choice === choice && q.profile?.width === w && q.profile?.height === h,
          `${changes.join(' -> ')}; last sample ${JSON.stringify(q.lastSample)}`,
        );
      }
      check(`${round}: ${choice}: no protocol errors in the native client`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
      await soft(`${round}: ${choice}: browser removed the native participant`, page.locator(tileSelector).waitFor({ state: 'detached', timeout: 15_000 }));
    }
    check(`${round}: no page errors`, pageErrors.length === 0, pageErrors.join(' | '));
    return reports;
  } finally {
    if (native?.child.exitCode === null) native.child.kill();
    await context.close();
  }
}

await rm(artifacts, { recursive: true, force: true });
await mkdir(artifacts, { recursive: true });
const personImage = `data:image/png;base64,${(await readFile(resolve(repo, 'tests/fixtures/astronaut.png'))).toString('base64')}`;
const { server, output } = await startServer();
log(`server of ${repo} on ${origin} (pid ${server.pid}), native client: ${headlessBin}`);
let browser;
const reports = {};
try {
  browser = await chromium.launch({
    headless: !headed,
    args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'],
  });
  for (const round of rounds) {
    if (round === 'main') reports.main = await roundMain(browser);
    else if (round === 'waiting') reports.waiting = await roundWaiting(browser);
    else if (round === 'renew') reports.renew = await roundRenew(browser);
    else if (round === 'resolution') reports.resolution = await roundResolution(browser);
    else throw new Error(`unknown round ${round}`);
  }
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
  native: Object.fromEntries(
    Object.entries(reports).map(([k, r]) => [k, { timeline: r?.timeline, remote: r?.remote, sent: r?.sent, certificates: r?.certificates }]),
  ),
};
await writeFile(resolve(artifacts, 'summary.json'), JSON.stringify(summary, null, 2));
log(`${summary.passed} passed, ${summary.failed} failed; details in ${resolve(artifacts, 'summary.json')}`);
process.exit(ok ? 0 : 1);
