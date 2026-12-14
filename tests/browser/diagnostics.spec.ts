import { test, expect, type BrowserContext, type Page } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
import { createRoom, join } from './helpers.ts';

// Room creation may have to wait for the server's per-minute limit (see createRoom).
test.describe.configure({ timeout: 180_000 });
const connected = '.camera-gallery .video-tile:not(.is-self)[data-status="connected"]';
// DIAG_SHOTS: where the screenshots of the dialog go; by default artifacts/.
const SHOTS = process.env.DIAG_SHOTS || 'artifacts';
const IPV4 = /\b\d{1,3}(\.\d{1,3}){3}\b/;

// Records the type of every message the page sends to the signaling server.
async function recordSocket(context: BrowserContext) {
  await context.addInitScript(() => {
    const w = window as unknown as { __sentTypes: string[] };
    w.__sentTypes = [];
    const send = WebSocket.prototype.send;
    WebSocket.prototype.send = function (this: WebSocket, data) {
      try {
        if (typeof data === 'string') w.__sentTypes.push(JSON.parse(data).type);
      } catch {
        /* Not JSON. */
      }
      return send.call(this, data);
    };
  });
}
const sentTypes = (page: Page) =>
  page.evaluate(() => (window as unknown as { __sentTypes: string[] }).__sentTypes);
const serverDiagnostics = async (page: Page) =>
  (await (await page.request.get('/api/config')).json()).diagnostics === true;
const sumOf = (line: string | undefined) =>
  [...(line || '').matchAll(/ (\d+)/g)].reduce((n, m) => n + Number(m[1]), 0);

async function openPeerDiagnosis(page: Page) {
  await page.locator('.security-badge').click();
  await page.getByTestId('route-diagnosis').first().click();
  await expect(page.getByTestId('diagnosis')).toBeVisible();
}

