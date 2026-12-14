import { test, expect, type Page } from '@playwright/test';
import { createSocket, type Socket as UdpSocket } from 'node:dgram';
import { createServer, type Server } from 'node:net';
import type { AddressInfo } from 'node:net';
import { networkInterfaces } from 'node:os';
import { ORIGIN, createRoom } from './helpers.ts';

// A minimal stand-in for a TURN relay: it answers every Allocate request with the STUN error
// 401 (Unauthorized), as coturn does for unknown credentials. Enough for the reachability
// check on /test, which never gets past this point.
function stunError(request: Buffer, code: number) {
  const attrs: Buffer[] = [];
  const attr = (type: number, value: Buffer) => {
    const head = Buffer.alloc(4);
    head.writeUInt16BE(type, 0);
    head.writeUInt16BE(value.length, 2);
    attrs.push(head, value, Buffer.alloc((4 - (value.length % 4)) % 4));
  };
  const reason = Buffer.from('Unauthorized');
  attr(0x0009, Buffer.concat([Buffer.from([0, 0, Math.floor(code / 100), code % 100]), reason]));
  attr(0x0014, Buffer.from('vidconfer.test'));
  attr(0x0015, Buffer.from('0123456789abcdef'));
  const body = Buffer.concat(attrs);
  const header = Buffer.alloc(20);
  header.writeUInt16BE(0x0113, 0); // Allocate error response
  header.writeUInt16BE(body.length, 2);
  request.copy(header, 4, 4, 20); // magic cookie and transaction ID
  return Buffer.concat([header, body]);
}
const isAllocate = (m: Buffer) => m.length >= 20 && m.readUInt16BE(0) === 0x0003;

async function fakeRelay() {
  const seen = { udp: 0, tcp: 0 };
  // Browsers do not send UDP from their sockets to 127.0.0.1, so the UDP relay listens on
  // this machine's first external IPv4 address.
  const lan = Object.values(networkInterfaces())
    .flat()
    .find((i) => i && i.family === 'IPv4' && !i.internal)?.address;
  const udp: UdpSocket = createSocket('udp4');
  udp.on('message', (m, from) => {
    if (!isAllocate(m)) return;
    seen.udp++;
    udp.send(stunError(m, 401), from.port, from.address);
  });
  await new Promise<void>((resolve) => udp.bind(0, lan || '127.0.0.1', resolve));
  const tcp: Server = createServer((socket) => {
    let buffer = Buffer.alloc(0);
    socket.on('data', (chunk) => {
      buffer = Buffer.concat([buffer, chunk]);
      while (buffer.length >= 20 && buffer.length >= 20 + buffer.readUInt16BE(2)) {
        const message = buffer.subarray(0, 20 + buffer.readUInt16BE(2));
        buffer = buffer.subarray(message.length);
        if (isAllocate(message)) {
          seen.tcp++;
          socket.write(stunError(message, 401));
        }
      }
    });
    socket.on('error', () => {});
  });
  await new Promise<void>((resolve) => tcp.listen(0, '127.0.0.1', resolve));
  // A port where nothing listens: connection refused.
  const closed = createServer();
  await new Promise<void>((resolve) => closed.listen(0, '127.0.0.1', resolve));
  const closedPort = (closed.address() as AddressInfo).port;
  await new Promise((resolve) => closed.close(resolve));
  return {
    seen,
    udpHost: lan || '127.0.0.1',
    udpPort: udp.address().port,
    tcpPort: (tcp.address() as AddressInfo).port,
    closedPort,
    close: async () => {
      udp.close();
      await new Promise((resolve) => tcp.close(resolve));
    },
  };
}

// Records getUserMedia calls and the tracks they return.
async function instrumentMedia(page: Page) {
  await page.addInitScript(() => {
    const w = window as unknown as { __gum: number; __tracks: MediaStreamTrack[] };
    w.__gum = 0;
    w.__tracks = [];
    const native = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
    navigator.mediaDevices.getUserMedia = async (constraints) => {
      w.__gum++;
      const stream = await native(constraints);
      w.__tracks.push(...stream.getTracks());
      return stream;
    };
  });
}

function watchErrors(page: Page) {
  const external = new Set<string>();
  const errors: string[] = [];
  page.on('request', (r) => {
    if (!/^(blob|data):/.test(r.url()) && !r.url().startsWith(ORIGIN))
      external.add(new URL(r.url()).origin);
  });
  page.on('pageerror', (e) => errors.push(e.message));
  return { external, errors };
}

const check = (page: Page, id: string) => page.locator(`[data-check="${id}"]`);

