import { test, expect, type Browser, type BrowserContext, type Page } from '@playwright/test';
import {
  ORIGIN,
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

test('"Ablehnen und Link erneuern": the old link fails, admitted guests stay, the new link works', async ({
  browser,
}) => {
  const all = await contexts(browser, 5);
  try {
    const [host, erika, mallory, paula, newcomer] = await Promise.all(all.map((c) => c.newPage()));
    const oldLink = await createRoom(host, '', true);
    await join(host, 'Gastgeberin', false);
    await openParticipants(host);
    const waiting = host.getByTestId('waiting-guest');
    await erika.goto(oldLink);
    await join(erika, 'Erika', false);
    await host.getByRole('button', { name: 'Erika zulassen', exact: true }).click();
    await expect(host.locator(connected)).toHaveCount(1);
    await expect(erika.locator(connected)).toHaveCount(1);
    for (const [page, name] of [
      [mallory, 'Mallory'],
      [paula, 'Paula'],
    ] as const) {
      await page.goto(oldLink);
      await join(page, name, false);
      await expect(page.getByTestId('waiting-notice')).toBeVisible();
    }
    await expect(waiting).toHaveCount(2);

    // The plain "Ablehnen" stays; the renewal asks first and names its consequences.
    await expect(host.getByRole('button', { name: 'Mallory ablehnen', exact: true })).toBeVisible();
    await host
      .getByRole('button', { name: 'Mallory ablehnen und Einladungslink erneuern', exact: true })
      .click();
    const dialog = host.getByRole('dialog');
    await expect(dialog).toContainText('Mallory wird abgelehnt');
    await expect(dialog).toContainText('Der bisherige Link gilt danach nicht mehr');
    await expect(dialog).toContainText('auch die weitere Person im Warteraum');
    await expect(dialog).toContainText('„Link kopieren“ liefert den neuen');
    await host.getByTestId('confirm-deny-renew').click();
    await expect(host.locator('.toast')).toContainText('Der bisherige Link gilt nicht mehr');

    await expect(mallory.getByRole('heading', { level: 1 })).toContainText(
      'Der Gastgeber hat deine Teilnahme abgelehnt.',
    );
    // The other waiting guest is turned away with the old link and told why.
    await expect(
      paula.getByRole('alert').filter({ hasText: 'Einladungslink erneuert' }),
    ).toBeVisible();
    await expect(waiting).toHaveCount(0);
    // Erika stays connected and receives the new link over her data channel.
    await expect(host.locator(connected)).toHaveCount(1);
    await expect(erika.locator(connected)).toHaveCount(1);
    await host
      .getByRole('contentinfo')
      .getByRole('button', { name: 'Einladen', exact: true })
      .click();
    await expect(host.getByTestId('invite-renewed')).toContainText(
      'Ältere Links gelten nicht mehr',
    );
    const newLink = await host.locator('#invitation').inputValue();
    expect(newLink === oldLink).toBe(false);
    const parts = new URLSearchParams(new URL(newLink).hash.slice(1));
    const old = new URLSearchParams(new URL(oldLink).hash.slice(1));
    expect(parts.get('a') === old.get('a') || parts.get('k') === old.get('k')).toBe(false);
    expect(parts.has('h') || parts.has('s')).toBe(false);
    await host.getByRole('button', { name: 'Schließen', exact: true }).click();
    await erika.getByRole('button', { name: 'Einladen', exact: true }).click();
    await expect(erika.getByRole('button', { name: 'Link kopieren', exact: true })).toBeEnabled();
    await expect(erika.locator('#invitation')).toHaveValue(newLink);
    await erika.getByRole('button', { name: 'Schließen', exact: true }).click();

    // The old link no longer opens the room, not even as a new session.
    const stale = await all[2].newPage();
    await stale.goto(oldLink);
    await expect(stale.locator('.invalid-invite')).toContainText('erneuert');
    // The new link works: the newcomer waits and is admitted.
    await newcomer.goto(newLink);
    await join(newcomer, 'Neu', false);
    await expect(newcomer.getByTestId('waiting-notice')).toBeVisible();
    await expect(waiting).toHaveCount(1);
    await host.getByRole('button', { name: 'Neu zulassen', exact: true }).click();
    await expect(host.locator(connected)).toHaveCount(2);
    await expect(erika.locator(connected)).toHaveCount(2);
    await expect(newcomer.locator(connected)).toHaveCount(2);
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('waiting room toggled during the call: on, "Alle zulassen", off admits, a lock admits nobody', async ({
  browser,
}) => {
  const all = await contexts(browser, 6);
  try {
    const [host, direct, second, third, late, locked] = await Promise.all(
      all.map((c) => c.newPage()),
    );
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

    // A locked room lets nobody in, not even from the waiting room.
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-checked', 'true');
    await locked.goto(link);
    await join(locked, 'Gesperrt', false);
    await expect(waiting).toHaveCount(1);
    await host
      .getByRole('button', { name: 'Raum für neue Teilnehmer sperren', exact: true })
      .click();
    await expect(host.getByTestId('waiting-locked')).toContainText('Der Raum ist gesperrt');
    await expect(
      host.getByRole('button', { name: 'Gesperrt zulassen', exact: true }),
    ).toBeDisabled();
    await expect(host.getByRole('button', { name: 'Alle zulassen', exact: true })).toBeDisabled();
    await toggle.click();
    await expect(toggle).toHaveAttribute('aria-checked', 'false');
    // Longer than the guest's retry interval: its requests are not answered either.
    await locked.waitForTimeout(6000);
    await expect(waiting).toHaveCount(1);
    await expect(locked.getByTestId('waiting-notice')).toBeVisible();
    await expect(host.locator(connected)).toHaveCount(4);
    // Opened again, without waiting room, the guest's next request gets in.
    await host.getByRole('button', { name: 'Raum wieder öffnen', exact: true }).click();
    await expect(waiting).toHaveCount(0);
    await expect(locked.getByTestId('waiting-notice')).toBeHidden();
    await expect(host.locator(connected)).toHaveCount(5);
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('returning guests skip the waiting room; settings survive host-link recovery on a new device', async ({
  browser,
}) => {
  const all = await contexts(browser, 3);
  try {
    await installMediaInstrumentation(all[1], false);
    const [host, guest] = await Promise.all(all.slice(0, 2).map((c) => c.newPage()));
    const frames = { sent: [] as string[], received: [] as string[] };
    guest.on('websocket', (socket) => {
      socket.on('framesent', (frame) => frames.sent.push(String(frame.payload)));
      socket.on('framereceived', (frame) => frames.received.push(String(frame.payload)));
    });
    const types = (list: string[]) => list.map((frame) => JSON.parse(frame).type);
    const link = await createRoom(host, '', true);
    await join(host, 'Gastgeberin', false);
    await openParticipants(host);
    const waiting = host.getByTestId('waiting-guest');
    await guest.goto(link);
    await join(guest, 'Rückkehrer', false);
    await expect(waiting).toHaveCount(1);
    await host.getByRole('button', { name: 'Rückkehrer zulassen', exact: true }).click();
    await expect(host.locator(connected)).toHaveCount(1);

    // An admission request of the admitted session reaches the host again, as after a
    // long network drop with an expired certificate. The host recognises session and
    // key and answers with a certificate instead of the waiting room.
    const request = frames.sent.filter((frame) => JSON.parse(frame).type === 'admit').at(-1)!;
    let mark = frames.received.length;
    await guest.evaluate((frame) => (window as any).__sockets.at(-1).send(frame), request);
    await expect.poll(() => types(frames.received.slice(mark))).toContain('certificate');
    expect(types(frames.received.slice(mark))).not.toContain('waiting');
    await expect(waiting).toHaveCount(0);
    await expect(guest.getByTestId('waiting-notice')).toHaveCount(0);

    // The host changes the chat rule, then continues on another device with its link.
    await openChat(host);
    await host.getByRole('radio', { name: 'Nur Gastgeber' }).check();
    const hostLink = host.url();
    const fragment = new URLSearchParams(new URL(hostLink).hash.slice(1));
    const roomId = new URL(hostLink).pathname.split('/').at(-1);
    await expect
      .poll(async () => {
        const response = await host.request.get(`${ORIGIN}/api/rooms/${roomId}`, {
          headers: { 'x-room-access': fragment.get('a')!, 'x-host-access': fragment.get('h')! },
        });
        return (await response.json()).state.chat;
      })
      .toBe('host');
    await all[0].close();
    const device = await all[2].newPage();
    mark = frames.sent.length;
    const received = frames.received.length;
    await device.goto(hostLink);
    await expect(device.locator('.preview-waiting')).toContainText('Warteraum eingeschaltet');
    await expect(device.getByTestId('state-unverified')).toHaveCount(0);
    await join(device, 'Gastgeberin', false);
    await openParticipants(device);
    await expect(device.getByRole('switch', { name: 'Warteraum' })).toHaveAttribute(
      'aria-checked',
      'true',
    );
    await openChat(device);
    await expect(device.getByRole('radio', { name: 'Nur Gastgeber' })).toBeChecked();
    // The guest renews its admission with the new host session, without waiting.
    await expect(device.locator(connected)).toHaveCount(1);
    await expect.poll(() => types(frames.sent.slice(mark))).toContain('renew');
    await expect.poll(() => types(frames.received.slice(received))).toContain('certificate');
    expect(types(frames.received.slice(received))).not.toContain('waiting');
    await expect(device.getByTestId('waiting-guest')).toHaveCount(0);
  } finally {
    await Promise.all(all.map((c) => c.close()));
  }
});

test('the waiting room chosen at creation holds on any device; a withheld signed state is flagged', async ({
  browser,
}) => {
  const all = await contexts(browser, 4);
  try {
    const [creator, device, guest, withheld] = await Promise.all(all.map((c) => c.newPage()));
    const link = await createRoom(creator, '', true);
    const hostLink = creator.url();
    // The host never joins on the device it created the room with.
    await all[0].close();
    await device.goto(hostLink);
    await expect(device.locator('.preview-waiting')).toContainText('Warteraum eingeschaltet');
    await expect(device.getByTestId('state-unverified')).toHaveCount(0);
    await join(device, 'Gastgeberin', false);
    await guest.goto(link);
    await join(guest, 'Gast', false);
    await expect(guest.getByTestId('waiting-notice')).toBeVisible();
    await openParticipants(device);
    await expect(device.getByTestId('waiting-guest')).toHaveCount(1);

    // A relay that withholds the signed state cannot silently switch the waiting room off.
    await withheld.route('**/api/rooms/*', async (route) => {
      const response = await route.fetch();
      const body = await response.json();
      delete body.stateToken;
      await route.fulfill({ response, json: body });
    });
    await withheld.goto(hostLink);
    await expect(withheld.getByTestId('state-unverified')).toContainText(
      'kein vom Gastgeber signierter Zustand',
    );
    await expect(withheld.locator('.preview-waiting')).toHaveCount(0);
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
    // Alone in the room nobody receives a message: it is not sent and the draft remains.
    await openChat(host);
    await host.locator('#chat-input').fill('Ist jemand da?');
    await host.locator('#chat-input').press('Enter');
    await expect(host.locator('.toast')).toContainText('niemand direkt verbunden');
    await expect(host.locator('#chat-input')).toHaveValue('Ist jemand da?');
    await expect(messages(host)).toHaveCount(0);
    await host.locator('#chat-input').fill('');
    await host.locator('#chat-input').press('Escape');
    await expect(host.locator('#chat-panel')).toBeHidden();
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
