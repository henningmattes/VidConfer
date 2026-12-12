import { readFile } from 'node:fs/promises';
import { test, expect, type Browser, type Page } from '@playwright/test';
import { captureDataChannels, createRoom, join, sendOnChannels } from './helpers.ts';
import {
  createHostKeys,
  randomSecret,
  signAdmin,
  signWhiteboardClear,
} from '../../packages/protocol/crypto.ts';
import type { Invite } from '../../packages/protocol/index.ts';

// Room creation may have to wait for the server's per-minute limit (see createRoom).
test.describe.configure({ timeout: 180_000 });
const connected = '.camera-gallery .video-tile:not(.is-self)[data-status="connected"]';
const RED = [211, 47, 47];
const BLUE = [30, 99, 214];
const GREEN = [46, 125, 50];
async function contexts(browser: Browser, count: number) {
  return Promise.all(Array.from({ length: count }, () => browser.newContext()));
}
function canvas(page: Page) {
  return page.getByTestId('whiteboard-canvas');
}
async function openBoard(page: Page) {
  await page.getByTestId('whiteboard-toggle').click();
  await expect(page.getByTestId('whiteboard')).toBeVisible();
}
// Drags the mouse across the board; positions are fractions of its width and height.
async function draw(page: Page, from: [number, number], to: [number, number]) {
  const box = (await canvas(page).boundingBox())!;
  const at = ([x, y]: [number, number]) => [box.x + x * box.width, box.y + y * box.height] as const;
  await page.mouse.move(...at(from));
  await page.mouse.down();
  await page.mouse.move(...at(to), { steps: 15 });
  await page.mouse.up();
}
// Pixels of roughly the given colour on the board, as the participant sees it.
function ink(page: Page, [r, g, b]: number[]) {
  return canvas(page).evaluate(
    (c: HTMLCanvasElement, [r, g, b]) => {
      const data = c.getContext('2d')!.getImageData(0, 0, c.width, c.height).data;
      let count = 0;
      for (let i = 0; i < data.length; i += 4)
        if (
          Math.abs(data[i] - r) < 30 &&
          Math.abs(data[i + 1] - g) < 30 &&
          Math.abs(data[i + 2] - b) < 30
        )
          count++;
      return count;
    },
    [r, g, b],
  );
}
// A key the host never used: anything signed with it must be rejected by receivers.
async function forger(roomId: string): Promise<Invite> {
  const keys = await createHostKeys();
  return {
    roomId,
    secret: randomSecret(),
    accessToken: randomSecret(),
    hostPublic: keys.publicKey,
    hostPrivate: keys.privateKey,
  };
}
const stroke = (points = [500, 500, 9500, 9500], color = 0) => ({
  type: 'wb-stroke',
  id: crypto.randomUUID(),
  part: 0,
  color,
  width: 1,
  points,
});

