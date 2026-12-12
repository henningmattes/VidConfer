import { test, expect } from '@playwright/test';
import {
  ORIGIN,
  createRoom,
  installMediaInstrumentation,
  join,
  rawWasNeverSent,
} from './helpers.ts';
import { mkdir } from 'node:fs/promises';

test('responsive entry and complete installable app assets', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByRole('heading', { level: 1 })).toContainText('zusammen');
  await page.setViewportSize({ width: 390, height: 844 });
  await expect
    .poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth))
    .toBe(true);
  await mkdir('artifacts', { recursive: true });
  await page.screenshot({ path: 'artifacts/home-mobile.png', fullPage: true });
  const manifest = await (await page.request.get('/manifest.webmanifest')).json();
  expect(manifest.display).toBe('standalone');
  for (const icon of manifest.icons) expect((await page.request.get(icon.src)).ok()).toBe(true);
  expect((await page.request.get('/sw.js')).ok()).toBe(true);
});

test('protected human cameras, adaptive quality, two windows, reconnect and model failure', async ({
  browser,
}) => {
  const first = await browser.newContext({ permissions: ['camera', 'microphone'] });
  const second = await browser.newContext({ permissions: ['camera', 'microphone'] });
  try {
    await installMediaInstrumentation(first);
    await installMediaInstrumentation(second);
    const external = new Set<string>();
    const errors: string[] = [];
    for (const context of [first, second])
      context.on('request', (r) => {
        if (
          !r.url().startsWith(ORIGIN) &&
          !r.url().startsWith('blob:') &&
          !r.url().startsWith('data:')
        )
          external.add(new URL(r.url()).origin);
      });
    const host = await first.newPage();
    const guest = await second.newPage();
    host.on('pageerror', (e) => errors.push(e.message));
    guest.on('pageerror', (e) => errors.push(e.message));
    const link = await createRoom(host, 'Testpasswort');
    await join(host, 'Gastgeber');
    await guest.goto(link);
    await join(guest, 'Gast', true, 'Testpasswort');
    const remote = host.locator('.camera-gallery .video-tile:not(.is-self)');
    await expect(remote).toHaveAttribute('data-status', 'connected');
    const video = remote.locator('video');
    // "Auto" in a healthy two-person room: at least 640 × 360, microphone off too.
    await expect
      .poll(() => video.evaluate((v) => v.videoWidth), { timeout: 25000 })
      .toBeGreaterThanOrEqual(640);
    await expect.poll(() => video.evaluate((v) => v.currentTime)).toBeGreaterThan(1);
    // The top-left background is replaced; a central person region remains nonuniform.
    const pixels = await video.evaluate((v) => {
      const canvas = document.createElement('canvas');
      canvas.width = v.videoWidth;
      canvas.height = v.videoHeight;
      const c = canvas.getContext('2d')!;
      c.drawImage(v, 0, 0);
      return {
        background: [...c.getImageData(2, 2, 1, 1).data],
        person: [
          ...c.getImageData(Math.floor(canvas.width * 0.5), Math.floor(canvas.height * 0.3), 1, 1)
            .data,
        ],
      };
    });
    expect(Math.abs(pixels.background[0] - 217)).toBeLessThan(20);
    expect(Math.abs(pixels.background[1] - 228)).toBeLessThan(20);
    expect(pixels.person.slice(0, 3)).not.toEqual(pixels.background.slice(0, 3));
    await mkdir('artifacts', { recursive: true });
    await host.screenshot({ path: 'artifacts/conference-human.png', fullPage: true });
    expect(await rawWasNeverSent(host)).toBe(true);
    expect(await rawWasNeverSent(guest)).toBe(true);
    await guest.getByRole('button', { name: 'Mikrofon einschalten', exact: true }).click();
    await expect
      .poll(() => video.evaluate((v) => v.videoWidth), { timeout: 25000 })
      .toBeGreaterThanOrEqual(640);
    await host.getByRole('button', { name: 'Bildschirm teilen', exact: true }).click();
    await host.getByRole('button', { name: 'Weiteres Fenster', exact: true }).click();
    await expect(guest.locator('.shared-stage .is-screen')).toHaveCount(2);
    await expect
      .poll(() =>
        guest
          .locator('.shared-stage video')
          .evaluateAll((videos) => videos.every((v) => (v as HTMLVideoElement).videoWidth > 0)),
      )
      .toBe(true);
    await host.screenshot({ path: 'artifacts/two-windows.png', fullPage: true });
    await host.locator('.shared-stage .tile-stop').first().click();
    await expect(guest.locator('.shared-stage .is-screen')).toHaveCount(1);
    // Relay reconnect keeps the media session; it must also work in a locked room.
    await host.getByRole('button', { name: /Teilnehmer/ }).click();
    await host
      .getByRole('button', { name: 'Raum für neue Teilnehmer sperren', exact: true })
      .click();
    await expect(
      host.getByRole('button', { name: 'Raum wieder öffnen', exact: true }),
    ).toBeVisible();
    await guest.evaluate(() => (window as any).__sockets.at(-1).close(4001, 'test-reconnect'));
    await expect.poll(() => guest.evaluate(() => (window as any).__sockets.length)).toBe(2);
    await expect
      .poll(async () => (await guest.locator('.call-status').allTextContents()).join(''))
      .not.toContain('unterbrochen');
    await expect(remote).toHaveAttribute('data-status', 'connected');
    await expect.poll(() => video.evaluate((v) => v.currentTime)).toBeGreaterThan(2);
    // A worker error turns off the camera, stops capture, and never attaches raw video.
    await guest.evaluate(() =>
      (window as any).__workers[0].dispatchEvent(
        new MessageEvent('message', {
          data: { type: 'fault', reason: 'Testfehler im Hintergrundschutz' },
        }),
      ),
    );
    await expect(guest.locator('.camera-error-banner')).toContainText('Testfehler');
    await expect(remote).toHaveAttribute('data-camera-on', 'false');
    expect(await rawWasNeverSent(guest)).toBe(true);
    expect(
      await guest.evaluate(() =>
        (window as any).__rawCamera.every((t: MediaStreamTrack) => t.readyState === 'ended'),
      ),
    ).toBe(true);
    expect([...external]).toEqual([]);
    expect(errors).toEqual([]);
  } finally {
    await first.close();
    await second.close();
  }
});