test('the connection test runs without a room, checks media on request and copies an anonymous report', async ({
  browser,
}) => {
  const context = await browser.newContext({
    permissions: ['camera', 'microphone', 'clipboard-read', 'clipboard-write'],
  });
  const page = await context.newPage();
  try {
    const { external, errors } = watchErrors(page);
    await instrumentMedia(page);
    await page.goto('/test');
    await expect(page.getByRole('heading', { level: 1 })).toHaveText(
      'Klappt die Verbindung bei dir?',
    );
    await expect(page.locator('.test-summary')).not.toHaveAttribute('data-status', 'running');
    await expect(check(page, 'support')).toHaveAttribute('data-status', 'ok');
    await expect(check(page, 'server')).toHaveAttribute('data-status', 'ok');
    await expect(check(page, 'loopback')).toHaveAttribute('data-status', 'ok');
    // The test server names neither STUN nor TURN.
    await expect(check(page, 'stun')).toHaveAttribute('data-status', 'skip');
    await expect(check(page, 'turn')).toHaveAttribute('data-status', 'skip');
    await expect(page.getByTestId('test-verdict')).toHaveText(
      'Nur Verbindungen im selben Netz sind sicher möglich',
    );
    // Status is text, not only colour.
    await expect(check(page, 'loopback').locator('.test-badge')).toHaveText('In Ordnung');
    // No permission prompt on load.
    await expect(check(page, 'media')).toHaveAttribute('data-status', 'skip');
    expect(await page.evaluate(() => (window as unknown as { __gum: number }).__gum)).toBe(0);

    await page.getByRole('button', { name: 'Kamera und Mikrofon prüfen' }).click();
    await expect(check(page, 'media')).toHaveAttribute('data-status', 'ok');
    await expect(check(page, 'media')).toContainText('Mikrofon: läuft, Ton erkannt');
    const video = check(page, 'media').locator('video');
    await expect
      .poll(() => video.evaluate((v: HTMLVideoElement) => v.videoWidth))
      .toBeGreaterThan(0);
    await expect(page.getByRole('meter', { name: 'Mikrofonpegel' })).toBeVisible();
    await page.getByRole('button', { name: 'Prüfung beenden' }).click();
    expect(
      await page.evaluate(() =>
        (window as unknown as { __tracks: MediaStreamTrack[] }).__tracks.map((t) => t.readyState),
      ),
    ).toEqual(['ended', 'ended']);
    await expect(page.getByRole('button', { name: 'Erneut prüfen' })).toBeVisible();

    await page.getByRole('button', { name: 'Ergebnis kopieren' }).click();
    await expect(page.locator('.test-copied')).toContainText('Kopiert');
    // The clipboard may hand the text back with Windows line ends.
    const report = (await page.evaluate(() => navigator.clipboard.readText())).replace(
      /\r\n/g,
      '\n',
    );
    expect(report).toMatch(/^VidConfer-Verbindungstest\n/);
    expect(report).toMatch(/^Browser: Chrome \d+$/m);
    expect(report).toMatch(/^VidConfer: 0\.1\.0$/m);
    expect(report).toMatch(/^## Kamera und Mikrofon: In Ordnung$/m);
    expect(report).toMatch(/^## WebRTC im Browser: In Ordnung$/m);
    expect(report).not.toMatch(/\b\d{1,3}(\.\d{1,3}){3}\b/);
    expect(report).not.toMatch(/\.local\b|Mozilla|AppleWebKit|Fake|fake/);
    await page.getByText('Bericht ansehen').click();
    await expect(page.getByRole('textbox', { name: 'Bericht' })).toHaveValue(
      /^VidConfer-Verbindungstest/,
    );

    // Narrow phones: nothing scrolls sideways.
    await page.setViewportSize({ width: 360, height: 780 });
    await expect
      .poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth))
      .toBe(true);
    expect(errors).toEqual([]);
    expect([...external]).toEqual([]);
  } finally {
    await context.close();
  }
});

test('the relay check tells reachable from unreachable transports with dummy credentials', async ({
  browser,
}) => {
  const relay = await fakeRelay();
  const context = await browser.newContext();
  const page = await context.newPage();
  try {
    const { errors } = watchErrors(page);
    await page.route('**/api/config', async (route) => {
      const response = await route.fetch();
      const config = await response.json();
      await route.fulfill({
        response,
        json: {
          ...config,
          turnUrls: [
            `turn:${relay.udpHost}:${relay.udpPort}?transport=udp`,
            `turn:127.0.0.1:${relay.tcpPort}?transport=tcp`,
            `turn:127.0.0.1:${relay.closedPort}?transport=tcp`,
          ],
        },
      });
    });
    await page.goto('/test');
    await expect(check(page, 'turn')).not.toHaveAttribute('data-status', /running|pending/, {
      timeout: 30_000,
    });
    const details = check(page, 'turn').locator('.test-details li');
    await expect(details).toHaveText([
      `UDP (Port ${relay.udpPort}): erreichbar (Codes 401)`,
      `TCP (Port ${relay.tcpPort}): erreichbar (Codes 401)`,
      new RegExp(`^TCP \\(Port ${relay.closedPort}\\): nicht erreichbar`),
    ]);
    await expect(check(page, 'turn')).toHaveAttribute('data-status', 'ok');
    await expect(page.getByTestId('test-verdict')).toHaveText(
      'Wahrscheinlich nur über das Relay (UDP) möglich',
    );
    expect(relay.seen.udp).toBeGreaterThan(0);
    expect(relay.seen.tcp).toBeGreaterThan(0);
    expect(errors).toEqual([]);
  } finally {
    await context.close();
    await relay.close();
  }
});

test('start page and invitation preview link to the connection test', async ({ page }) => {
  await page.goto('/');
  const link = page.getByRole('link', { name: 'Verbindung testen' });
  await expect(link).toHaveAttribute('href', '/test');
  await expect(link).not.toHaveAttribute('target', /./);
  await createRoom(page);
  const preview = page.getByRole('link', { name: 'Verbindung testen' });
  await expect(preview).toHaveAttribute('href', '/test');
  // From the preview, a new tab keeps the invitation and the camera preview.
  await expect(preview).toHaveAttribute('target', '_blank');
});
