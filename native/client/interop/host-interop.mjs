// The native client as HOST against browser guests (the real web app in Chromium via
// Playwright) on the repository's own Node server. In front of the server runs a small
// reverse proxy that, like the nginx setup in deploy/, asks for HTTP Basic Auth on
// `POST /api/rooms` only and passes everything else on, WebSockets included.
//
//   node native/client/interop/host-interop.mjs [--port 4880] [--repo PATH]
//        [--headless-bin PATH] [--rounds login,host,remove,deny] [--headed]
//
// Rounds:
// - login: creating a room without and with a wrong login is refused with the German hint.
// - host: vidconfer-headless creates a room with waiting room (with login) and joins as host.
//   A browser guest waits, is admitted, sees the host's video and name, gets the host's chat
//   message with the host badge; the host deletes the guest's message, mutes the guest,
//   switches the chat and the whiteboard to "host only", locks the room (a second guest is
//   refused), unlocks it, removes the guest (the guest is told; the old link stops working).
// - deny: one guest is admitted, a second is denied with "Ablehnen und Link erneuern" (the old
//   link stops working, the admitted guest stays), then the host ends the conference for all.
// Uses ports --port (proxy) and --port + 1 (server), 4861-4899 only. Artifacts go to
// native/client/interop/artifacts; exits non-zero if a check fails.
import { spawn } from 'node:child_process';
import { createWriteStream, existsSync } from 'node:fs';
import { mkdir, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer, request } from 'node:http';
import { connect, createConnection } from 'node:net';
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
const port = Number(option('port', '4880'));
const serverPort = port + 1;
if (!(port >= 4861 && serverPort <= 4899)) throw new Error('Only ports 4861-4899 may be used.');
const origin = `http://localhost:${port}`;
const dataDir = resolve(here, `server-data-${serverPort}`);
const rounds = option('rounds', 'login,host,remove,deny').split(',');
const targetDir = process.env.CARGO_TARGET_DIR || resolve(workspace, 'target');
const headlessBin =
  (option('headless-bin') && resolve(option('headless-bin'))) ||
  [resolve(targetDir, 'release/vidconfer-headless.exe'), resolve(targetDir, 'debug/vidconfer-headless.exe')].find((p) => existsSync(p));
if (!headlessBin) throw new Error('Build first: cargo build --release -p vidconfer-core --bin vidconfer-headless');
const LOGIN = { user: 'veranstalter', password: 'Geheim-4880!' };
const HOST = 'Windows-Host';

const log = (...a) => console.log(`[host ${new Date().toISOString().slice(11, 23)}]`, ...a);
const checks = [];
const check = (name, ok, detail = '') => {
  checks.push({ name, ok: !!ok, detail: String(detail) });
  log(`${ok ? 'PASS' : 'FAIL'} ${name}${detail ? ` - ${detail}` : ''}`);
};
const soft = async (name, promise, detail = '') => {
  try {
    const value = await promise;
    check(name, true, detail || (typeof value === 'string' ? value : ''));
    return true;
  } catch (error) {
    check(name, false, `${detail} ${String(error?.message || error).split('\n')[0]}`);
    return false;
  }
};

function portInUse(p) {
  return new Promise((done) => {
    const socket = createConnection({ host: '127.0.0.1', port: p });
    socket.once('connect', () => (socket.destroy(), done(true)));
    socket.once('error', () => done(false));
  });
}

