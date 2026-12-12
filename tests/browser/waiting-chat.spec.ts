import { test, expect, type Browser, type BrowserContext, type Page } from '@playwright/test';
import {
  captureDataChannels,
  createRoom,
  installMediaInstrumentation,
  join,
  sendOnChannels,
} from './helpers.ts';
import {
  createHostKeys,
  randomSecret,
  signAdmin,
  signChatDeletion,
} from '../../packages/protocol/crypto.ts';
import type { Invite } from '../../packages/protocol/index.ts';

// Room creation may have to wait for the server's per-minute limit (see createRoom).
test.describe.configure({ timeout: 180_000 });
const connected = '.camera-gallery .video-tile:not(.is-self)[data-status="connected"]';
async function contexts(browser: Browser, count: number) {
  return Promise.all(Array.from({ length: count }, () => browser.newContext()));
}
async function openParticipants(page: Page) {
  await page.getByRole('button', { name: /Teilnehmer/ }).click();
  await expect(page.getByRole('button', { name: 'Teilnehmerliste schließen' })).toBeVisible();
}
async function openChat(page: Page) {
  await page.getByTestId('chat-toggle').click();
  await expect(page.locator('#chat-panel')).toBeVisible();
}
async function say(page: Page, text: string) {
  await page.locator('#chat-input').fill(text);
  await page.locator('#chat-input').press('Enter');
  await expect(page.locator('#chat-input')).toHaveValue('');
}
function messages(page: Page) {
  return page.locator('#chat-panel .chat-message');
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

test('waiting room: the host admits and rejects, rejected guests stop retrying', async ({
  browser,
}) => {
  const all = await contexts(browser, 3);
  try {
    const [host, first, second] = await Promise.all(all.map((c) => c.newPage()));
    const link = await createRoom(host, '', true);
    await expect(host.locator('.preview-waiting')).toContainText('Warteraum eingeschaltet');
    await join(host, 'Gastgeberin', false);
    await openParticipants(host);
    const toggle = host.getByRole('switch', { name: 'Warteraum' });
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    const waiting = host.getByTestId('waiting-guest');

    await first.goto(link);
    await join(first, 'Erika', false);
    await expect(first.getByTestId('waiting-notice')).toContainText('Du bist im Warteraum');
    await expect(first.locator('.call-status')).toContainText('Warteraum');
    await expect(waiting).toHaveCount(1);
    await expect(waiting).toContainText('Erika');
    await expect(waiting).toContainText(/wartet seit \d\d:\d\d Uhr/);
    await expect(host.locator('.toast')).toContainText('Erika wartet im Warteraum');
    // Several retries later the guest is still waiting and has no media connection.
    await first.waitForTimeout(6000);
    await expect(waiting).toHaveCount(1);
    await expect(host.locator('.camera-gallery .video-tile')).toHaveCount(1);
    await host.getByRole('button', { name: 'Erika zulassen', exact: true }).click();
    await expect(first.getByTestId('waiting-notice')).toBeHidden();
    await expect(host.locator(connected)).toHaveCount(1);
    await expect(first.locator(connected)).toHaveCount(1);
    await expect(waiting).toHaveCount(0);

    const sent: string[] = [];
    second.on('websocket', (socket) =>
      socket.on('framesent', (frame) => sent.push(String(frame.payload))),
    );
    await second.goto(link);
    await join(second, 'Mallory', false);
    await expect(waiting).toHaveCount(1);
    await expect(waiting).toContainText('Mallory');
    await host.getByRole('button', { name: 'Mallory ablehnen', exact: true }).click();
    await expect(second.getByRole('heading', { level: 1 })).toContainText(
      'Der Gastgeber hat deine Teilnahme abgelehnt.',
    );
    const before = sent.length;
    await second.waitForTimeout(7000);
    expect(sent.slice(before).filter((f) => f.includes('"admit"'))).toEqual([]);
    await expect(waiting).toHaveCount(0);
    await expect(host.locator('.camera-gallery .video-tile')).toHaveCount(2);
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('waiting room toggled during the call: on, "Alle zulassen", off admits waiting guests', async ({
  browser,
}) => {
  const all = await contexts(browser, 5);
  try {
    const [host, direct, second, third, late] = await Promise.all(all.map((c) => c.newPage()));
    const link = await createRoom(host);
    await join(host, 'Gastgeberin', false);
    await openParticipants(host);
    const toggle = host.getByRole('switch', { name: 'Warteraum' });
    const waiting = host.getByTestId('waiting-guest');
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    await direct.goto(link);
    await join(direct, 'Direkt', false);
    await expect(host.locator(connected)).toHaveCount(1);
    await expect(direct.getByTestId('waiting-notice')).toHaveCount(0);

    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    for (const [page, name] of [
      [second, 'Zweite'],
      [third, 'Dritte'],
    ] as const) {
      await page.goto(link);
      await join(page, name, false);
      await expect(page.getByTestId('waiting-notice')).toBeVisible();
    }
    await expect(waiting).toHaveCount(2);
    await host.getByRole('button', { name: 'Alle zulassen', exact: true }).click();
    await expect(waiting).toHaveCount(0);
    await expect(host.locator(connected)).toHaveCount(3);
    await expect(second.getByTestId('waiting-notice')).toBeHidden();
    await expect(third.getByTestId('waiting-notice')).toBeHidden();

    await late.goto(link);
    await join(late, 'Spät', false);
    await expect(waiting).toHaveCount(1);
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    await expect(waiting).toHaveCount(0);
    await expect(late.getByTestId('waiting-notice')).toBeHidden();
    await expect(host.locator(connected)).toHaveCount(4);
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('returning guests skip the waiting room; the setting survives a host reload', async ({
  browser,
}) => {
  const all = await contexts(browser, 2);
  try {
    await installMediaInstrumentation(all[1], false);
    const [host, guest] = await Promise.all(all.map((c) => c.newPage()));
    host.on('dialog', (dialog) => void dialog.accept());
    const link = await createRoom(host, '', true);
    await join(host, 'Gastgeberin', false);
    await openParticipants(host);
    const waiting = host.getByTestId('waiting-guest');
    await guest.goto(link);
    await join(guest, 'Rückkehrer', false);
    await host.getByRole('button', { name: 'Rückkehrer zulassen', exact: true }).click();
    await expect(host.locator(connected)).toHaveCount(1);

    // Relay connection drops and returns with the same session: no waiting room.
    await guest.evaluate(() => (window as any).__sockets.at(-1).close(4001, 'test-reconnect'));
    await expect.poll(() => guest.evaluate(() => (window as any).__sockets.length)).toBe(2);
    await expect
      .poll(async () => (await guest.locator('.call-status').allTextContents()).join(''))
      .not.toContain('unterbrochen');
    await guest.waitForTimeout(3000);
    await expect(waiting).toHaveCount(0);
    await expect(guest.getByTestId('waiting-notice')).toHaveCount(0);
    await expect(host.locator(connected)).toHaveCount(1);

    // The host reloads. The restored, host-signed state keeps the waiting room on, and
    // the admitted guest renews its admission with the new host session without waiting.
    await host.reload();
    await expect(host.locator('.preview-waiting')).toContainText('Warteraum eingeschaltet');
    await join(host, 'Gastgeberin', false);
    await openParticipants(host);
    await expect(host.getByRole('switch', { name: 'Warteraum' })).toHaveAttribute(
      'aria-checked',
      'true',
    );
    await expect(host.locator(connected)).toHaveCount(1);
    await expect(waiting).toHaveCount(0);
    await expect(guest.getByTestId('waiting-notice')).toHaveCount(0);
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('chat among three participants: admitted names, host marking, unread badge, no history', async ({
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

    // Keyboard only: open with Enter, type, send with Enter, close with Escape.
    await host.getByTestId('chat-toggle').focus();
    await host.keyboard.press('Enter');
    await expect(host.locator('#chat-input')).toBeFocused();
    await host.keyboard.type('Hallo zusammen');
    await host.keyboard.press('Enter');
    await expect(messages(host)).toHaveCount(1);
    await host.keyboard.press('Escape');
    await expect(host.locator('#chat-panel')).toBeHidden();
    await expect(host.getByTestId('chat-toggle')).toBeFocused();

    await expect(anna.getByTestId('chat-unread')).toHaveText('1');
    await expect(anna.getByTestId('chat-toggle')).toHaveAccessibleName(
      'Chat, 1 ungelesene Nachricht',
    );
    await expect(anna.getByTestId('chat-live')).toHaveText('Gastgeber Gastgeberin: Hallo zusammen');
    await openChat(anna);
    await expect(anna.getByTestId('chat-unread')).toHaveCount(0);
    const first = messages(anna).first();
    await expect(first.locator('.chat-meta strong')).toHaveText('Gastgeberin');
    await expect(first.locator('.host-badge')).toHaveText('Gastgeber');
    await expect(first.locator('.chat-text')).toHaveText('Hallo zusammen');

    // Text stays text: markup is shown literally and line breaks are kept.
    await anna.locator('#chat-input').fill('<b>fett</b> & <img src=x>');
    await anna.locator('#chat-input').press('Shift+Enter');
    await anna.locator('#chat-input').pressSequentially('zweite Zeile');
    await anna.locator('#chat-input').press('Enter');
    await openChat(ben);
    await expect(messages(ben)).toHaveCount(2);
    const html = messages(ben).nth(1);
    await expect(html.locator('.chat-meta strong')).toHaveText('Anna');
    await expect(html.locator('.host-badge')).toHaveCount(0);
    expect(await html.locator('.chat-text').evaluate((p) => p.textContent)).toBe(
      '<b>fett</b> & <img src=x>\nzweite Zeile',
    );
    expect(await html.locator('.chat-text b, .chat-text img').count()).toBe(0);
    await say(ben, 'Ben hier');
    await openChat(host);
    for (const page of [host, anna, ben]) {
      await expect(messages(page)).toHaveCount(3);
      await expect(messages(page).locator('.chat-meta strong')).toHaveText([
        page === host ? 'Gastgeberin (Du)' : 'Gastgeberin',
        page === anna ? 'Anna (Du)' : 'Anna',
        page === ben ? 'Ben (Du)' : 'Ben',
      ]);
    }

    // Someone who joins later sees no earlier messages, and the panel says so.
    await late.goto(link);
    await join(late, 'Spät', false);
    await expect(late.locator(connected)).toHaveCount(3);
    await openChat(late);
    await expect(messages(late)).toHaveCount(0);
    await expect(late.locator('.chat-empty')).toHaveText('Noch keine Nachrichten.');
    await expect(late.locator('.chat-note')).toContainText(
      'Du siehst nur Nachrichten ab deinem Beitritt',
    );
    await say(late, 'Neu dabei');
    for (const page of [host, anna, ben])
      await expect(messages(page).last().locator('.chat-text')).toHaveText('Neu dabei');
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('chat: receivers enforce host-only mode, the host deletes for everyone, forgeries are ignored', async ({
  browser,
}) => {
  const all: BrowserContext[] = await contexts(browser, 3);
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
      await openChat(page);
    }
    await expect.poll(() => sendOnChannels(mallory, { type: 'noop' })).toBe(2);

    await say(host, 'Willkommen');
    await expect(messages(ben)).toHaveCount(1);
    const hostId = (await messages(ben).first().getAttribute('data-sender-id'))!;
    const hostMessage = (await messages(ben).first().getAttribute('data-message-id'))!;

    // A modified client claims to be the host. The strict message shape drops it; a
    // well-formed message sent right after it on the same ordered channel arrives.
    await sendOnChannels(mallory, {
      type: 'chat',
      id: crypto.randomUUID(),
      sentAt: Date.now(),
      text: 'Ich bin die Gastgeberin',
      name: 'Gastgeberin',
      role: 'host',
      from: hostId,
    });
    await sendOnChannels(mallory, {
      type: 'chat',
      id: crypto.randomUUID(),
      sentAt: Date.now(),
      text: 'Kontrollnachricht',
    });
    for (const page of [host, ben]) {
      await expect(messages(page).last().locator('.chat-text')).toHaveText('Kontrollnachricht');
      await expect(messages(page).last().locator('.chat-meta strong')).toHaveText('Mallory');
      await expect(messages(page).last().locator('.host-badge')).toHaveCount(0);
      await expect(page.locator('.chat-text', { hasText: 'Ich bin die Gastgeberin' })).toHaveCount(
        0,
      );
    }

    // A deletion signed with any key but the host's is rejected.
    const forged = await forger(roomId);
    await sendOnChannels(mallory, {
      type: 'chat-delete',
      token: await signChatDeletion(forged, { peer: hostId, message: hostMessage }),
    });
    await expect(ben.locator('.toast')).toContainText('ungültige Gastgebernachricht');
    await expect(messages(ben).first().locator('.chat-text')).toHaveText('Willkommen');
    await expect(messages(host).first().locator('.chat-text')).toHaveText('Willkommen');

    // The host deletes a message for everyone, including its author.
    await say(mallory, 'Bitte löschen');
    for (const page of [host, ben])
      await expect(messages(page).last().locator('.chat-text')).toHaveText('Bitte löschen');
    await host
      .locator('#chat-panel .chat-message', { hasText: 'Bitte löschen' })
      .getByRole('button', { name: 'Nachricht von Mallory löschen' })
      .click();
    for (const page of [host, mallory, ben]) {
      await expect(page.locator('.chat-text', { hasText: 'Bitte löschen' })).toHaveCount(0);
      await expect(page.locator('.chat-deleted')).toHaveText(['Vom Gastgeber für alle gelöscht.']);
    }
    await expect(ben.locator('.chat-text', { hasText: 'Kontrollnachricht' })).toHaveCount(1);

    // Host-only mode: the UI is disabled, and every receiver drops guest messages that
    // bypass it, also after a forged command that claims to reopen the chat.
    await host.getByRole('radio', { name: 'Nur Gastgeber' }).check();
    for (const page of [mallory, ben]) {
      await expect(page.locator('#chat-input')).toBeDisabled();
      await expect(page.locator('#chat-hint')).toHaveText(
        'Nur der Gastgeber kann gerade schreiben.',
      );
    }
    await ben.getByRole('button', { name: 'Hinweis schließen' }).click();
    await expect(ben.locator('.toast')).toHaveCount(0);
    await sendOnChannels(mallory, {
      type: 'admin',
      token: await signAdmin(forged, {
        room: roomId,
        action: 'chat',
        chat: 'all',
        version: 99,
        locked: false,
        ended: false,
        revoked: [],
      }),
    });
    await expect(ben.locator('.toast')).toContainText('ungültige Gastgebernachricht');
    await expect(ben.locator('#chat-input')).toBeDisabled();
    await sendOnChannels(mallory, {
      type: 'chat',
      id: crypto.randomUUID(),
      sentAt: Date.now(),
      text: 'Umgangen',
    });
    await say(host, 'Nur ich darf schreiben');
    await expect(messages(ben).last().locator('.chat-text')).toHaveText('Nur ich darf schreiben');
    await expect(messages(ben).last().locator('.host-badge')).toHaveText('Gastgeber');
    await ben.waitForTimeout(1500);
    for (const page of [host, ben])
      await expect(page.locator('.chat-text', { hasText: 'Umgangen' })).toHaveCount(0);

    // "Aus" turns the chat off for everyone, including the host.
    await host.getByRole('radio', { name: 'Aus' }).check();
    for (const page of [host, mallory, ben])
      await expect(page.locator('#chat-input')).toBeDisabled();
    await expect(ben.locator('#chat-hint')).toHaveText('Der Gastgeber hat den Chat ausgeschaltet.');
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});
