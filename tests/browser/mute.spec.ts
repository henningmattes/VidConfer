import { test, expect, type Browser, type Page } from '@playwright/test';
import { captureDataChannels, createRoom, join, sendOnChannels } from './helpers.ts';
import { createHostKeys, randomSecret, signMute } from '../../packages/protocol/crypto.ts';
import type { Invite } from '../../packages/protocol/index.ts';

// Room creation may have to wait for the server's per-minute limit (see createRoom).
test.describe.configure({ timeout: 180_000 });
const connected = '.camera-gallery .video-tile:not(.is-self)[data-status="connected"]';
async function contexts(browser: Browser, count: number) {
  return Promise.all(Array.from({ length: count }, () => browser.newContext()));
}
// The gallery tile of another participant.
function tile(page: Page, name: string) {
  return page.locator('.camera-gallery .video-tile:not(.is-self)', {
    has: page.locator('.tile-name', { hasText: name }),
  });
}
const microphoneOff = (page: Page) => page.getByRole('button', { name: 'Mikrofon einschalten' });
const microphoneOn = (page: Page) => page.getByRole('button', { name: 'Mikrofon ausschalten' });
const notice = (page: Page) => page.getByTestId('mute-notice');
const MUTED = 'Der Gastgeber hat dein Mikrofon stummgeschaltet.';
// Whether this page plays the audio of participant `id`.
const audioMuted = (page: Page, id: string) =>
  page.evaluate(
    (id) =>
      (document.querySelector(`audio[data-peer-id="${id}"]`) as HTMLAudioElement | null)?.muted,
    id,
  );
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