async function startServer() {
  for (const p of [port, serverPort]) if (await portInUse(p)) throw new Error(`Port ${p} is already in use.`);
  if (!existsSync(resolve(repo, 'dist/server/apps/server/index.js'))) throw new Error(`Build the app in ${repo} first (npm run build).`);
  await rm(dataDir, { recursive: true, force: true });
  await mkdir(dataDir, { recursive: true });
  const server = spawn(process.execPath, ['dist/server/apps/server/index.js'], {
    cwd: repo,
    env: { ...process.env, PORT: String(serverPort), HOST: '127.0.0.1', ALLOWED_ORIGIN: origin, DATA_DIR: dataDir, STUN_URLS: '' },
    stdio: 'ignore',
  });
  process.once('exit', () => server.exitCode === null && server.kill());
  // The reverse proxy: Basic Auth on POST /api/rooms only, like deploy/nginx-systemd.
  const expected = `Basic ${Buffer.from(`${LOGIN.user}:${LOGIN.password}`).toString('base64')}`;
  const proxy = createServer((req, res) => {
    const headers = { ...req.headers };
    if (req.method === 'POST' && req.url === '/api/rooms') {
      if (req.headers.authorization !== expected) {
        res.writeHead(401, { 'WWW-Authenticate': 'Basic realm="VidConfer"', 'Content-Type': 'text/html' });
        res.end('<html><body>401 Authorization Required</body></html>');
        return;
      }
    }
    delete headers.authorization;
    const upstream = request({ host: '127.0.0.1', port: serverPort, method: req.method, path: req.url, headers }, (r) => {
      res.writeHead(r.statusCode, r.headers);
      r.pipe(res);
    });
    upstream.on('error', () => res.destroy());
    req.pipe(upstream);
  });
  proxy.on('upgrade', (req, socket, head) => {
    const upstream = connect(serverPort, '127.0.0.1', () => {
      const lines = [`${req.method} ${req.url} HTTP/1.1`];
      for (let i = 0; i < req.rawHeaders.length; i += 2) lines.push(`${req.rawHeaders[i]}: ${req.rawHeaders[i + 1]}`);
      upstream.write(`${lines.join('\r\n')}\r\n\r\n`);
      if (head?.length) upstream.write(head);
      upstream.pipe(socket);
      socket.pipe(upstream);
    });
    upstream.on('error', () => socket.destroy());
    socket.on('error', () => upstream.destroy());
  });
  await new Promise((done) => proxy.listen(port, '127.0.0.1', done));
  for (let i = 0; i < 100; i++) {
    try {
      if ((await fetch(`${origin}/api/health`)).ok) return { server, proxy };
    } catch {
      /* not up yet */
    }
    await sleep(200);
  }
  throw new Error('Server did not become healthy.');
}

// The guests' camera: a moving picture of a person, so the browser's own background
// replacement keeps something the host can see change.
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

