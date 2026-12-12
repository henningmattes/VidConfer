import { chromium } from '@playwright/test';
import { mkdir } from 'node:fs/promises';
await mkdir('artifacts', { recursive: true });
const browser = await chromium.launch({
  headless: true,
  args: [
    '--use-fake-device-for-media-stream',
    '--use-fake-ui-for-media-stream',
    '--autoplay-policy=no-user-gesture-required',
  ],
});
try {
  const context = await browser.newContext({
    permissions: ['camera', 'microphone'],
    viewport: { width: 1440, height: 1050 },
  });
  const page = await context.newPage();
  const errors = [];
  const external = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push(m.text().replace(/#.*$/, '#[redacted]'));
  });
  context.on('request', (r) => {
    if (
      !r.url().startsWith('http://localhost:4310') &&
      !r.url().startsWith('blob:') &&
      !r.url().startsWith('data:')
    )
      external.push(new URL(r.url()).origin);
  });
  await page.goto('http://localhost:4310');
  await page.screenshot({ path: 'artifacts/home-desktop.png', fullPage: true });
  await page.getByRole('button', { name: 'Konferenz starten', exact: true }).click();
  await page.getByRole('button', { name: 'Raum erstellen', exact: true }).click();
  await page.locator('#display-name').fill('Host Test');
  const guest = await page
    .getByRole('textbox', { name: 'Einladungslink', exact: true })
    .inputValue();
  await page.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
  await page.waitForFunction(
    () =>
      document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'),
    { timeout: 45000 },
  );
  await page.screenshot({ path: 'artifacts/preview-desktop.png', fullPage: true });
  await page.getByTestId('join-button').click();
  const secondContext = await browser.newContext({
    permissions: ['camera', 'microphone'],
    viewport: { width: 1440, height: 1050 },
  });
  const second = await secondContext.newPage();
  second.on('pageerror', (e) => errors.push(e.message));
  await second.goto(guest);
  await second.locator('#display-name').fill('Gast Test');
  await second.getByRole('button', { name: 'Kameravorschau einschalten', exact: true }).click();
  await second.waitForFunction(
    () =>
      document.querySelector('.camera-notice')?.textContent?.includes('auf diesem Gerät ersetzt'),
    { timeout: 45000 },
  );
  await second.getByTestId('join-button').click();
  await page.waitForSelector('.camera-gallery .video-tile:not(.is-self)[data-status="connected"]', {
    timeout: 40000,
  });
  await page.waitForFunction(
    () => {
      const v = document.querySelector('.camera-gallery .video-tile:not(.is-self) video');
      return v && v.videoWidth > 0 && v.currentTime > 1;
    },
    { timeout: 30000 },
  );
  await page.screenshot({ path: 'artifacts/conference-desktop.png', fullPage: true });
  console.log(
    JSON.stringify({
      success: true,
      external,
      errors,
      remoteVideo: await page
        .locator('.camera-gallery .video-tile:not(.is-self) video')
        .evaluate((v) => ({ width: v.videoWidth, height: v.videoHeight, time: v.currentTime })),
    }),
  );
  await secondContext.close();
  await context.close();
} catch (error) {
  console.error(String(error).replace(/https?:\/\/[^\s]+#\S+/g, '[invitation redacted]'));
  process.exitCode = 1;
} finally {
  await browser.close();
}
