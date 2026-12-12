import { defineConfig } from '@playwright/test';
// E2E_PORT selects the port of the test server, for example to run beside a local instance.
const port = Number(process.env.E2E_PORT || 4310);
if (!Number.isInteger(port) || port < 1 || port > 65535) throw new Error('E2E_PORT ist ungültig.');
const origin = `http://localhost:${port}`;
export default defineConfig({
  testDir: './tests/browser',
  fullyParallel: false,
  workers: 1,
  timeout: 90_000,
  expect: { timeout: 25_000 },
  reporter: [['list']],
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
  webServer: {
    command: 'node dist/server/apps/server/index.js',
    url: `${origin}/api/health`,
    reuseExistingServer: true,
    timeout: 20_000,
    env: {
      PORT: String(port),
      ALLOWED_ORIGIN: origin,
      DATA_DIR: './test-results/server-data',
    },
  },
});