test('whiteboard among three: strokes reach the others, host-only mode, late joiner, export, clear', async ({
  browser,
}) => {
  const all = await contexts(browser, 4);
  try {
    const [host, anna, ben, late] = await Promise.all(all.map((c) => c.newPage()));
    const link = await createRoom(host);
    await join(host, 'Gastgeberin', false);
    for (const [page, name] of [
      [anna, 'Anna'],
      [ben, 'Ben'],
    ] as const) {
      await page.goto(link);
      await join(page, name, false);
    }
    for (const page of [host, anna, ben]) await expect(page.locator(connected)).toHaveCount(2);

    // Keyboard: the toolbar button opens the board in the shared stage, focus moves to it.
    await host.getByTestId('whiteboard-toggle').focus();
    await host.keyboard.press('Enter');
    await expect(host.getByTestId('whiteboard')).toBeVisible();
    await expect(host.getByRole('button', { name: 'Stift' })).toBeFocused();
    await expect(host.locator('.shared-stage-header')).toContainText('Whiteboard');
    await expect(canvas(host)).toHaveAttribute('role', 'img');
    await expect(canvas(host)).toHaveAccessibleName('Gemeinsames Whiteboard, leer');
    await openBoard(anna);

    await anna.getByRole('radio', { name: 'Rot' }).check();
    await anna.getByRole('radio', { name: 'Dick' }).check();
    await draw(anna, [0.2, 0.3], [0.6, 0.5]);
    await expect(canvas(anna)).toHaveAttribute('data-own-strokes', '1');
    await expect(canvas(host)).toHaveAttribute('data-strokes', '1');
    await expect.poll(() => ink(host, RED)).toBeGreaterThan(300);
    await expect(canvas(host)).toHaveAccessibleName('Gemeinsames Whiteboard, 1 Strich');
    // Ben's board is closed; the toolbar tells him that something new is there.
    await expect(ben.getByTestId('whiteboard-unseen')).toBeVisible();
    await expect(ben.getByTestId('whiteboard-toggle')).toHaveAccessibleName(
      'Whiteboard, neue Zeichnungen',
    );
    await openBoard(ben);
    await expect(ben.getByTestId('whiteboard-unseen')).toHaveCount(0);
    await expect(canvas(ben)).toHaveAttribute('data-strokes', '1');
    await expect.poll(() => ink(ben, RED)).toBeGreaterThan(300);

    // The host draws in blue; Anna's undo removes only her own stroke, everywhere.
    await host.getByRole('radio', { name: 'Blau' }).check();
    await draw(host, [0.1, 0.8], [0.9, 0.8]);
    for (const page of [host, anna, ben])
      await expect(canvas(page)).toHaveAttribute('data-strokes', '2');
    await anna.getByRole('button', { name: 'Rückgängig' }).click();
    for (const page of [host, anna, ben])
      await expect(canvas(page)).toHaveAttribute('data-strokes', '1');
    await expect.poll(() => ink(ben, RED)).toBe(0);
    await expect.poll(() => ink(ben, BLUE)).toBeGreaterThan(300);
    await draw(anna, [0.3, 0.2], [0.35, 0.6]);
    for (const page of [host, anna, ben])
      await expect(canvas(page)).toHaveAttribute('data-strokes', '2');

    // Only the host may draw: guests are told and cannot draw any more.
    await host.getByTestId('whiteboard').getByRole('radio', { name: 'Nur Gastgeber' }).check();
    for (const page of [anna, ben]) {
      await expect(page.getByTestId('whiteboard-live')).toContainText(
        'Nur der Gastgeber darf zeichnen',
      );
      await expect(page.getByRole('button', { name: 'Stift' })).toBeDisabled();
      await expect(page.getByTestId('whiteboard-hint')).toContainText('Nur der Gastgeber');
    }
    await draw(anna, [0.5, 0.1], [0.9, 0.3]);
    await anna.waitForTimeout(500);
    for (const page of [host, anna, ben])
      await expect(canvas(page)).toHaveAttribute('data-strokes', '2');

    // A late joiner receives the current board from the host.
    await late.goto(link);
    await join(late, 'Spät', false);
    await expect(late.locator(connected)).toHaveCount(3);
    await expect(late.getByTestId('whiteboard-unseen')).toBeVisible();
    await openBoard(late);
    await expect(canvas(late)).toHaveAttribute('data-strokes', '2');
    await expect.poll(() => ink(late, BLUE)).toBeGreaterThan(300);
    await expect.poll(() => ink(late, RED)).toBeGreaterThan(100);
    await expect(late.getByTestId('whiteboard-hint')).toContainText('Nur der Gastgeber');
    await expect(late.getByRole('button', { name: 'Stift' })).toBeDisabled();

    // Export as PNG.
    const download = host.waitForEvent('download');
    await host.getByRole('button', { name: 'Als PNG exportieren' }).click();
    const file = await download;
    expect(file.suggestedFilename()).toMatch(/^whiteboard-\d{4}-\d\d-\d\d-\d{4}\.png$/);
    const png = await readFile((await file.path())!);
    expect([...png.subarray(0, 8)]).toEqual([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    expect(png.length).toBeGreaterThan(2000);

    // Escape closes the board on this device only and returns focus to the toolbar.
    await ben.getByRole('button', { name: 'Als PNG exportieren' }).focus();
    await ben.keyboard.press('Escape');
    await expect(ben.getByTestId('whiteboard')).toHaveCount(0);
    await expect(ben.getByTestId('whiteboard-toggle')).toBeFocused();
    await expect(host.getByTestId('whiteboard')).toBeVisible();

    // The host clears the board for everyone after confirming.
    await host.getByRole('button', { name: 'Alles löschen' }).click();
    await host.getByTestId('confirm-clear').click();
    for (const page of [host, anna, late])
      await expect(canvas(page)).toHaveAttribute('data-strokes', '0');
    for (const page of [anna, ben, late])
      await expect(page.getByTestId('whiteboard-live')).toContainText(
        'Der Gastgeber hat das Whiteboard für alle gelöscht.',
      );
    await expect.poll(() => ink(late, BLUE)).toBe(0);
    await expect.poll(() => ink(late, RED)).toBe(0);
    await openBoard(ben);
    await expect(canvas(ben)).toHaveAttribute('data-strokes', '0');

    // "Aus" closes the board at the guests; the button says why.
    await host.getByTestId('whiteboard').getByRole('radio', { name: 'Aus' }).check();
    for (const page of [anna, ben, late]) {
      await expect(page.getByTestId('whiteboard')).toHaveCount(0);
      await expect(page.getByTestId('whiteboard-toggle')).toHaveAccessibleName(
        'Whiteboard, vom Gastgeber ausgeschaltet',
      );
      await expect(page.getByTestId('whiteboard-live')).toContainText('ausgeschaltet');
    }
    await expect(host.getByRole('button', { name: 'Stift' })).toBeDisabled();
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('whiteboard: receivers enforce host-only mode, drop malformed strokes and ignore forged or replayed clears', async ({
  browser,
}) => {
  const all = await contexts(browser, 3);
  try {
    await captureDataChannels(all[1]);
    const [host, mallory, ben] = await Promise.all(all.map((c) => c.newPage()));
    const link = await createRoom(host);
    const roomId = new URL(link).pathname.split('/').at(-1)!;
    await join(host, 'Gastgeberin', false);
    for (const [page, name] of [
      [mallory, 'Mallory'],
      [ben, 'Ben'],
    ] as const) {
      await page.goto(link);
      await join(page, name, false);
    }
    for (const page of [host, mallory, ben]) {
      await expect(page.locator(connected)).toHaveCount(2);
      await openBoard(page);
    }
    await expect.poll(() => sendOnChannels(mallory, { type: 'noop' })).toBe(2);
    // Mallory's modified client records what arrives on its data channels.
    await mallory.evaluate(() => {
      const w = window as any;
      w.__received = [];
      for (const channel of w.__channels as RTCDataChannel[])
        channel.addEventListener('message', (event) => w.__received.push(String(event.data)));
    });
    await draw(host, [0.1, 0.1], [0.4, 0.2]);
    for (const page of [host, mallory, ben])
      await expect(canvas(page)).toHaveAttribute('data-strokes', '1');

    // Malformed or oversized strokes are dropped; a valid one right after them arrives.
    await sendOnChannels(mallory, stroke(Array.from({ length: 130 }, () => 500)));
    await sendOnChannels(mallory, { ...stroke(), color: 7 });
    await sendOnChannels(mallory, { ...stroke(), width: 9 });
    await sendOnChannels(mallory, stroke([500, 20_000]));
    await sendOnChannels(mallory, { ...stroke(), author: crypto.randomUUID() });
    await sendOnChannels(mallory, { ...stroke(), role: 'host' });
    const valid = stroke([2000, 6000, 8000, 6000], 3);
    await sendOnChannels(mallory, valid);
    for (const page of [host, ben]) {
      await expect(canvas(page)).toHaveAttribute('data-strokes', '2');
      await expect.poll(() => ink(page, GREEN)).toBeGreaterThan(300);
    }

    // A clear signed with any key but the host's is rejected.
    const forged = await forger(roomId);
    await sendOnChannels(mallory, { type: 'wb-clear', token: await signWhiteboardClear(forged) });
    await expect(ben.locator('.toast')).toContainText('ungültige Gastgebernachricht');
    // An unsolicited snapshot is ignored.
    await sendOnChannels(mallory, {
      type: 'wb-snapshot',
      request: crypto.randomUUID(),
      part: 0,
      done: true,
      strokes: [
        {
          author: crypto.randomUUID(),
          id: crypto.randomUUID(),
          color: 1,
          width: 1,
          points: [100, 9000, 9000, 9000],
        },
      ],
      cleared: [],
    });
    await ben.waitForTimeout(1000);
    for (const page of [host, ben]) {
      await expect(canvas(page)).toHaveAttribute('data-strokes', '2');
      await expect.poll(() => ink(page, RED)).toBe(0);
    }

    // Host-only mode: every receiver drops Mallory's strokes and removals that bypass the
    // disabled interface, also after a forged command that claims to reopen the board.
    await host.getByTestId('whiteboard').getByRole('radio', { name: 'Nur Gastgeber' }).check();
    for (const page of [mallory, ben])
      await expect(page.getByTestId('whiteboard-live')).toContainText('Nur der Gastgeber');
    await ben
      .getByRole('button', { name: 'Hinweis schließen' })
      .click({ timeout: 1000 })
      .catch(() => {});
    await expect(ben.locator('.toast')).toHaveCount(0);
    await sendOnChannels(mallory, {
      type: 'admin',
      token: await signAdmin(forged, {
        room: roomId,
        action: 'whiteboard',
        whiteboard: 'all',
        version: 99,
        locked: false,
        ended: false,
        revoked: [],
      }),
    });
    await expect(ben.locator('.toast')).toContainText('ungültige Gastgebernachricht');
    await expect(ben.getByRole('button', { name: 'Stift' })).toBeDisabled();
    await sendOnChannels(mallory, stroke([100, 9000, 9000, 9000], 1));
    await sendOnChannels(mallory, { type: 'wb-remove', id: valid.id });
    await host.getByRole('radio', { name: 'Blau' }).check();
    await draw(host, [0.1, 0.4], [0.9, 0.45]);
    for (const page of [host, ben]) await expect(canvas(page)).toHaveAttribute('data-strokes', '3');
    await ben.waitForTimeout(1500);
    for (const page of [host, ben]) {
      await expect(canvas(page)).toHaveAttribute('data-strokes', '3');
      await expect.poll(() => ink(page, RED)).toBe(0);
      await expect.poll(() => ink(page, GREEN)).toBeGreaterThan(300);
    }

    // The host's clear reaches everybody, Mallory included.
    await host.getByRole('button', { name: 'Alles löschen' }).click();
    await host.getByTestId('confirm-clear').click();
    for (const page of [host, mallory, ben])
      await expect(canvas(page)).toHaveAttribute('data-strokes', '0');
    const clear = await mallory.evaluate(
      () =>
        ((window as any).__received as string[])
          .map((data) => JSON.parse(data))
          .find((m) => m.type === 'wb-clear')?.token as string,
    );
    expect(clear).toBeTruthy();
    // Replaying the host's genuine clear later does not wipe what was drawn since.
    await draw(host, [0.2, 0.6], [0.8, 0.7]);
    for (const page of [host, ben]) await expect(canvas(page)).toHaveAttribute('data-strokes', '1');
    await sendOnChannels(mallory, { type: 'wb-clear', token: clear });
    await ben.waitForTimeout(1500);
    for (const page of [host, ben]) {
      await expect(canvas(page)).toHaveAttribute('data-strokes', '1');
      await expect.poll(() => ink(page, BLUE)).toBeGreaterThan(300);
    }
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});