function startHost(round, args) {
  const reportPath = resolve(artifacts, `native-host-${round}.json`);
  const child = spawn(headlessBin, ['--name', HOST, '--report', reportPath, ...args], {
    cwd: workspace,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, VIDCONFER_BASIC_PASSWORD: LOGIN.password },
  });
  let out = '';
  let err = '';
  child.stdout.on('data', (d) => (out += d));
  const logFile = createWriteStream(resolve(artifacts, `native-host-${round}.log`));
  child.stderr.on('data', (d) => {
    err += d;
    logFile.write(d);
  });
  const exited = new Promise((done) => child.once('exit', (code) => done(code)));
  return {
    child,
    stderr: () => err,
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

async function readInvite(path, host) {
  for (let i = 0; i < 300; i++) {
    if (existsSync(path)) {
      const text = (await readFile(path, 'utf8')).trim();
      if (text) return text;
    }
    if (host.child.exitCode !== null) throw new Error(`host exited: ${host.stderr().slice(-500)}`);
    await sleep(100);
  }
  throw new Error('no invitation link from the native host');
}

async function joinAsGuest(context, invite, name) {
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.errors = errors;
  await page.goto(invite);
  await page.locator('#display-name').waitFor({ timeout: 30_000 });
  await page.locator('#display-name').fill(name);
  await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
  await page.waitForFunction(() => document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'), undefined, { timeout: 60_000 });
  await page.getByTestId('join-button').click();
  return page;
}

const tile = '.camera-gallery .video-tile:not(.is-self)';
async function waitForLeft(page, text, timeout = 30_000) {
  await page.waitForFunction((t) => [...document.querySelectorAll('h1')].some((h) => h.textContent?.includes(t)), text, { timeout });
  return text;
}

async function roundLogin() {
  const round = 'login';
  log(`=== round ${round}`);
  for (const [label, user, password, expected] of [
    ['without login', '', '', 'verlangt zum Anlegen eines Raums eine Anmeldung'],
    ['with a wrong password', LOGIN.user, 'falsch', 'Die Anmeldung wurde abgewiesen'],
  ]) {
    const child = spawn(headlessBin, ['--create-room', origin, ...(user ? ['--basic-user', user] : []), '--invite-out', resolve(artifacts, 'unused-invite.txt')], {
      cwd: workspace,
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, VIDCONFER_BASIC_PASSWORD: password },
    });
    let err = '';
    child.stderr.on('data', (d) => (err += d));
    const code = await new Promise((done) => child.once('exit', done));
    check(`${round}: room creation ${label} is refused with the German hint`, code === 64 && err.includes(expected), `exit ${code}: ${err.trim().split('\n')[0]}`);
  }
  await rm(resolve(artifacts, 'unused-invite.txt'), { force: true });
}

async function roundHost(browser, image) {
  const round = 'host';
  log(`=== round ${round}: native host, browser guest`);
  const invitePath = resolve(artifacts, `invite-${round}.txt`);
  await rm(invitePath, { force: true });
  const host = startHost(round, [
    '--create-room', origin, '--basic-user', LOGIN.user, '--waiting-room', 'on', '--room-title', 'Windows-Gastgeber-Test',
    '--invite-out', invitePath, '--timeout', '120', '--duration', '45',
    '--script', '2:chat=Hallo vom Windows-Gastgeber',
    '--host-script', [
      '0:admit=Browser-Gast',
      '1:delete-chat=Bitte löschen',
      '1:mute=Browser-Gast',
      '1:chat-mode=host',
      '1:wb-mode=host',
      '1:lock',
    ].join(','),
  ]);
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image });
  try {
    const invite = await readInvite(invitePath, host);
    check(`${round}: native host created the room through the login (guest link written)`, /\/room\/[0-9a-f-]{36}#k=.+&a=.+&p=/.test(invite) && !/[#&]s=/.test(invite));
    const page = await joinAsGuest(context, invite, 'Browser-Gast');
    await soft(`${round}: browser guest waits in the native host's waiting room`, page.getByTestId('waiting-notice').waitFor({ timeout: 30_000 }));
    await soft(`${round}: host admits the guest; browser shows the host as connected`, page.locator(`${tile}[data-status="connected"]`).first().waitFor({ timeout: 60_000 }));
    const name = (await page.locator(`${tile} .tile-name`).first().textContent().catch(() => ''))?.trim();
    check(`${round}: host's name from its own host certificate`, name?.includes(HOST), name);
    await soft(
      `${round}: browser renders the native host's video`,
      page.waitForFunction((s) => {
        const v = document.querySelector(`${s} video`);
        return v && v.videoWidth > 0 && v.currentTime > 1;
      }, tile, { timeout: 30_000 }),
    );
    await page.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click().catch(() => {});
    // Chat both ways; the host message carries the host badge.
    await page.getByTestId('chat-toggle').click();
    const fromHost = page.locator('#chat-panel .chat-message:has-text("Hallo vom Windows-Gastgeber")');
    await soft(`${round}: host's chat message arrives with the host badge`, fromHost.waitFor({ timeout: 30_000 }).then(async () => {
      if (!(await fromHost.locator('.host-badge').count())) throw new Error('no host badge');
    }));
    await page.locator('#chat-input').fill('Bitte löschen');
    await page.locator('#chat-input').press('Enter');
    await soft(`${round}: native host deletes the guest's message for everyone`, page.locator('#chat-panel .chat-deleted').first().waitFor({ timeout: 30_000 }));
    await soft(`${round}: native host's mute request switches the guest's microphone off`, page.getByTestId('mute-notice').waitFor({ timeout: 30_000 }));
    await soft(
      `${round}: chat rule "Nur Gastgeber" reaches the guest`,
      page.waitForFunction(() => document.querySelector('#chat-input')?.disabled === true, undefined, { timeout: 30_000 }),
    );
    await soft(
      `${round}: whiteboard rule "Nur Gastgeber" reaches the guest`,
      page.waitForFunction(() => document.querySelector('[data-testid="whiteboard-live"]')?.textContent?.includes('Nur der Gastgeber'), undefined, { timeout: 30_000 }),
    );
    await page.screenshot({ path: resolve(artifacts, `host-${round}-guest.png`) });
    // Locked: a second guest with the same link gets neither into the call nor the waiting room.
    await sleep(3000);
    const second = await joinAsGuest(context, invite, 'Zweiter-Gast').catch(() => undefined);
    await sleep(10_000);
    const inCall = second ? await second.locator(`${tile}[data-status="connected"]`).count() : 0;
    const waiting = second ? await second.getByTestId('waiting-notice').count() : 0;
    const secondText = second ? await second.locator('body').innerText().catch(() => '') : '';
    check(
      `${round}: locked room keeps a second guest out`,
      !!second && inCall === 0 && waiting === 0,
      secondText.split('\n').find((l) => /gesperrt|abgewiesen|Zugang/.test(l)) || '',
    );
    await second?.close();
    const { code, report } = await host.finish(150_000);
    check(`${round}: native host finished the call`, code === 0, `exit ${code}, ${report.reason}`);
    check(`${round}: native host decoded the guest's camera and microphone`, (report.remote || []).some((r) => r.name === 'Browser-Gast' && r.videoFrames > 30 && r.audioFrames > 50), JSON.stringify((report.remote || []).map((r) => [r.name, r.videoFrames, r.audioFrames])));
    check(`${round}: host saw the guest in the waiting room`, report.host?.waitingSeen?.includes('Browser-Gast'), JSON.stringify(report.host?.waitingSeen));
    check(
      `${round}: all host actions were carried out`,
      ['admit', 'delete-chat', 'mute', 'chat-mode', 'wb-mode', 'lock'].every((a) => report.host?.actions?.some((x) => x.action.startsWith(a))),
      JSON.stringify(report.host?.actions?.map((x) => x.action)),
    );
    check(`${round}: room state at the end: locked, chat host only`, report.host?.locked === true && report.host?.chatMode === 'host', JSON.stringify(report.host));
    check(`${round}: the guest's chat message reached the host and was deleted`, (report.chat || []).some((e) => !e.self && e.deleted), JSON.stringify((report.chat || []).map((e) => [e.name, e.text, e.deleted])));
    check(`${round}: no protocol errors in the native host`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    check(`${round}: no page errors`, page.errors.length === 0, page.errors.join(' | '));
    await soft(`${round}: browser removes the host's tile after it left`, page.locator(tile).waitFor({ state: 'detached', timeout: 20_000 }));
    return report;
  } catch (error) {
    check(`${round}: run completed`, false, String(error?.stack || error).split('\n')[0]);
  } finally {
    if (host.child.exitCode === null) host.child.kill();
    await context.close();
  }
}

async function roundHostRemove(browser, image) {
  const round = 'remove';
  log(`=== round ${round}: native host removes a browser guest`);
  const invitePath = resolve(artifacts, `invite-${round}.txt`);
  await rm(invitePath, { force: true });
  const host = startHost(round, [
    '--create-room', origin, '--basic-user', LOGIN.user, '--waiting-room', 'off', '--room-title', 'Entfernen-Test',
    '--invite-out', invitePath, '--timeout', '90', '--duration', '30',
    '--host-script', '25:remove=Browser-Gast',
  ]);
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image });
  try {
    const invite = await readInvite(invitePath, host);
    const page = await joinAsGuest(context, invite, 'Browser-Gast');
    await soft(`${round}: without waiting room the guest comes straight in`, page.locator(`${tile}[data-status="connected"]`).first().waitFor({ timeout: 60_000 }));
    await soft(`${round}: removed guest is told so`, waitForLeft(page, 'Der Gastgeber hat deine Teilnahme beendet.', 60_000));
    // The removal renewed the invitation: the old link no longer works.
    const late = await context.newPage();
    await late.goto(invite);
    await soft(
      `${round}: the old invitation link stops working after the removal`,
      late.waitForFunction(() => /ungültig, abgelaufen oder wurde erneuert/.test(document.body.innerText), undefined, { timeout: 30_000 }),
    );
    const { code, report } = await host.finish(90_000);
    check(`${round}: native host exited successfully`, code === 0, `exit ${code}, ${report.reason}`);
    check(`${round}: native host decoded the guest's camera`, (report.remote || []).some((r) => r.name === 'Browser-Gast' && r.videoFrames > 30), JSON.stringify((report.remote || []).map((r) => [r.name, r.videoFrames])));
    check(`${round}: the guest is gone from the host's call`, !(report.peersAtEnd || []).some((p) => p.name === 'Browser-Gast'));
    check(`${round}: no protocol errors in the native host`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    check(`${round}: no page errors`, page.errors.length === 0, page.errors.join(' | '));
    return report;
  } catch (error) {
    check(`${round}: run completed`, false, String(error?.stack || error).split('\n')[0]);
  } finally {
    if (host.child.exitCode === null) host.child.kill();
    await context.close();
  }
}