test('muting: the host mutes one guest and all guests, guests cannot, local muting stays local', async ({
  browser,
}) => {
  const all = await contexts(browser, 3);
  try {
    // Ben acts as a modified client on his real, authenticated data channels.
    await captureDataChannels(all[2]);
    const [host, anna, ben] = await Promise.all(all.map((c) => c.newPage()));
    const link = await createRoom(host);
    const roomId = new URL(link).pathname.split('/').at(-1)!;
    await join(host, 'Gastgeberin', false);
    for (const [page, name] of [
      [anna, 'Anna'],
      [ben, 'Ben'],
    ] as const) {
      await page.goto(link);
      await join(page, name, false);
    }
    for (const page of [host, anna, ben]) await expect(page.locator(connected)).toHaveCount(2);
    for (const page of [host, anna, ben]) {
      await microphoneOff(page).click();
      await expect(microphoneOn(page)).toBeVisible();
    }
    for (const [page, others] of [
      [host, ['Anna', 'Ben']],
      [anna, ['Gastgeberin', 'Ben']],
      [ben, ['Gastgeberin', 'Anna']],
    ] as const)
      for (const name of others)
        await expect(tile(page, name)).toHaveAttribute('data-microphone-on', 'true');
    const annaId = (await tile(host, 'Anna').getAttribute('data-peer-id'))!;
    const hostId = (await tile(anna, 'Gastgeberin').getAttribute('data-peer-id'))!;

    // A guest's menu offers only the local action, and there is no "Alle stummschalten".
    const benTrigger = tile(ben, 'Anna').getByTestId('mute-trigger');
    await expect(benTrigger).toHaveAttribute('title', 'Nur für mich stummschalten');
    await benTrigger.click();
    await expect(ben.getByRole('menu', { name: 'Ton von Anna' })).toBeVisible();
    await expect(ben.getByRole('menuitem', { name: 'Nur für mich stummschalten' })).toBeFocused();
    await expect(ben.getByRole('menuitem', { name: /Für alle/ })).toHaveCount(0);
    await ben.keyboard.press('Escape');
    await expect(ben.getByRole('menu')).toHaveCount(0);
    await expect(benTrigger).toBeFocused();
    await ben.getByRole('button', { name: /Teilnehmer/ }).click();
    await expect(ben.getByTestId('mute-all')).toHaveCount(0);
    await ben.getByRole('button', { name: 'Teilnehmerliste schließen' }).click();

    // The host mutes Anna with the keyboard only.
    const hostTrigger = tile(host, 'Anna').getByTestId('mute-trigger');
    await expect(hostTrigger).toHaveAttribute(
      'title',
      'Stummschalten: für alle (Gastgeber) oder nur für mich',
    );
    await expect(hostTrigger).toHaveAttribute('aria-label', 'Ton von Anna: Mikrofon an');
    await hostTrigger.focus();
    await host.keyboard.press('Enter');
    const forAll = host.getByRole('menuitem', { name: 'Für alle stummschalten (Gastgeber)' });
    await expect(forAll).toBeFocused();
    await expect(forAll).toHaveAttribute('title', 'Für alle stummschalten (Gastgeber)');
    await host.keyboard.press('ArrowDown');
    await expect(host.getByRole('menuitem', { name: 'Nur für mich stummschalten' })).toBeFocused();
    await host.keyboard.press('ArrowUp');
    await expect(forAll).toBeFocused();
    await host.keyboard.press('Enter');
    await expect(host.getByRole('menu')).toHaveCount(0);

    // Anna's own device switched the microphone off: she is told, and everybody sees it.
    await expect(notice(anna)).toHaveAttribute('aria-live', 'polite');
    await expect(notice(anna)).toContainText(MUTED);
    await expect(microphoneOff(anna)).toBeVisible();
    for (const page of [host, ben])
      await expect(tile(page, 'Anna')).toHaveAttribute('data-microphone-on', 'false');
    await expect(tile(host, 'Ben')).toHaveAttribute('data-microphone-on', 'true');
    await expect(microphoneOn(ben)).toBeVisible();
    await expect(microphoneOn(host)).toBeVisible();
    await expect(notice(ben)).toHaveText('');
    // A muted microphone offers the host no "für alle" action, only the local one.
    await hostTrigger.click();
    await expect(host.getByRole('menuitem', { name: /Für alle/ })).toHaveCount(0);
    await host.keyboard.press('Escape');

    // Anna switches it on again herself; the notice goes away.
    await microphoneOff(anna).click();
    await expect(microphoneOn(anna)).toBeVisible();
    await expect(notice(anna)).toHaveText('');
    for (const page of [host, ben])
      await expect(tile(page, 'Anna')).toHaveAttribute('data-microphone-on', 'true');

    // Guests cannot mute others: requests signed with any key but the host's are ignored.
    await expect.poll(() => sendOnChannels(ben, { type: 'noop' })).toBe(2);
    const forged = await forger(roomId);
    await sendOnChannels(ben, { type: 'mute', token: await signMute(forged, 'all') });
    await sendOnChannels(ben, {
      type: 'mute',
      token: await signMute(forged, { peer: annaId, session: crypto.randomUUID() }),
    });
    await anna.waitForTimeout(1500);
    await expect(microphoneOn(anna)).toBeVisible();
    await expect(notice(anna)).toHaveText('');
    await expect(microphoneOn(host)).toBeVisible();
    await expect(tile(ben, 'Anna')).toHaveAttribute('data-microphone-on', 'true');

    // Ben keeps what reaches him, to replay the host's real request later.
    await ben.evaluate(() => {
      const w = window as any;
      w.__muteTokens = [];
      for (const channel of w.__channels as RTCDataChannel[])
        channel.addEventListener('message', (event) => {
          try {
            const m = JSON.parse(event.data);
            if (m.type === 'mute') w.__muteTokens.push(m.token);
          } catch {
            /* Not JSON. */
          }
        });
    });

    // "Alle stummschalten": every guest, not the host.
    await host.getByRole('button', { name: /Teilnehmer/ }).click();
    const muteAll = host.getByTestId('mute-all');
    await expect(muteAll).toHaveAttribute('title', /^Für alle stummschalten \(Gastgeber\)/);
    await muteAll.click();
    for (const page of [anna, ben]) {
      await expect(notice(page)).toContainText(MUTED);
      await expect(microphoneOff(page)).toBeVisible();
    }
    await expect(microphoneOn(host)).toBeVisible();
    await expect(notice(host)).toHaveText('');
    for (const name of ['Anna', 'Ben'])
      await expect(tile(host, name)).toHaveAttribute('data-microphone-on', 'false');
    await expect(tile(anna, 'Ben')).toHaveAttribute('data-microphone-on', 'false');
    await expect(tile(ben, 'Anna')).toHaveAttribute('data-microphone-on', 'false');
    for (const page of [anna, ben])
      await expect(tile(page, 'Gastgeberin')).toHaveAttribute('data-microphone-on', 'true');
    // The participant list shows the same state.
    await expect(host.locator(`.participant-row[data-peer-id="${annaId}"]`)).toHaveAttribute(
      'data-microphone-on',
      'false',
    );
    await expect(muteAll).toBeDisabled();

    // Anna unmutes; Ben replays the host's real request to her. It is ignored.
    await microphoneOff(anna).click();
    await expect(tile(host, 'Anna')).toHaveAttribute('data-microphone-on', 'true');
    const tokens: string[] = await ben.evaluate(() => (window as any).__muteTokens);
    expect(tokens).toHaveLength(1);
    await sendOnChannels(ben, { type: 'mute', token: tokens[0] });
    await anna.waitForTimeout(1500);
    await expect(microphoneOn(anna)).toBeVisible();
    await expect(tile(host, 'Anna')).toHaveAttribute('data-microphone-on', 'true');

    // "Nur für mich stummschalten": only Ben's own playback of Anna, nothing else.
    await expect.poll(() => audioMuted(ben, annaId)).toBe(false);
    await expect.poll(() => audioMuted(host, annaId)).toBe(false);
    await tile(ben, 'Anna').getByTestId('mute-trigger').click();
    await ben.getByRole('menuitem', { name: 'Nur für mich stummschalten' }).click();
    await expect(tile(ben, 'Anna')).toHaveAttribute('data-local-muted', 'true');
    await expect(tile(ben, 'Anna').getByTestId('mute-trigger')).toHaveAttribute(
      'aria-label',
      'Ton von Anna: Mikrofon an, für dich stummgeschaltet',
    );
    await expect.poll(() => audioMuted(ben, annaId)).toBe(true);
    expect(await audioMuted(ben, hostId)).toBe(false);
    expect(await audioMuted(host, annaId)).toBe(false);
    await expect(tile(host, 'Anna')).not.toHaveAttribute('data-local-muted', 'true');
    await expect(tile(host, 'Anna')).toHaveAttribute('data-microphone-on', 'true');
    await expect(microphoneOn(anna)).toBeVisible();
    await expect(notice(anna)).toHaveText('');
    // And back.
    await tile(ben, 'Anna').getByTestId('mute-trigger').click();
    await ben.getByRole('menuitem', { name: 'Für mich wieder hörbar machen' }).click();
    await expect.poll(() => audioMuted(ben, annaId)).toBe(false);
    await expect(tile(ben, 'Anna')).not.toHaveAttribute('data-local-muted', 'true');
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});
