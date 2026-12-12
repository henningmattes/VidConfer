import { test, expect, type Browser, type Page } from '@playwright/test';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { ORIGIN, PORT, join } from './helpers.ts';

// The second service of playwright.config.ts runs with ORGANIZER_AUTH=app.
const APP_ORIGIN = `http://localhost:${PORT + 1}`;
const DATA_DIR = './test-results/server-data-organizers';
const connected = '.camera-gallery .video-tile:not(.is-self)[data-status="connected"]';

// Admins exist only through the command line on the server, here the built one.
function adminCli(args: string[], input = '') {
  return new Promise<{ code: number | null; out: string }>((resolve) => {
    const child = spawn(process.execPath, ['dist/server/apps/server/admin-cli.js', ...args], {
      env: { ...process.env, DATA_DIR, ORGANIZER_AUTH: 'app', ALLOWED_ORIGIN: APP_ORIGIN },
      windowsHide: true,
    });
    let out = '';
    child.stdout.on('data', (d) => (out += d));
    child.stderr.on('data', (d) => (out += d));
    child.stdin.on('error', () => {});
    child.stdin.end(input);
    child.on('close', (code) => resolve({ code, out }));
  });
}
async function newAdmin() {
  const name = `admin-${randomUUID().slice(0, 8)}`;
  const password = `Admin-${randomUUID()}`;
  const result = await adminCli(['admin', 'setzen', name], `${password}\n${password}\n`);
  expect(result.code, result.out).toBe(0);
  return { name, password };
}
async function signIn(page: Page, name: string, password: string) {
  await page.getByLabel('Name', { exact: true }).fill(name);
  await page.getByLabel('Passwort', { exact: true }).fill(password);
  await page.getByRole('button', { name: 'Anmelden', exact: true }).click();
}
async function adminPage(browser: Browser) {
  const admin = await newAdmin();
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(`${APP_ORIGIN}/verwaltung`);
  await signIn(page, admin.name, admin.password);
  await expect(page.getByRole('heading', { name: 'Veranstalter', exact: true })).toBeVisible();
  return { context, page };
}
async function invite(admin: Page, name: string) {
  await admin.getByLabel('Neuer Veranstalter', { exact: true }).fill(name);
  await admin.getByRole('button', { name: 'Anlegen', exact: true }).click();
  await expect(admin.getByTestId('setup-link')).toContainText(`Einrichtungslink für ${name}`);
  const link = await admin.getByLabel('Einrichtungslink', { exact: true }).inputValue();
  expect(link).toMatch(new RegExp(`^${APP_ORIGIN}/einrichten#[A-Za-z0-9_-]{43}$`));
  await expect(admin.getByTestId(`organizer-${name}`)).toContainText('Eingeladen');
  return link;
}
async function setPassword(page: Page, link: string, password: string) {
  await page.goto(link);
  // The token leaves the address bar at once.
  await expect(page).toHaveURL(`${APP_ORIGIN}/einrichten`);
  await expect(page.getByRole('heading', { name: 'Passwort festlegen' })).toBeVisible();
  await page.getByLabel('Neues Passwort', { exact: true }).fill(password);
  await page.getByLabel('Passwort wiederholen', { exact: true }).fill(password);
  await page.getByRole('button', { name: 'Passwort speichern', exact: true }).click();
  await expect(page.getByRole('heading', { name: 'Passwort gespeichert' })).toBeVisible();
}
const noOverflow = (page: Page) =>
  expect
    .poll(() => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth))
    .toBe(true);