test('wrong passwords remain outside the conference and no account is required', async ({
  browser,
}) => {
  const hostContext = await browser.newContext();
  const guestContext = await browser.newContext();
  try {
    const host = await hostContext.newPage();
    const guest = await guestContext.newPage();
    const link = await createRoom(host, 'korrekt');
    await join(host, 'Host', false);
    await guest.goto(link);
    await join(guest, 'Gast', false, 'falsch');
    await expect(guest.locator('.preview-form .alert-error')).toContainText('ungültig');
    await expect(host.locator('.camera-gallery .video-tile')).toHaveCount(1);
  } finally {
    await hostContext.close();
    await guestContext.close();
  }
});

test('a custom background image replaces the room behind the person for every participant', async ({
  browser,
}) => {
  const first = await browser.newContext({ permissions: ['camera', 'microphone'] });
  const second = await browser.newContext({ permissions: ['camera', 'microphone'] });
  try {
    await installMediaInstrumentation(first);
    await installMediaInstrumentation(second);
    const host = await first.newPage();
    const guest = await second.newPage();
    const link = await createRoom(host);
    await join(host, 'Gastgeber');
    await guest.goto(link);
    await join(guest, 'Gast', false);
    const png = await host.evaluate(() => {
      const canvas = document.createElement('canvas');
      canvas.width = 64;
      canvas.height = 36;
      const c = canvas.getContext('2d')!;
      c.fillStyle = '#c81e1e';
      c.fillRect(0, 0, canvas.width, canvas.height);
      return canvas.toDataURL('image/png').split(',')[1];
    });
    await host.getByRole('button', { name: 'Einstellungen', exact: true }).click();
    await host.getByLabel('Eigenes Hintergrundbild auswählen').setInputFiles({
      name: 'hintergrund.png',
      mimeType: 'image/png',
      buffer: Buffer.from(png, 'base64'),
    });
    // The guest receives the composed picture: the corner shows the chosen image.
    const remote = guest.locator('.camera-gallery .video-tile:not(.is-self) video').first();
    await expect
      .poll(() =>
        remote.evaluate((v: HTMLVideoElement) => {
          if (!v.videoWidth) return false;
          const canvas = document.createElement('canvas');
          canvas.width = v.videoWidth;
          canvas.height = v.videoHeight;
          const c = canvas.getContext('2d')!;
          c.drawImage(v, 0, 0);
          const [r, g, b] = c.getImageData(2, 2, 1, 1).data;
          return r > 150 && g < 100 && b < 100;
        }),
      )
      .toBe(true);
    expect(await rawWasNeverSent(host)).toBe(true);
  } finally {
    await first.close();
    await second.close();
  }
});

