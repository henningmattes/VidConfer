import {
  test,
  expect,
  type APIRequestContext,
  type Page,
  type WebSocketRoute,
} from '@playwright/test';
import { ORIGIN, createRoom, installMediaInstrumentation, join } from './helpers.ts';

// Cuts the page's signaling connection while its data channels stay up. Held back, new
// connections stay open without an answer, so the page does not try again by itself.
async function controlSignaling(page: Page) {
  let blocked = false;
  const live: { close: () => Promise<void> }[] = [];
  const held: WebSocketRoute[] = [];
  await page.routeWebSocket(/\/socket$/, (ws) => {
    if (blocked) {
      held.push(ws);
      return;
    }
    const server = ws.connectToServer();
    live.push({
      close: async () => {
        await ws.close({ code: 4000 });
        await server.close();
      },
    });
  });
  return {
    async cut() {
      blocked = true;
      for (const c of live.splice(0)) await c.close();
    },
    // `retry` lets the waiting page connect again; otherwise only a new page load does.
    async restore(retry = true) {
      blocked = false;
      if (retry) for (const ws of held.splice(0)) await ws.close({ code: 4000 });
    },
  };
}
// The room state the server holds, read with the current host link; null if it refuses.
async function serverState(page: Page, request: APIRequestContext) {
  const url = new URL(page.url());
  const link = new URLSearchParams(url.hash.slice(1));
  const response = await request.get(`${ORIGIN}/api/rooms/${url.pathname.split('/')[2]}`, {
    headers: { 'X-Room-Access': link.get('a')!, 'X-Host-Access': link.get('h')! },
  });
  return response.ok() ? (await response.json()).state : null;
}

test('a host without signaling connection brings the server up to date after reconnecting or reloading', async ({
  browser,
  request,
}) => {
  const contexts = await Promise.all(
    Array.from({ length: 3 }, () => browser.newContext({ permissions: ['camera', 'microphone'] })),
  );
  try {
    await Promise.all(contexts.map((c) => installMediaInstrumentation(c, false)));
    const [host, first, second] = await Promise.all(contexts.map((c) => c.newPage()));
    const signaling = await controlSignaling(host);
    const link = await createRoom(host);
    await join(host, 'Gastgeber', false);
    await first.goto(link);
    await join(first, 'Erster', false);
    await second.goto(link);
    await join(second, 'Zweiter', false);
    await expect(
      host.locator('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]'),
    ).toHaveCount(2);

    // The host's signaling drops; it removes a participant. The others learn it over the
    // data channels, the removed device itself only from the server.
    await signaling.cut();
    await expect(host.locator('.call-status')).toContainText('Vermittlung unterbrochen');
    await host.getByRole('button', { name: /Teilnehmer/ }).click();
    await host.getByRole('button', { name: 'Erster entfernen', exact: true }).click();
    await host.getByRole('button', { name: 'Teilnehmer entfernen', exact: true }).click();
    await expect(second.locator('.camera-gallery .video-tile')).toHaveCount(2);
    // The server still has the old access token and refuses the host link's new one.
    await expect.poll(() => serverState(host, request)).toBeNull();

    // Back online, the host hands the removal over and later commands are accepted.
    await signaling.restore();
    await expect.poll(async () => (await serverState(host, request))?.version ?? -1).toBe(1);
    expect((await serverState(host, request)).revoked).toHaveLength(1);
    await expect(first.getByRole('heading', { level: 1 })).toContainText('deine Teilnahme beendet');
    await host.getByRole('button', { name: 'Raum für neue Teilnehmer sperren' }).click();
    await expect.poll(async () => (await serverState(host, request))?.locked).toBe(true);
    expect((await serverState(host, request)).version).toBe(2);
    const stale = await contexts[1].newPage();
    await stale.goto(link);
    await expect(stale.locator('.invalid-invite')).toContainText('erneuert');

    // Offline again, it opens the room and removes the second guest, then reloads before
    // the connection returns: the tab's storage still holds both commands.
    await signaling.cut();
    await expect(host.locator('.call-status')).toContainText('Vermittlung unterbrochen');
    await host.getByRole('button', { name: 'Raum wieder öffnen' }).click();
    await expect(
      host.getByRole('button', { name: 'Raum für neue Teilnehmer sperren' }),
    ).toBeVisible();
    await host.getByRole('button', { name: 'Zweiter entfernen', exact: true }).click();
    await host.getByRole('button', { name: 'Teilnehmer entfernen', exact: true }).click();
    await expect(host.getByRole('button', { name: 'Zweiter entfernen' })).toHaveCount(0);
    await expect.poll(() => serverState(host, request)).toBeNull();
    await signaling.restore(false);
    await host.reload();
    await host.locator('#display-name').waitFor();
    const state = await serverState(host, request);
    expect(state.version).toBe(4);
    expect(state.locked).toBe(false);
    expect(state.revoked).toHaveLength(2);
    await expect(second.getByRole('heading', { level: 1 })).toContainText(
      'deine Teilnahme beendet',
    );
    await join(host, 'Gastgeber', false);
    await host.getByRole('button', { name: /Teilnehmer/ }).click();
    await host.getByRole('button', { name: 'Raum für neue Teilnehmer sperren' }).click();
    await expect.poll(async () => (await serverState(host, request))?.version).toBe(5);
  } finally {
    await Promise.all(contexts.map((c) => c.close()));
  }
});
