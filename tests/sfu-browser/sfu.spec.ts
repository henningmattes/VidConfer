// Server mode end to end: three browsers through the real SFU (native/sfu) and the
// signaling server. Media are SFrame-encrypted in the browsers; the SFU's --inspect report
// shows what it can see of them.
import { test, expect, type Browser, type BrowserContext, type Page } from '@playwright/test';
import { ORIGIN, PORT, installMediaInstrumentation, join } from '../browser/helpers.ts';

test.describe.configure({ timeout: 240_000 });
const CONTROL = `http://127.0.0.1:${PORT + 3}`;
const MEDIA_PORT = PORT + 2;
const SECRET = 'e2e-test-secret-0123456789abcdefghijklmnop';
const remote = '.camera-gallery .video-tile:not(.is-self)';

async function sfuDebug(path: 'stats' | 'inspect') {
  const response = await fetch(`${CONTROL}/debug/${path}`, {
    headers: { Authorization: `Bearer ${SECRET}` },
  });
  expect(response.status).toBe(200);
  return response.json();
}
// Everything the signaling server sends to this page, as text.
function recordFrames(page: Page) {
  const frames: string[] = [];
  page.on('websocket', (ws) => ws.on('framereceived', (f) => frames.push(String(f.payload))));
  return frames;
}
async function participant(browser: Browser, wrongKey = false) {
  const context = await browser.newContext();
  await installMediaInstrumentation(context, false);
  if (wrongKey)
    // A modified client: its worker gets random media keys instead of the host's.
    await context.addInitScript(() => {
      const post = Worker.prototype.postMessage;
      Worker.prototype.postMessage = function (this: Worker, data: any, ...rest: any[]) {
        if (data?.type === 'epoch') {
          data = { ...data, key: crypto.getRandomValues(new Uint8Array(16)).buffer };
          rest = [];
        }
        return (post as any).call(this, data, ...rest);
      };
    });
  const page = await context.newPage();
  const frames = recordFrames(page);
  return { context, page, frames };
}
async function createSfuRoom(page: Page) {
  await page.goto(`${ORIGIN}/`);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  await page.locator('#media-sfu').check();
  await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
  await page.locator('#display-name').waitFor();
  return page.getByRole('textbox', { name: 'Einladungslink', exact: true }).inputValue();
}
async function enter(page: Page, link: string, name: string) {
  await page.goto(link);
  await join(page, name, true);
  await page.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click();
}
// The SFU connection's receive statistics per publisher, from the stream IDs `<peer>.<mid>`.
async function received(page: Page) {
  return page.evaluate(async () => {
    const pcs = (window as any).__rtcTrace.pcs as RTCPeerConnection[];
    const pc = pcs.filter((p) => p.connectionState !== 'closed').at(-1);
    if (!pc) return { video: [], audio: [], remoteCandidates: [] };
    const byTrack = new Map<string, string>();
    for (const r of pc.getReceivers()) byTrack.set(r.track.id, r.track.id);
    const video: { decoded: number; width: number }[] = [];
    const audio: { energy: number }[] = [];
    const remoteCandidates: string[] = [];
    (await pc.getStats()).forEach((s: any) => {
      if (s.type === 'inbound-rtp' && s.kind === 'video')
        video.push({ decoded: s.framesDecoded || 0, width: s.frameWidth || 0 });
      if (s.type === 'inbound-rtp' && s.kind === 'audio')
        audio.push({ energy: s.totalAudioEnergy || 0 });
      if (s.type === 'remote-candidate') remoteCandidates.push(`${s.address}:${s.port}`);
    });
    return { video, audio, remoteCandidates };
  });
}
async function workerStats(page: Page): Promise<any> {
  return page.evaluate(async () => {
    const workers = (window as any).__workers as Worker[];
    const answers = await Promise.all(
      workers.map(
        (w) =>
          new Promise<any>((resolve) => {
            const timer = setTimeout(() => resolve(undefined), 2000);
            w.addEventListener('message', function listen(event) {
              if (event.data?.type === 'stats' && event.data.id === 4711) {
                clearTimeout(timer);
                w.removeEventListener('message', listen);
                resolve(event.data.stats);
              }
            });
            w.postMessage({ type: 'stats', id: 4711 });
          }),
      ),
    );
    return answers.find((a) => a?.decrypted);
  });
}
async function peerIds(page: Page) {
  return page.evaluate(() =>
    [...document.querySelectorAll('video')]
      .map((v) => (v.srcObject as MediaStream | null)?.id ?? '')
      .filter((id) => /^[0-9a-f-]{36}\./.test(id))
      .map((id) => id.split('.')[0]),
  );
}
const IPV4 = /\b(\d{1,3}\.\d{1,3}\.\d{1,3}\.\d{1,3})\b/g;