test('admin invites an organiser, who sets a password and creates a room; a guest joins without an account', async ({
  browser,
}) => {
  const { context: adminContext, page: admin } = await adminPage(browser);
  const organizerContext = await browser.newContext();
  const guestContext = await browser.newContext();
  try {
    const name = `anna-${randomUUID().slice(0, 8)}`;
    const password = `Anna-${randomUUID()}`;
    const link = await invite(admin, name);

    const organizer = await organizerContext.newPage();
    await organizer.goto(`${APP_ORIGIN}/`);
    await expect(organizer.getByRole('link', { name: 'Anmelden', exact: true })).toBeVisible();
    // Without a login the start page sends the organiser to the login first.
    await organizer.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
    await expect(organizer).toHaveURL(`${APP_ORIGIN}/anmelden`);
    await expect(organizer.getByRole('heading', { name: 'Anmelden' })).toBeVisible();

    await setPassword(organizer, link, password);
    // The link works only once.
    const late = await guestContext.newPage();
    await late.goto(link);
    await expect(late.getByRole('heading', { name: 'Link nicht nutzbar' })).toBeVisible();
    await late.close();

    await organizer.getByRole('link', { name: 'Zur Startseite' }).click();
    await expect(organizer.locator('.account-chip')).toContainText(name);
    await organizer.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
    await organizer.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
    await organizer.locator('#display-name').waitFor();
    const invitation = await organizer
      .getByRole('textbox', { name: 'Einladungslink', exact: true })
      .inputValue();
    await join(organizer, 'Anna', false);

    // The guest has only the invitation link: no account, no login, no cookie.
    const guest = await guestContext.newPage();
    await guest.goto(invitation);
    await join(guest, 'Gast', false);
    await expect(organizer.locator(connected)).toHaveCount(1);
    await expect(guest.locator(connected)).toHaveCount(1);
    expect(await guestContext.cookies()).toEqual([]);

    await admin.reload();
    await expect(admin.getByTestId(`organizer-${name}`)).toContainText('Aktiv');
    // The header with admin controls fits on a phone.
    await admin.setViewportSize({ width: 390, height: 844 });
    await noOverflow(admin);
    await admin.goto(`${APP_ORIGIN}/`);
    await expect(admin.getByRole('link', { name: 'Verwaltung', exact: true })).toBeVisible();
    await noOverflow(admin);
  } finally {
    await adminContext.close();
    await organizerContext.close();
    await guestContext.close();
  }
});

test('a disabled organiser can neither create rooms nor sign in; removal ends the account', async ({
  browser,
}) => {
  const { context: adminContext, page: admin } = await adminPage(browser);
  const organizerContext = await browser.newContext();
  try {
    const name = `bea-${randomUUID().slice(0, 8)}`;
    const password = `Bea-${randomUUID()}`;
    const link = await invite(admin, name);
    const organizer = await organizerContext.newPage();
    await setPassword(organizer, link, password);
    await organizer.goto(`${APP_ORIGIN}/`);
    await expect(organizer.locator('.account-chip')).toContainText(name);

    await admin.getByRole('button', { name: `${name} deaktivieren`, exact: true }).click();
    await expect(admin.getByTestId(`organizer-${name}`)).toContainText('Deaktiviert');
    // The page still shows the old login; the server refuses the room all the same.
    await organizer.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
    await organizer.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
    await expect(organizer.locator('.dialog .alert-error')).toContainText(
      'Zum Anlegen eines Raums bitte zuerst anmelden.',
    );
    await expect(organizer.locator('#display-name')).toHaveCount(0);
    await organizer.getByRole('button', { name: 'Schließen' }).click();
    await expect(organizer.getByRole('link', { name: 'Anmelden', exact: true })).toBeVisible();
    await organizer.goto(`${APP_ORIGIN}/anmelden`);
    await signIn(organizer, name, password);
    await expect(organizer.getByRole('alert')).toContainText('deaktiviert');

    await admin.getByRole('button', { name: `${name} aktivieren`, exact: true }).click();
    await expect(admin.getByTestId(`organizer-${name}`)).toContainText('Aktiv');
    await signIn(organizer, name, password);
    await expect(organizer).toHaveURL(`${APP_ORIGIN}/`);
    await expect(organizer.locator('.account-chip')).toContainText(name);

    await admin.getByRole('button', { name: `${name} entfernen`, exact: true }).click();
    await admin.locator('.dialog').getByRole('button', { name: 'Entfernen', exact: true }).click();
    await expect(admin.getByTestId(`organizer-${name}`)).toHaveCount(0);
    await organizer.reload();
    await expect(organizer.getByRole('link', { name: 'Anmelden', exact: true })).toBeVisible();
  } finally {
    await adminContext.close();
    await organizerContext.close();
  }
});

test('without ORGANIZER_AUTH the start page, /anmelden and room creation behave as before', async ({
  page,
}) => {
  // There /anmelden belongs to the proxy's login, which then hands over the start page
  // (nginx-site.conf). The route stands in for nginx.
  await page.route(`${ORIGIN}/anmelden`, async (route) =>
    route.fulfill({ response: await page.request.get(`${ORIGIN}/`) }),
  );
  await page.goto(`${ORIGIN}/anmelden`);
  await expect(page.getByRole('heading', { level: 1 })).toContainText('zusammen');
  await page.goto(`${ORIGIN}/`);
  await expect(page.getByRole('link', { name: 'Anmelden' })).toHaveCount(0);
  await expect(page.locator('.account-chip')).toHaveCount(0);
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Raum erstellen', exact: true })).toBeVisible();
  expect((await page.request.get(`${ORIGIN}/verwaltung`)).status()).toBe(404);
  expect((await page.request.get(`${ORIGIN}/api/auth/session`)).status()).toBe(404);
  expect(await (await page.request.get(`${ORIGIN}/api/config`)).json()).not.toHaveProperty(
    'organizerAuth',
  );
});