test('replacing the background can be switched off explicitly and on again', async ({
  browser,
}) => {
  const first = await browser.newContext({ permissions: ['camera', 'microphone'] });
  const second = await browser.newContext({ permissions: ['camera', 'microphone'] });
  try {
    await installMediaInstrumentation(first);
    await installMediaInstrumentation(second);
    const host = await first.newPage();
    const guest = await second.newPage();
    const link = await createRoom(host);
    await join(host, 'Gastgeber');
    await guest.goto(link);
    await join(guest, 'Gast', false);
    const remote = guest.locator('.camera-gallery .video-tile:not(.is-self) video').first();
    const corner = () =>
      remote.evaluate((v: HTMLVideoElement) => {
        if (!v.videoWidth) return [0, 0, 0];
        const canvas = document.createElement('canvas');
        canvas.width = v.videoWidth;
        canvas.height = v.videoHeight;
        const c = canvas.getContext('2d')!;
        c.drawImage(v, 0, 0);
        return [...c.getImageData(2, 2, 1, 1).data].slice(0, 3);
      });
    // The corner of the real (synthetic) camera picture, for comparison.
    const original = await host.evaluate(async () => {
      const raw = (window as any).__rawCamera.at(-1) as MediaStreamTrack;
      const video = document.createElement('video');
      video.muted = true;
      video.srcObject = new MediaStream([raw.clone()]);
      await video.play();
      const canvas = document.createElement('canvas');
      canvas.width = video.videoWidth;
      canvas.height = video.videoHeight;
      const c = canvas.getContext('2d')!;
      c.drawImage(video, 0, 0);
      return [...c.getImageData(8, 8, 1, 1).data].slice(0, 3);
    });
    const near = (a: number[], b: number[], tolerance: number) =>
      a.every((value, i) => Math.abs(value - b[i]) <= tolerance);
    await host.getByRole('button', { name: 'Einstellungen', exact: true }).click();
    await host.getByRole('button', { name: 'Hintergrund nicht ersetzen', exact: true }).click();
    await expect(host.locator('.settings-section .camera-notice')).toContainText('nicht ersetzt');
    await expect.poll(async () => near(await corner(), original, 40)).toBe(true);
    // Any colour turns replacement on again.
    await host.getByRole('button', { name: 'Hintergrund Nacht', exact: true }).click();
    await expect.poll(async () => near(await corner(), [38, 62, 71], 30)).toBe(true);
    await expect(host.locator('.settings-section .camera-notice')).toContainText(
      'auf diesem Gerät ersetzt',
    );
    expect(await rawWasNeverSent(host)).toBe(true);
  } finally {
    await first.close();
    await second.close();
  }
});

test('host removal rotates invitations, and remaining guests keep video after the host leaves', async ({
  browser,
}) => {
  const contexts = await Promise.all(
    Array.from({ length: 4 }, () => browser.newContext({ permissions: ['camera', 'microphone'] })),
  );
  try {
    await Promise.all(contexts.map((c) => installMediaInstrumentation(c)));
    const [host, first, second, third] = await Promise.all(contexts.map((c) => c.newPage()));
    const oldLink = await createRoom(host);
    await join(host, 'Gastgeber', false);
    await first.goto(oldLink);
    await join(first, 'Erster', false);
    await second.goto(oldLink);
    await join(second, 'Zweiter');
    await expect(
      host.locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]'),
    ).toHaveCount(2);
    await host.getByRole('button', { name: /Teilnehmer/ }).click();
    await host.getByRole('button', { name: 'Erster entfernen', exact: true }).click();
    await host.getByRole('button', { name: 'Teilnehmer entfernen', exact: true }).click();
    await expect(first.getByRole('heading', { level: 1 })).toContainText('deine Teilnahme beendet');
    await second.getByRole('button', { name: 'Einladen', exact: true }).click();
    await expect(second.getByRole('button', { name: 'Link kopieren', exact: true })).toBeEnabled();
    const newLink = await second.locator('#invitation').inputValue();
    expect(newLink !== oldLink).toBe(true);
    const parts = new URLSearchParams(new URL(newLink).hash.slice(1));
    expect(parts.has('h') || parts.has('s')).toBe(false);
    // The removed device never learns the new access token.
    const removedLink = new URLSearchParams(new URL(first.url()).hash.slice(1));
    expect(removedLink.get('a') === parts.get('a')).toBe(false);
    await second.getByRole('button', { name: 'Schließen', exact: true }).click();
    const stale = await contexts[1].newPage();
    await stale.goto(oldLink);
    await expect(stale.locator('.invalid-invite')).toContainText('erneuert');
    await third.goto(newLink);
    await join(third, 'Dritter');
    await expect(
      second.locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]'),
    ).toHaveCount(2);
    const video = second.locator('video[aria-label="Kamera von Dritter"]');
    await expect.poll(() => video.evaluate((v) => v.currentTime)).toBeGreaterThan(0.5);
    const before = await video.evaluate((v) => v.currentTime);
    await host.getByRole('button', { name: 'Verlassen', exact: true }).click();
    await expect(second.locator('.camera-gallery .video-tile')).toHaveCount(2);
    await expect.poll(() => video.evaluate((v) => v.currentTime)).toBeGreaterThan(before + 0.5);
    expect(await rawWasNeverSent(second)).toBe(true);
    expect(await rawWasNeverSent(third)).toBe(true);
  } finally {
    await Promise.all(contexts.map((c) => c.close()));
  }
});