async function roundDeny(browser, image) {
  const round = 'deny';
  log(`=== round ${round}: admit one, deny another and renew the link, end for all`);
  const invitePath = resolve(artifacts, `invite-${round}.txt`);
  await rm(invitePath, { force: true });
  const host = startHost(round, [
    '--create-room', origin, '--basic-user', LOGIN.user, '--waiting-room', 'on', '--room-title', 'Ablehnen-Test',
    '--invite-out', invitePath, '--timeout', '120', '--duration', '60',
    '--host-script', '0:admit=Gast-B,1:deny-renew=Gast-A,40:end',
  ]);
  const context = await browser.newContext({ permissions: ['camera', 'microphone'], viewport: { width: 1280, height: 860 } });
  await context.addInitScript(instrument, { image });
  try {
    const invite = await readInvite(invitePath, host);
    const b = await joinAsGuest(context, invite, 'Gast-B');
    await soft(`${round}: admitted guest B is in`, b.locator(`${tile}[data-status="connected"]`).first().waitFor({ timeout: 60_000 }));
    const a = await joinAsGuest(context, invite, 'Gast-A');
    await soft(`${round}: denied guest A is told so`, waitForLeft(a, 'Der Gastgeber hat deine Teilnahme abgelehnt.', 60_000).catch(async () => {
      // The web app may show the denial on the preview page instead.
      await a.waitForFunction(() => document.body.innerText.includes('abgelehnt'), undefined, { timeout: 5000 });
      return 'abgelehnt';
    }));
    const late = await context.newPage();
    await sleep(2000);
    await late.goto(invite);
    await soft(
      `${round}: "Ablehnen und Link erneuern" makes the old link invalid`,
      late.waitForFunction(() => /ungültig, abgelaufen oder wurde erneuert/.test(document.body.innerText), undefined, { timeout: 30_000 }),
    );
    check(`${round}: admitted guest B stays connected`, (await b.locator(`${tile}[data-status="connected"]`).count()) > 0);
    await soft(`${round}: "Für alle beenden" ends the conference for guest B`, waitForLeft(b, 'Der Gastgeber hat die Konferenz beendet.', 90_000));
    const { code, report } = await host.finish(60_000);
    check(`${round}: native host left after ending`, code === 0 || report.leftReason?.includes('beendet'), `exit ${code}, ${report.leftReason}`);
    check(`${round}: host saw both guests in its waiting room`, ['Gast-A', 'Gast-B'].every((n) => report.host?.waitingSeen?.includes(n)), JSON.stringify(report.host?.waitingSeen));
    check(`${round}: native host renewed the invitation (rotate)`, report.inviteRenewals >= 1, report.inviteRenewals);
    check(`${round}: no protocol errors in the native host`, (report.errors || []).length === 0, (report.errors || []).join(' | '));
    return report;
  } catch (error) {
    check(`${round}: run completed`, false, String(error?.stack || error).split('\n')[0]);
  } finally {
    if (host.child.exitCode === null) host.child.kill();
    await context.close();
  }
}

await mkdir(artifacts, { recursive: true });
const { server, proxy } = await startServer();
const browser = await chromium.launch({
  headless: !process.argv.includes('--headed'),
  args: ['--use-fake-device-for-media-stream', '--use-fake-ui-for-media-stream', '--autoplay-policy=no-user-gesture-required'],
});
const image = `data:image/png;base64,${(await readFile(resolve(repo, 'tests/fixtures/astronaut.png'))).toString('base64')}`;
try {
  if (rounds.includes('login')) await roundLogin();
  if (rounds.includes('host')) await roundHost(browser, image);
  if (rounds.includes('remove')) await roundHostRemove(browser, image);
  if (rounds.includes('deny')) await roundDeny(browser, image);
} finally {
  await browser.close();
  proxy.close();
  server.kill();
}
await writeFile(resolve(artifacts, 'host-summary.json'), JSON.stringify({ checks }, null, 2));
const failed = checks.filter((c) => !c.ok);
log(`${checks.length - failed.length}/${checks.length} checks passed`);
process.exit(failed.length ? 1 : 0);
