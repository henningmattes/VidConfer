import { defineConfig } from '@playwright/test';
// E2E_PORT selects the port of the test server, for example to run beside a local instance.
const port = Number(process.env.E2E_PORT || 4310);
if (!Number.isInteger(port) || port < 1 || port > 65534) throw new Error('E2E_PORT ist ungültig.');
const origin = `http://localhost:${port}`;
// tests/browser/organizers.spec.ts: a second service with ORGANIZER_AUTH=app on the next port.
const organizerOrigin = `http://localhost:${port + 1}`;
export default defineConfig({
  testDir: './tests/browser',
  fullyParallel: false,
  workers: 1,
  timeout: 90_000,
  expect: { timeout: 25_000 },
  // In CI, failures also become check annotations, which the public API shows without login.
  reporter: process.env.CI ? [['list'], ['github']] : [['list']],
  use: {
    baseURL: origin,
    viewport: { width: 1440, height: 1000 },
    headless: true,
    permissions: ['camera', 'microphone'],
    launchOptions: {
      args: [
        '--use-fake-device-for-media-stream',
        '--use-fake-ui-for-media-stream',
        '--autoplay-policy=no-user-gesture-required',
      ],
    },
    screenshot: 'only-on-failure',
    trace: 'off',
  },
  webServer: [
    {
      command: 'node dist/server/apps/server/index.js',
      url: `${origin}/api/health`,
      reuseExistingServer: true,
      timeout: 20_000,
      env: {
        PORT: String(port),
        ALLOWED_ORIGIN: origin,
        DATA_DIR: './test-results/server-data',
        // The default: room creation is left to a reverse proxy, as before.
        ORGANIZER_AUTH: 'off',
      },
    },
    {
      command: 'node dist/server/apps/server/index.js',
      url: `${organizerOrigin}/api/health`,
      // The tests create admins in this DATA_DIR; another service would not see them.
      reuseExistingServer: false,
      timeout: 20_000,
      env: {
        PORT: String(port + 1),
        ALLOWED_ORIGIN: organizerOrigin,
        DATA_DIR: './test-results/server-data-organizers',
        ORGANIZER_AUTH: 'app',
      },
    },
  ],
});