test('three browsers see and hear each other through the SFU; chat works; nobody learns addresses', async ({
  browser,
}) => {
  const people = await Promise.all([
    participant(browser),
    participant(browser),
    participant(browser),
  ]);
  const [host, anna, bert] = people;
  try {
    const link = await createSfuRoom(host.page);
    await join(host.page, 'Gastgeberin', true);
    await host.page.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click();
    await enter(anna.page, link, 'Anna');
    await enter(bert.page, link, 'Bert');
    for (const p of people) {
      await expect(p.page.locator(`${remote}[data-status="connected"]`)).toHaveCount(2, {
        timeout: 60_000,
      });
      await expect(p.page.locator('.security-badge')).toContainText('Über Server');
    }
    // Everybody decodes two foreign videos and hears two foreign microphones.
    for (const p of people)
      await expect
        .poll(
          async () => {
            const r = await received(p.page);
            return (
              r.video.filter((v) => v.decoded > 20).length >= 2 &&
              r.audio.filter((a) => a.energy > 0).length >= 2
            );
          },
          { timeout: 60_000 },
        )
        .toBe(true);
    // Every frame went through the SFrame worker in both directions.
    for (const p of people) {
      const stats = await workerStats(p.page);
      expect(stats.encrypted.video).toBeGreaterThan(30);
      expect(stats.decrypted.video).toBeGreaterThan(30);
      expect(stats.decrypted.audio).toBeGreaterThan(30);
      expect(stats.dropped.wrongSender).toBe(0);
      expect(stats.dropped.replay).toBe(0);
    }
    // What the SFU sees: valid SFrame headers, random-looking bodies.
    const report = await sfuDebug('inspect');
    expect(report.tracks.length).toBeGreaterThanOrEqual(6);
    for (const t of report.tracks.filter((t: any) => t.frames > 50)) {
      expect(t.sframeHeaderBad).toBe(0);
      expect(t.bodyEntropyBitsPerByte).toBeGreaterThan(7.9);
    }
    for (const p of report.publishers) expect(p.duplicateKidCtr).toBe(0);

    // Chat works in the server mode, end-to-end encrypted through the signaling server.
    await anna.page.getByTestId('chat-toggle').click();
    await anna.page.locator('#chat-input').fill('Hallo über den Server');
    await anna.page.locator('#chat-input').press('Enter');
    for (const p of [host, bert]) {
      await p.page.getByTestId('chat-toggle').click();
      await expect(p.page.locator('#chat-panel .chat-message')).toContainText([
        'Hallo über den Server',
      ]);
    }
    for (const p of people) expect(p.frames.join('\n')).not.toContain('Hallo über den Server');

    // No client sees ICE candidates or addresses of others: the signaling server sends no
    // P2P signals, every candidate it passes on is the SFU's, and the only remote address
    // of the media connection is the SFU's media port.
    for (const p of people) {
      const text = p.frames.join('\n');
      expect(text).not.toContain('"type":"signal"');
      for (const line of text.match(/a=candidate:[^\\\r\n]*/g) ?? [])
        expect(line).toContain(` ${MEDIA_PORT} typ host`);
      for (const [, ip] of text.matchAll(IPV4)) expect(['127.0.0.1', '0.0.0.0']).toContain(ip);
      const r = await received(p.page);
      expect(r.remoteCandidates.length).toBeGreaterThan(0);
      for (const c of r.remoteCandidates) expect(c).toBe(`127.0.0.1:${MEDIA_PORT}`);
      expect(
        await p.page.evaluate(() => (window as any).__rtcTrace.pcs.length),
      ).toBeLessThanOrEqual(2);
    }
  } finally {
    await Promise.all(people.map((p) => p.context.close()));
  }
});

test('a client with a wrong key decrypts nothing, and nobody decrypts it', async ({ browser }) => {
  const host = await participant(browser);
  const anna = await participant(browser);
  const mallory = await participant(browser, true);
  const people = [host, anna, mallory];
  try {
    const link = await createSfuRoom(host.page);
    await join(host.page, 'Gastgeberin', true);
    await host.page.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click();
    await enter(anna.page, link, 'Anna');
    await enter(mallory.page, link, 'Mallory');
    // Media of the honest participants flow.
    await expect
      .poll(async () => (await received(anna.page)).video.filter((v) => v.decoded > 20).length, {
        timeout: 60_000,
      })
      .toBeGreaterThanOrEqual(1);
    await host.page.waitForTimeout(5000);
    const bad = await workerStats(mallory.page);
    expect(bad.decrypted.video + bad.decrypted.audio).toBe(0);
    expect(bad.dropped.badTag).toBeGreaterThan(50);
    const r = await received(mallory.page);
    expect(r.video.every((v) => v.decoded === 0)).toBe(true);
    expect(r.audio.every((a) => a.energy === 0)).toBe(true);
    // Mallory sends (with its wrong key), but neither the host nor Anna can read it.
    for (const p of [host, anna]) {
      const stats = await workerStats(p.page);
      const failed = Object.values(stats.perPublisher as Record<string, any>).filter(
        (x) => x.failed > 20 && x.audio + x.video === 0,
      );
      expect(failed.length).toBe(1);
    }
  } finally {
    await Promise.all(people.map((p) => p.context.close()));
  }
});