test('diagnosis of a working P2P call: verdict, copied report without addresses or names', async ({
  browser,
}) => {
  const permissions = ['camera', 'microphone', 'clipboard-read', 'clipboard-write'];
  const all = await Promise.all([0, 1].map(() => browser.newContext({ permissions })));
  try {
    for (const c of all) await recordSocket(c);
    const [host, guest] = await Promise.all(all.map((c) => c.newPage()));
    const link = await createRoom(host);
    await join(host, 'Henrietta Organisatorin', false);
    await guest.goto(link);
    await join(guest, 'Bruno Ferngast', false);
    for (const page of [host, guest]) await expect(page.locator(connected)).toHaveCount(1);

    await openPeerDiagnosis(host);
    const verdict = host.getByTestId('diag-verdict');
    await expect(verdict).toHaveAttribute('data-level', 'ok');
    await expect(verdict).toHaveAttribute('data-code', /^(direct|relay)$/);
    await expect(host.getByTestId('diag-received')).not.toHaveText(/^0/);
    const supported = await serverDiagnostics(host);
    if (supported)
      await expect(host.getByTestId('diag-server')).toContainText('weitergeleitet', {
        timeout: 15_000,
      });
    else {
      await expect(host.getByTestId('diag-server')).toHaveText('Serverzählung nicht verfügbar');
      // A server that does not advertise diagnostics never receives the request.
      expect(await sentTypes(host)).not.toContain('diag');
    }
    // The selected pair appears once getStats has run.
    await expect(host.getByTestId('diag-report')).toContainText('Gewähltes Paar: ', {
      timeout: 10_000,
    });

    await mkdir(SHOTS, { recursive: true });
    await host.screenshot({ path: `${SHOTS}/peer-dialog-desktop.png` });
    await host.getByTestId('diag-copy').click();
    const copied = await host.evaluate(() => navigator.clipboard.readText());
    expect(copied).toContain('VidConfer-Verbindungsdiagnose');
    expect(copied).toMatch(/Befund: (Direkt verbunden|Verbunden über Relay)/);
    expect(copied).toMatch(/Rolle: Gastgeber/);
    expect(copied).toMatch(/Teilnehmer \w{6} \(Gast\)/);
    expect(sumOf(/Signale empfangen: (.*)/.exec(copied)?.[1])).toBeGreaterThan(0);
    expect(sumOf(/Signale gesendet: (.*)/.exec(copied)?.[1])).toBeGreaterThan(0);
    expect(sumOf(/Kandidaten eigene: (\d+)/.exec(copied)?.[0])).toBeGreaterThan(0);
    expect(copied).not.toMatch(IPV4);
    expect(copied).not.toMatch(/\.local\b/);
    expect(copied).not.toMatch(/a=|v=0|ice-ufrag|fingerprint/);
    const invite = new URL(link);
    for (const secret of [
      'Henrietta',
      'Bruno',
      invite.hash.slice(1),
      invite.pathname.split('/').at(-1)!,
    ])
      expect(copied).not.toContain(secret);
    if (supported) expect(copied).toMatch(/Server: an ihn weitergeleitet [1-9]/);
    else expect(copied).toContain('Serverzählung nicht verfügbar');

    // The same dialog on a phone.
    await host.setViewportSize({ width: 375, height: 812 });
    await expect
      .poll(() =>
        host.evaluate(() => {
          const d = document.querySelector('dialog .diagnosis')!;
          return d.scrollWidth <= d.clientWidth + 1;
        }),
      )
      .toBe(true);
    await host.screenshot({ path: `${SHOTS}/peer-dialog-mobile.png` });
    await host.setViewportSize({ width: 1440, height: 1000 });

    // The guest copies the diagnosis of all its connections from the connection dialog.
    await guest.locator('.security-badge').click();
    await guest.getByTestId('own-diagnosis').click();
    await expect(guest.getByTestId('diag-peers')).toContainText('Henrietta Organisatorin');
    await expect(guest.getByTestId('diag-report')).toContainText('Rolle: Gast');
    await guest.screenshot({ path: `${SHOTS}/own-dialog-desktop.png` });
    await guest.getByTestId('diag-copy').click();
    const own = await guest.evaluate(() => navigator.clipboard.readText());
    expect(own).toMatch(/Teilnehmer \w{6} \(Gastgeber\)/);
    expect(own).not.toMatch(IPV4);
    expect(own).not.toContain('Henrietta');
    // The /test link opens in a new tab, so the call keeps running.
    await expect(guest.getByRole('link', { name: 'Verbindung testen' })).toHaveAttribute(
      'target',
      '_blank',
    );
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('diagnosis names the failure: no signals from one guest, no candidates from another', async ({
  browser,
}) => {
  const all = await Promise.all([0, 1, 2].map(() => browser.newContext()));
  try {
    // Silent: its browser never hands a signal to the server, as in the reported case.
    await all[1]!.addInitScript(() => {
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function (this: WebSocket, data) {
        if (typeof data === 'string' && data.includes('"type":"signal"')) return;
        return send.call(this, data);
      };
    });
    // Blocked: WebRTC works, but no candidate leaves or enters this browser.
    await all[2]!.addInitScript(() => {
      Object.defineProperty(RTCPeerConnection.prototype, 'onicecandidate', {
        configurable: true,
        get: () => null,
        set: () => {},
      });
      RTCPeerConnection.prototype.addIceCandidate = async () => {};
    });
    const [host, silent, blocked] = await Promise.all(all.map((c) => c.newPage()));
    const link = await createRoom(host);
    await join(host, 'Henrietta Organisatorin', false);
    for (const [page, name] of [
      [silent, 'Stiller Gast'],
      [blocked, 'Gesperrter Gast'],
    ] as const) {
      await page.goto(link);
      await join(page, name, false);
    }
    await host.locator('.toolbar-button', { hasText: 'Teilnehmer' }).click();
    const row = (name: string) => host.locator('.participant-row', { hasText: name });
    await expect(row('Stiller Gast')).toBeVisible();
    await expect(row('Gesperrter Gast')).toBeVisible();

    await row('Stiller Gast').getByTestId('peer-diagnosis').click();
    const verdict = host.getByTestId('diag-verdict');
    await expect(verdict).toHaveAttribute('data-code', 'no-signals', { timeout: 40_000 });
    await expect(verdict).toContainText('Keine Signale von diesem Teilnehmer angekommen');
    await expect(host.getByTestId('diag-received')).toHaveText(/^0/);
    await mkdir(SHOTS, { recursive: true });
    await host.screenshot({ path: `${SHOTS}/peer-dialog-no-signals.png` });
    await host.getByRole('button', { name: 'Schließen', exact: true }).click();

    await row('Gesperrter Gast').getByTestId('peer-diagnosis').click();
    await expect(verdict).toHaveAttribute('data-code', 'no-candidates', { timeout: 40_000 });
    await expect(verdict).toContainText('Signale kommen an, aber keine Kandidaten');
    await host.screenshot({ path: `${SHOTS}/peer-dialog-no-candidates.png` });
    const report = await host.getByTestId('diag-report').textContent();
    expect(report).toContain('Befund: Signale kommen an, aber keine Kandidaten');
    expect(report).toMatch(/Kandidaten Gegenstelle: keine/);
    expect(report).not.toMatch(IPV4);
    expect(report).not.toContain('Gesperrter');
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});