test('modified signed SDP cannot establish a media connection', async ({ browser }) => {
  const hostContext = await browser.newContext();
  const guestContext = await browser.newContext();
  try {
    await guestContext.addInitScript(() => {
      const send = WebSocket.prototype.send;
      WebSocket.prototype.send = function (data) {
        if (typeof data === 'string')
          try {
            const m = JSON.parse(data);
            if (m.type === 'signal') {
              const parts = m.token.split('.');
              const payload = JSON.parse(atob(parts[1].replace(/-/g, '+').replace(/_/g, '/')));
              if (payload.description?.sdp) {
                payload.description.sdp = payload.description.sdp.replace(
                  /a=fingerprint:sha-256 [^\r\n]+/,
                  'a=fingerprint:sha-256 AA:BB:CC:DD',
                );
                parts[1] = btoa(JSON.stringify(payload))
                  .replace(/=/g, '')
                  .replace(/\+/g, '-')
                  .replace(/\//g, '_');
                m.token = parts.join('.');
                data = JSON.stringify(m);
              }
            }
          } catch {
            /* Non-JSON control frames pass through. */
          }
        return send.call(this, data);
      };
    });
    const host = await hostContext.newPage();
    const guest = await guestContext.newPage();
    const link = await createRoom(host);
    await join(host, 'Host', false);
    await guest.goto(link);
    await join(guest, 'Tampered', false);
    await expect(host.locator('.toast')).toContainText('nicht authentifizierte');
    expect(
      await host
        .locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]')
        .count(),
    ).toBe(0);
    expect(await host.locator('.camera-gallery .video-tile:not(.is-self) video').count()).toBe(0);
  } finally {
    await hostContext.close();
    await guestContext.close();
  }
});

test('the chosen camera resolution is what the other side receives, also without replacement', async ({
  browser,
}) => {
  test.setTimeout(150_000);
  const first = await browser.newContext({ permissions: ['camera', 'microphone'] });
  const second = await browser.newContext({ permissions: ['camera', 'microphone'] });
  try {
    await installMediaInstrumentation(first);
    await installMediaInstrumentation(second);
    const host = await first.newPage();
    const guest = await second.newPage();
    const link = await createRoom(host);
    await join(host, 'Gastgeber', false);
    await guest.goto(link);
    await join(guest, 'Gast');
    const video = host.locator('.camera-gallery .video-tile:not(.is-self) video').first();
    const width = () => video.evaluate((v: HTMLVideoElement) => v.videoWidth);
    await guest.getByRole('button', { name: 'Einstellungen', exact: true }).click();
    const select = guest.locator('#camera-resolution');
    await expect(select).toHaveValue('auto');
    // Fixed levels, with the guest's microphone off.
    await select.selectOption('360p');
    await expect.poll(width, { timeout: 30000 }).toBe(640);
    await select.selectOption('720p');
    await expect.poll(width, { timeout: 40000 }).toBe(1280);
    await expect(guest.getByTestId('resolution-hint')).toContainText('1280 × 720');
    // Sending without replacement keeps the chosen level.
    await guest.getByRole('button', { name: 'Hintergrund nicht ersetzen', exact: true }).click();
    await select.selectOption('540p');
    await expect.poll(width, { timeout: 40000 }).toBe(960);
    // The local connection view shows what the encoder really sends.
    await guest.getByRole('button', { name: 'Schließen', exact: true }).click();
    await guest.locator('.security-badge').click();
    await expect(guest.getByTestId('send-resolution')).toContainText('960 × 540', {
      timeout: 15000,
    });
    // The choice is kept on this device.
    expect(await guest.evaluate(() => localStorage.getItem('vidconfer-resolution'))).toBe('540p');
    expect(await rawWasNeverSent(guest)).toBe(true);
  } finally {
    await first.close();
    await second.close();
  }
});
