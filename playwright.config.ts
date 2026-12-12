import { defineConfig } from '@playwright/test';
export default defineConfig({
  testDir: './tests/browser',
  fullyParallel: false,
  workers: 1,
  timeout: 90_000,
  expect: { timeout: 25_000 },
  reporter: [['list']],
  use: {
    baseURL: 'http://localhost:4310',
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
    url: 'http://localhost:4310/api/health',
    reuseExistingServer: true,
    timeout: 20_000,
    env: { ALLOWED_ORIGIN: 'http://localhost:4310', DATA_DIR: './test-results/server-data' },
  },
});