test('removing a participant cuts its SFU session and subscriptions at once', async ({
  browser,
}) => {
  const people = await Promise.all([
    participant(browser),
    participant(browser),
    participant(browser),
  ]);
  const [host, anna, bert] = people;
  try {
    const link = await createSfuRoom(host.page);
    await join(host.page, 'Gastgeberin', true);
    await enter(anna.page, link, 'Anna');
    await enter(bert.page, link, 'Bert');
    for (const p of people)
      await expect(p.page.locator(`${remote}[data-status="connected"]`)).toHaveCount(2, {
        timeout: 60_000,
      });
    await expect.poll(async () => (await sfuDebug('stats')).sessions).toBe(3);
    await host.page.getByRole('button', { name: /Teilnehmer/ }).click();
    await host.page.getByRole('button', { name: 'Bert entfernen' }).click();
    const removedAt = Date.now();
    await host.page.getByRole('button', { name: 'Teilnehmer entfernen', exact: true }).click();
    // The SFU drops Bert's session within moments, not after a timeout.
    await expect.poll(async () => (await sfuDebug('stats')).sessions, { timeout: 5000 }).toBe(2);
    expect(Date.now() - removedAt).toBeLessThan(5000);
    await expect(bert.page.getByText('Der Gastgeber hat deine Teilnahme beendet.')).toBeVisible();
    for (const p of [host, anna])
      await expect(p.page.locator(remote)).toHaveCount(1, { timeout: 15_000 });
    // Bert no longer receives anything from the SFU.
    await expect
      .poll(() =>
        bert.page.evaluate(() =>
          ((window as any).__rtcTrace.pcs as RTCPeerConnection[]).every(
            (p) => p.connectionState === 'closed',
          ),
        ),
      )
      .toBe(true);
    // The others keep talking through the SFU, with a new key without Bert.
    await expect
      .poll(async () => (await received(anna.page)).video.filter((v) => v.decoded > 20).length)
      .toBeGreaterThanOrEqual(1);
  } finally {
    await Promise.all(people.map((p) => p.context.close()));
  }
});

test('the host switches a running P2P conference to the server mode and back', async ({
  browser,
}) => {
  const people = await Promise.all([participant(browser), participant(browser)]);
  const [host, anna] = people;
  try {
    await host.page.goto(`${ORIGIN}/`);
    await host.page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
    await expect(host.page.locator('#media-p2p')).toBeChecked();
    await host.page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
    await host.page.locator('#display-name').waitFor();
    const link = await host.page
      .getByRole('textbox', { name: 'Einladungslink', exact: true })
      .inputValue();
    await join(host.page, 'Gastgeberin', true);
    await enter(anna.page, link, 'Anna');
    for (const p of people) {
      await expect(p.page.locator(`${remote}[data-status="connected"]`)).toHaveCount(1, {
        timeout: 60_000,
      });
      await expect(p.page.locator('.security-badge')).toContainText('Direkt');
    }
    await host.page.locator('.security-badge').click();
    await host.page.getByTestId('media-route-switch').click();
    for (const p of people) {
      await expect(p.page.locator('.security-badge')).toContainText('Über Server', {
        timeout: 30_000,
      });
      await expect(p.page.locator(`${remote}[data-status="connected"]`)).toHaveCount(1, {
        timeout: 60_000,
      });
    }
    await expect
      .poll(async () => (await received(anna.page)).video.filter((v) => v.decoded > 20).length, {
        timeout: 60_000,
      })
      .toBeGreaterThanOrEqual(1);
    expect((await sfuDebug('stats')).sessions).toBe(2);
    // Back to direct connections: the SFU sessions end.
    await host.page.getByTestId('media-route-switch').click();
    await expect.poll(async () => (await sfuDebug('stats')).sessions).toBe(0);
    for (const p of people)
      await expect(p.page.locator(`${remote}[data-status="connected"]`)).toHaveCount(1, {
        timeout: 60_000,
      });
  } finally {
    await Promise.all(people.map((p) => p.context.close()));
  }
});
